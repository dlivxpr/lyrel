//! Daemon speech subsystem: PCM16LE audio helpers, hot-switchable config resolver,
//! `$LYREL_HOME`-confined local model management, isolated `--speech-worker` IPC client,
//! and proxy-routed OpenAI speech provider.

pub mod audio;
pub mod cli;
pub mod config;
pub mod dictation;
pub mod local_worker;
pub mod models;
pub mod openai;
pub mod provider;
pub mod voice_session;

use std::path::PathBuf;
use std::sync::Arc;

use lyrel_protocol::capabilities::VoiceCapabilities;

use crate::daemon_config::DaemonConfigStore;
use crate::managed_processes::ManagedProcessLedger;
use crate::proxy::ProxyConfig;
use crate::speech::config::{Resolvable, SpeechConfigResolver, SpeechProviderKind};
use crate::speech::dictation::DictationStreamManager;
use crate::speech::local_worker::LocalSpeechWorkerClient;
use crate::speech::models::LocalSpeechModelManager;
use crate::speech::openai::OpenAiSpeechProvider;
use crate::speech::provider::{SpeechProvider, TurnDetectionProvider};
use crate::speech::voice_session::VoiceSessionManager;

/// Runtime coordinator owning speech configuration, model storage, local worker, and cloud provider.
pub struct SpeechService {
    /// Hot-switchable speech configuration resolver backed by `DaemonConfigStore`.
    pub config: Arc<SpeechConfigResolver>,
    /// Local `sherpa-onnx` model manager confined to `$LYREL_HOME/speech/models`.
    pub models: Arc<LocalSpeechModelManager>,
    /// Isolated `--speech-worker` IPC client supervised via `ManagedProcessLedger`.
    pub local_worker: Arc<LocalSpeechWorkerClient>,
    /// Proxy-routed OpenAI speech provider.
    pub openai: Arc<OpenAiSpeechProvider>,
    /// Active per-connection Realtime Voice sessions, VAD barge-in, and Timeline sync.
    pub voice: Arc<VoiceSessionManager>,
    /// Streaming dictation state machine (`dictation-stream-manager`).
    pub dictation: Arc<DictationStreamManager>,
}

impl SpeechService {
    /// Constructs the speech subsystem rooted at `lyrel_home`.
    pub fn new(
        lyrel_home: PathBuf,
        daemon_config: Arc<DaemonConfigStore>,
        ledger: Arc<ManagedProcessLedger>,
        proxy: ProxyConfig,
    ) -> Self {
        let config = Arc::new(SpeechConfigResolver::new(daemon_config));
        let models = Arc::new(LocalSpeechModelManager::new(&lyrel_home));
        let local_worker = Arc::new(LocalSpeechWorkerClient::new(lyrel_home, ledger));
        let openai = Arc::new(OpenAiSpeechProvider::new(Arc::clone(&config), proxy));
        let voice = Arc::new(VoiceSessionManager::new());
        let dictation = Arc::new(DictationStreamManager::new(
            Arc::clone(&config),
            Arc::clone(&local_worker),
            Arc::clone(&openai),
        ));
        Self {
            config,
            models,
            local_worker,
            openai,
            voice,
            dictation,
        }
    }

    /// Returns a cloneable copy with an overridden [`LocalSpeechModelManager`] (e.g. offline test fixture).
    pub fn with_models(mut self, models: Arc<LocalSpeechModelManager>) -> Self {
        self.models = models;
        self
    }

    /// Returns a copy with an overridden [`LocalSpeechWorkerClient`] (e.g. deterministic Fake Worker
    /// in integration tests), keeping [`Self::dictation`] wired to the replacement worker.
    pub fn with_local_worker(mut self, local_worker: Arc<LocalSpeechWorkerClient>) -> Self {
        let auto_commit = self.dictation.auto_commit_seconds();
        self.dictation = Arc::new(
            DictationStreamManager::new(
                Arc::clone(&self.config),
                Arc::clone(&local_worker),
                Arc::clone(&self.openai),
            )
            .with_auto_commit_seconds(auto_commit),
        );
        self.local_worker = local_worker;
        self
    }

    /// Overrides the dictation auto-commit ceiling in seconds (used by deterministic tests).
    pub fn with_dictation_auto_commit_seconds(mut self, seconds: u64) -> Self {
        self.dictation = Arc::new(
            DictationStreamManager::new(
                Arc::clone(&self.config),
                Arc::clone(&self.local_worker),
                Arc::clone(&self.openai),
            )
            .with_auto_commit_seconds(seconds),
        );
        self
    }
    /// Projects current speech configuration into `server_info.capabilities.voice`.
    pub fn capabilities(&self) -> VoiceCapabilities {
        self.config.resolve().capabilities()
    }

    /// Resolves the active dictation/STT provider without recreating any manager.
    pub fn active_dictation_provider(&self) -> Arc<dyn SpeechProvider> {
        self.provider_for_kind(self.config.resolve().dictation_provider)
    }

    /// Resolves the active realtime voice STT provider without recreating any manager.
    pub fn active_voice_stt_provider(&self) -> Arc<dyn SpeechProvider> {
        self.provider_for_kind(self.config.resolve().voice_stt)
    }

    /// Resolves the active realtime voice TTS provider without recreating any manager.
    pub fn active_voice_tts_provider(&self) -> Arc<dyn SpeechProvider> {
        self.provider_for_kind(self.config.resolve().voice_tts)
    }

    /// Resolves the active turn-detection provider (currently always local isolated worker).
    pub fn active_turn_detection_provider(&self) -> Arc<dyn TurnDetectionProvider> {
        Arc::clone(&self.local_worker) as Arc<dyn TurnDetectionProvider>
    }

    /// Cleanly terminates the local speech worker subprocess and removes its ledger record.
    pub async fn shutdown(&self) {
        self.local_worker.shutdown().await;
    }

    fn provider_for_kind(&self, kind: SpeechProviderKind) -> Arc<dyn SpeechProvider> {
        match kind {
            SpeechProviderKind::Local => Arc::clone(&self.local_worker) as Arc<dyn SpeechProvider>,
            SpeechProviderKind::OpenAi => Arc::clone(&self.openai) as Arc<dyn SpeechProvider>,
        }
    }
}
