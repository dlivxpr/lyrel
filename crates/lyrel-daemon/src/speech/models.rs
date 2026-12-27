//! Local `sherpa-onnx` speech model manager strictly confined to `$LYREL_HOME/speech/models`.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use lyrel_protocol::session::voice_speech::{
    LocalSpeechModelInfo, LocalSpeechModelKind, LocalSpeechModelStatus,
};
use thiserror::Error;

use crate::atomic_fs::{AtomicFsError, write_file_atomic};
use crate::paths::speech_models_dir;

/// Canonical catalog entry for a local `sherpa-onnx` speech model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalModelCatalogEntry {
    /// Stable model identifier used in RPC requests.
    pub id: &'static str,
    /// Human-readable display name.
    pub name: &'static str,
    /// Model role (`stt`, `tts`, or `vad`).
    pub kind: LocalSpeechModelKind,
    /// Filename stored inside `$LYREL_HOME/speech/models`.
    pub filename: &'static str,
}

/// Canonical catalog of local speech models supported by Lyrel.
pub const LOCAL_MODEL_CATALOG: &[LocalModelCatalogEntry] = &[
    LocalModelCatalogEntry {
        id: "parakeet-stt",
        name: "Parakeet STT (sherpa-onnx)",
        kind: LocalSpeechModelKind::Stt,
        filename: "parakeet-stt.onnx",
    },
    LocalModelCatalogEntry {
        id: "sherpa-tts",
        name: "Sherpa TTS (sherpa-onnx)",
        kind: LocalSpeechModelKind::Tts,
        filename: "sherpa-tts.onnx",
    },
    LocalModelCatalogEntry {
        id: "silero-vad",
        name: "Silero VAD (silero_vad.onnx)",
        kind: LocalSpeechModelKind::Vad,
        filename: "silero_vad.onnx",
    },
];

/// Errors produced by [`LocalSpeechModelManager`].
#[derive(Debug, Error)]
pub enum SpeechModelError {
    /// Model ID failed path-traversal validation or is not in the canonical catalog.
    #[error("invalid local speech model id: {0}")]
    InvalidModelId(String),
    /// Resolved model path escaped the `$LYREL_HOME/speech/models` root.
    #[error("model path escaped allowed directory")]
    PathTraversal,
    /// No download source is configured for offline/local fetching.
    #[error("download source is not configured for model '{0}'")]
    DownloadSourceUnavailable(String),
    /// A download for the same model is already in progress.
    #[error("download already in progress for model '{0}'")]
    DownloadInProgress(String),
    /// Download source failed to provide the model payload.
    #[error("failed to download model '{model_id}': {message}")]
    DownloadFailed {
        /// Target model ID.
        model_id: String,
        /// Human-readable error message.
        message: String,
    },
    /// Atomic filesystem persistence error.
    #[error(transparent)]
    Atomic(#[from] AtomicFsError),
    /// Filesystem I/O error.
    #[error("model storage I/O error: {0}")]
    Io(#[from] io::Error),
}

impl SpeechModelError {
    /// Stable RPC error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidModelId(_) => "invalid_model_id",
            Self::PathTraversal => "path_traversal_denied",
            Self::DownloadSourceUnavailable(_) => "model_download_unavailable",
            Self::DownloadInProgress(_) => "download_in_progress",
            Self::DownloadFailed { .. } => "model_download_failed",
            Self::Atomic(_) | Self::Io(_) => "model_storage_error",
        }
    }
}

/// Source abstraction allowing tests and offline installs to supply model bytes without public HTTP.
pub trait ModelDownloadSource: Send + Sync {
    /// Returns `false` when no offline fixture or verified mirror is configured.
    fn is_configured(&self) -> bool {
        true
    }

    /// Fetches raw bytes for `entry`.
    fn fetch(&self, entry: &LocalModelCatalogEntry) -> Result<Vec<u8>, String>;
}

/// Default source refusing unexpected public internet downloads until explicit weights are wired.
pub struct UnconfiguredDownloadSource;

impl ModelDownloadSource for UnconfiguredDownloadSource {
    fn is_configured(&self) -> bool {
        false
    }

    fn fetch(&self, entry: &LocalModelCatalogEntry) -> Result<Vec<u8>, String> {
        Err(format!(
            "no offline fixture or verified mirror configured for '{}'",
            entry.id
        ))
    }
}

/// Offline download source reading model files from a local fixture directory.
pub struct LocalFixtureDownloadSource {
    fixture_dir: PathBuf,
}

impl LocalFixtureDownloadSource {
    /// Creates a fixture source backed by `fixture_dir`.
    pub fn new(fixture_dir: impl Into<PathBuf>) -> Self {
        Self {
            fixture_dir: fixture_dir.into(),
        }
    }
}

impl ModelDownloadSource for LocalFixtureDownloadSource {
    fn fetch(&self, entry: &LocalModelCatalogEntry) -> Result<Vec<u8>, String> {
        let by_filename = self.fixture_dir.join(entry.filename);
        if by_filename.is_file() {
            return fs::read(&by_filename).map_err(|e| e.to_string());
        }
        let by_id = self.fixture_dir.join(entry.id);
        if by_id.is_file() {
            return fs::read(&by_id).map_err(|e| e.to_string());
        }
        Err(format!(
            "fixture file not found for '{}' in {}",
            entry.id,
            self.fixture_dir.display()
        ))
    }
}

#[derive(Debug, Clone)]
enum RuntimeModelState {
    Downloading(u8),
    Error(String),
}

/// Manages local `sherpa-onnx` model artifacts strictly under `$LYREL_HOME/speech/models`.
pub struct LocalSpeechModelManager {
    models_dir: PathBuf,
    source: Arc<dyn ModelDownloadSource>,
    states: Mutex<HashMap<String, RuntimeModelState>>,
}

impl LocalSpeechModelManager {
    /// Creates a manager rooted at `$LYREL_HOME/speech/models` with [`UnconfiguredDownloadSource`].
    pub fn new(home: &Path) -> Self {
        Self::with_source(home, Arc::new(UnconfiguredDownloadSource))
    }

    /// Creates a manager rooted at `$LYREL_HOME/speech/models` using a custom [`ModelDownloadSource`].
    pub fn with_source(home: &Path, source: Arc<dyn ModelDownloadSource>) -> Self {
        Self {
            models_dir: speech_models_dir(home),
            source,
            states: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the absolute directory containing managed model files.
    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    /// Lists all canonical catalog models with their current on-disk/runtime status.
    pub fn list(&self) -> Vec<LocalSpeechModelInfo> {
        let states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        LOCAL_MODEL_CATALOG
            .iter()
            .map(|entry| {
                let path = self.models_dir.join(entry.filename);
                let disk_meta = fs::metadata(&path).ok().filter(|m| m.is_file());
                let (status, progress, error) = match states.get(entry.id) {
                    Some(RuntimeModelState::Downloading(pct)) => {
                        (LocalSpeechModelStatus::Downloading, Some(*pct), None)
                    }
                    Some(RuntimeModelState::Error(msg)) => {
                        (LocalSpeechModelStatus::Error, None, Some(msg.clone()))
                    }
                    None if disk_meta.is_some() => (LocalSpeechModelStatus::Ready, None, None),
                    None => (LocalSpeechModelStatus::NotDownloaded, None, None),
                };
                LocalSpeechModelInfo {
                    id: entry.id.to_owned(),
                    name: entry.name.to_owned(),
                    kind: entry.kind,
                    status,
                    size_bytes: disk_meta.map(|m| m.len()),
                    progress,
                    error,
                }
            })
            .collect()
    }

    /// Returns whether the specified catalog model is currently present on disk.
    pub fn is_ready(&self, model_id: &str) -> bool {
        self.model_path(model_id).is_ok_and(|p| p.is_file())
    }

    /// Validates `model_id` strictly and returns its confined path inside `models_dir`.
    pub fn model_path(&self, model_id: &str) -> Result<PathBuf, SpeechModelError> {
        let entry = validate_model_id(model_id)?;
        let candidate = self.models_dir.join(entry.filename);
        ensure_confined_to_dir(&self.models_dir, &candidate)?;
        Ok(candidate)
    }

    /// Fetches and atomically writes `model_id` into `$LYREL_HOME/speech/models`.
    pub fn download(&self, model_id: &str) -> Result<LocalSpeechModelInfo, SpeechModelError> {
        let entry = validate_model_id(model_id)?;
        let target = self.models_dir.join(entry.filename);
        ensure_confined_to_dir(&self.models_dir, &target)?;

        if !self.source.is_configured() {
            return Err(SpeechModelError::DownloadSourceUnavailable(
                entry.id.to_owned(),
            ));
        }

        {
            let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(
                states.get(entry.id),
                Some(RuntimeModelState::Downloading(_))
            ) {
                return Err(SpeechModelError::DownloadInProgress(entry.id.to_owned()));
            }
            states.insert(entry.id.to_owned(), RuntimeModelState::Downloading(0));
        }

        let bytes = match self.source.fetch(entry) {
            Ok(data) => data,
            Err(message) => {
                let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
                states.insert(
                    entry.id.to_owned(),
                    RuntimeModelState::Error(message.clone()),
                );
                return Err(SpeechModelError::DownloadFailed {
                    model_id: entry.id.to_owned(),
                    message,
                });
            }
        };

        if let Err(err) = write_file_atomic(&target, &bytes) {
            let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
            states.insert(
                entry.id.to_owned(),
                RuntimeModelState::Error(err.to_string()),
            );
            return Err(SpeechModelError::Atomic(err));
        }

        {
            let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
            states.remove(entry.id);
        }

        Ok(LocalSpeechModelInfo {
            id: entry.id.to_owned(),
            name: entry.name.to_owned(),
            kind: entry.kind,
            status: LocalSpeechModelStatus::Ready,
            size_bytes: Some(bytes.len() as u64),
            progress: Some(100),
            error: None,
        })
    }

    /// Deletes `model_id` from `$LYREL_HOME/speech/models` if present (idempotent for valid IDs).
    pub fn delete(&self, model_id: &str) -> Result<(), SpeechModelError> {
        let target = self.model_path(model_id)?;
        match fs::remove_file(&target) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(SpeechModelError::Io(err)),
        }
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        states.remove(model_id);
        Ok(())
    }
}

/// Validates that `model_id` contains no path traversal characters and matches a canonical model.
pub fn validate_model_id(
    model_id: &str,
) -> Result<&'static LocalModelCatalogEntry, SpeechModelError> {
    if model_id.is_empty()
        || model_id.contains('/')
        || model_id.contains('\\')
        || model_id.contains("..")
        || model_id.contains('\0')
        || model_id.contains(':')
        || !model_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(SpeechModelError::InvalidModelId(model_id.to_owned()));
    }
    LOCAL_MODEL_CATALOG
        .iter()
        .find(|entry| entry.id == model_id)
        .ok_or_else(|| SpeechModelError::InvalidModelId(model_id.to_owned()))
}

fn ensure_confined_to_dir(root: &Path, candidate: &Path) -> Result<(), SpeechModelError> {
    let rel = candidate
        .strip_prefix(root)
        .map_err(|_| SpeechModelError::PathTraversal)?;
    let mut parts = rel.components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(SpeechModelError::PathTraversal),
    }
}
