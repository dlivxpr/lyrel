//! Cross-platform `(route, profile)` browser partition manager.
//!
//! Pure validation and metadata types compile on every target (including `wasm32`).
//! On-disk manifest persistence and partition directory management (`BrowserProfileStore`)
//! are gated to non-wasm targets.

use std::fmt;

/// Stable identifier of the built-in default profile present on every route.
pub const DEFAULT_PROFILE_ID: &str = "default";
/// Display label of the built-in default profile.
pub const DEFAULT_PROFILE_LABEL: &str = "Default";
/// Maximum allowed length for a custom profile ID.
pub const MAX_PROFILE_ID_LEN: usize = 64;

/// Windows device/reserved names disallowed as profile IDs (case-insensitive).
const RESERVED_NAMES: &[&str] = &[
    "default", "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
    "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Stable error codes returned by [`BrowserProfileStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrowserProfileErrorCode {
    /// Profile ID violated character, length, traversal, or reserved-name rules.
    InvalidProfileId,
    /// Route string was empty or contained control characters.
    InvalidRoute,
    /// Named profile already exists on this route (case-insensitive match).
    AlreadyExists,
    /// Target profile does not exist on this route.
    NotFound,
    /// Attempted to delete the protected built-in `Default` profile.
    DefaultProtected,
    /// Profile directory or ancestor resolved to a symlink or escaped `base_dir`.
    SymlinkForbidden,
    /// Filesystem or manifest serialization error.
    IoError,
}

impl BrowserProfileErrorCode {
    /// Returns the stable snake_case wire error code string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidProfileId => "browser_profile_invalid_id",
            Self::InvalidRoute => "browser_profile_invalid_route",
            Self::AlreadyExists => "browser_profile_already_exists",
            Self::NotFound => "browser_profile_not_found",
            Self::DefaultProtected => "browser_profile_default_protected",
            Self::SymlinkForbidden => "ERR_SYMLINK_FORBIDDEN",
            Self::IoError => "browser_profile_io_error",
        }
    }
}

/// Structured error returned by profile validation or store operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserProfileError {
    /// Stable programmatic error code.
    pub code: BrowserProfileErrorCode,
    /// Human-readable diagnostic message.
    pub message: String,
}

impl BrowserProfileError {
    /// Creates a new [`BrowserProfileError`].
    pub fn new(code: BrowserProfileErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for BrowserProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for BrowserProfileError {}

/// Validates a custom browser profile identifier.
///
/// Rejects empty/whitespace strings, path separators, traversal sequences, control chars,
/// leading dashes/dots, overly long names, Windows reserved device names, and `"default"`
/// (case-insensitive) so custom profiles can never shadow the built-in `Default` partition.
pub fn validate_profile_id(profile_id: &str) -> Result<(), BrowserProfileError> {
    if profile_id.is_empty() || profile_id.len() > MAX_PROFILE_ID_LEN {
        return Err(BrowserProfileError::new(
            BrowserProfileErrorCode::InvalidProfileId,
            format!("profile id length must be 1..={MAX_PROFILE_ID_LEN}"),
        ));
    }
    let bytes = profile_id.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return Err(BrowserProfileError::new(
            BrowserProfileErrorCode::InvalidProfileId,
            "profile id must start with an ASCII letter or digit",
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
    {
        return Err(BrowserProfileError::new(
            BrowserProfileErrorCode::InvalidProfileId,
            "profile id must contain only ASCII letters, digits, '-' or '_'",
        ));
    }
    let lower = profile_id.to_ascii_lowercase();
    if RESERVED_NAMES.contains(&lower.as_str()) {
        return Err(BrowserProfileError::new(
            BrowserProfileErrorCode::InvalidProfileId,
            format!("profile id '{profile_id}' is reserved"),
        ));
    }
    Ok(())
}

/// Validates a route key (non-empty and free of ASCII control characters).
pub fn validate_route_key(route: &str) -> Result<(), BrowserProfileError> {
    if route.trim().is_empty() || route.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(BrowserProfileError::new(
            BrowserProfileErrorCode::InvalidRoute,
            "route must be non-empty and free of control characters",
        ));
    }
    Ok(())
}

/// Computes a deterministic, filesystem-safe 32-hex-char directory name for any route string.
///
/// Never embeds raw URL query strings, tokens, or path traversal sequences in the folder name.
pub fn route_partition_key(route: &str) -> String {
    const FNV_OFFSET_A: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME_A: u64 = 0x0100_0000_01b3;
    const FNV_OFFSET_B: u64 = 0x8422_2325_cbf2_9ce4;
    const FNV_PRIME_B: u64 = 0x0000_0100_0000_01b3;

    let mut a = FNV_OFFSET_A;
    let mut b = FNV_OFFSET_B;
    for byte in route.as_bytes() {
        a ^= u64::from(*byte);
        a = a.wrapping_mul(FNV_PRIME_A);
        b = b.wrapping_add(u64::from(*byte));
        b ^= u64::from(*byte).rotate_left(3);
        b = b.wrapping_mul(FNV_PRIME_B);
    }
    // Mix length to avoid prefix/padding collisions.
    a ^= route.len() as u64;
    a = a.wrapping_mul(FNV_PRIME_A);
    b ^= (route.len() as u64).rotate_left(17);
    b = b.wrapping_mul(FNV_PRIME_B);
    format!("r_{a:016x}{b:016x}")
}

#[cfg(not(target_arch = "wasm32"))]
mod native_store {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    use serde::{Deserialize, Serialize};

    use super::{
        BrowserProfileError, BrowserProfileErrorCode, DEFAULT_PROFILE_ID, DEFAULT_PROFILE_LABEL,
        route_partition_key, validate_profile_id, validate_route_key,
    };

    const MANIFEST_FILENAME: &str = "profiles.json";

    /// Public descriptor of a single `(route, profile)` browser partition.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct BrowserProfileRecord {
        /// Route key this profile belongs to.
        pub route: String,
        /// Stable profile identifier (`"default"` for the built-in partition).
        pub id: String,
        /// Human-readable display label.
        pub label: String,
        /// `true` for the built-in protected `Default` profile.
        pub is_default: bool,
        /// Creation timestamp in Unix epoch milliseconds.
        pub created_at_ms: u64,
        /// Absolute dedicated partition folder (`userDataFolder` on WebView2).
        pub data_dir: PathBuf,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct StoredProfile {
        id: String,
        label: String,
        created_at_ms: u64,
    }

    #[derive(Debug, Default, Clone, Serialize, Deserialize)]
    struct ProfileManifest {
        version: u32,
        /// Map from `route_partition_key(route)` to named profiles.
        routes: BTreeMap<String, Vec<StoredProfile>>,
    }

    /// Persistent manager for isolated `(route, profile)` browser data partitions.
    pub struct BrowserProfileStore {
        base_dir: PathBuf,
        manifest: Mutex<ProfileManifest>,
    }

    impl std::fmt::Debug for BrowserProfileStore {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("BrowserProfileStore")
                .field("base_dir", &self.base_dir)
                .finish()
        }
    }

    impl BrowserProfileStore {
        /// Opens (or initializes) a profile store rooted strictly under `base_dir`.
        pub fn open(base_dir: impl AsRef<Path>) -> Result<Self, BrowserProfileError> {
            let base_dir = base_dir.as_ref().to_path_buf();
            fs::create_dir_all(&base_dir).map_err(io_err)?;
            let manifest_path = base_dir.join(MANIFEST_FILENAME);
            let manifest = if manifest_path.exists() {
                let raw = fs::read_to_string(&manifest_path).map_err(io_err)?;
                serde_json::from_str::<ProfileManifest>(&raw).map_err(|err| {
                    BrowserProfileError::new(
                        BrowserProfileErrorCode::IoError,
                        format!("invalid browser profile manifest: {err}"),
                    )
                })?
            } else {
                ProfileManifest {
                    version: 1,
                    routes: BTreeMap::new(),
                }
            };
            Ok(Self {
                base_dir,
                manifest: Mutex::new(manifest),
            })
        }

        /// Returns the base directory containing all partition folders.
        pub fn base_dir(&self) -> &Path {
            &self.base_dir
        }

        /// Lists the built-in `Default` profile followed by all named profiles for `route`.
        pub fn list(&self, route: &str) -> Result<Vec<BrowserProfileRecord>, BrowserProfileError> {
            validate_route_key(route)?;
            let route_key = route_partition_key(route);
            let guard = self.manifest.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = vec![BrowserProfileRecord {
                route: route.to_owned(),
                id: DEFAULT_PROFILE_ID.to_owned(),
                label: DEFAULT_PROFILE_LABEL.to_owned(),
                is_default: true,
                created_at_ms: 0,
                data_dir: self.profile_dir_for_key(&route_key, DEFAULT_PROFILE_ID)?,
            }];
            if let Some(entries) = guard.routes.get(&route_key) {
                for entry in entries {
                    out.push(BrowserProfileRecord {
                        route: route.to_owned(),
                        id: entry.id.clone(),
                        label: entry.label.clone(),
                        is_default: false,
                        created_at_ms: entry.created_at_ms,
                        data_dir: self.profile_dir_for_key(&route_key, &entry.id)?,
                    });
                }
            }
            Ok(out)
        }

        /// Creates a new named profile partition for `route` and persists the manifest atomically.
        pub fn create(
            &self,
            route: &str,
            profile_id: &str,
            label: Option<&str>,
        ) -> Result<BrowserProfileRecord, BrowserProfileError> {
            validate_route_key(route)?;
            validate_profile_id(profile_id)?;
            let route_key = route_partition_key(route);
            let normalized_label = label
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(profile_id)
                .to_owned();

            let mut guard = self.manifest.lock().unwrap_or_else(|e| e.into_inner());
            let entries = guard.routes.entry(route_key.clone()).or_default();
            if entries
                .iter()
                .any(|p| p.id.eq_ignore_ascii_case(profile_id))
            {
                return Err(BrowserProfileError::new(
                    BrowserProfileErrorCode::AlreadyExists,
                    format!("profile '{profile_id}' already exists on this route"),
                ));
            }
            let data_dir = self.profile_dir_for_key(&route_key, profile_id)?;
            fs::create_dir_all(&data_dir).map_err(io_err)?;
            let created_at_ms = now_epoch_ms();
            entries.push(StoredProfile {
                id: profile_id.to_owned(),
                label: normalized_label.clone(),
                created_at_ms,
            });
            entries.sort_by(|a, b| a.id.cmp(&b.id));
            self.persist_locked(&guard)?;

            Ok(BrowserProfileRecord {
                route: route.to_owned(),
                id: profile_id.to_owned(),
                label: normalized_label,
                is_default: false,
                created_at_ms,
                data_dir,
            })
        }

        /// Returns (and creates if missing) the isolated partition folder for `(route, profile_id)`.
        pub fn partition_dir(
            &self,
            route: &str,
            profile_id: &str,
        ) -> Result<PathBuf, BrowserProfileError> {
            validate_route_key(route)?;
            let route_key = route_partition_key(route);
            let resolved_id = self.verify_exists_and_resolve_id(&route_key, profile_id)?;
            let dir = self.profile_dir_for_key(&route_key, &resolved_id)?;
            fs::create_dir_all(&dir).map_err(io_err)?;
            Ok(dir)
        }

        /// Clears all data inside a profile's partition folder without deleting its definition.
        ///
        /// Allowed for both `Default` and named profiles. Refuses symlinked profile roots
        /// and removes symlink entries directly without recursing into their targets.
        pub fn clear_data(&self, route: &str, profile_id: &str) -> Result<(), BrowserProfileError> {
            validate_route_key(route)?;
            let route_key = route_partition_key(route);
            let resolved_id = self.verify_exists_and_resolve_id(&route_key, profile_id)?;
            let dir = self.profile_dir_for_key(&route_key, &resolved_id)?;
            if self.verify_contained_and_not_symlink(&dir)? {
                remove_dir_contents_no_follow(&dir)?;
            } else {
                fs::create_dir_all(&dir).map_err(io_err)?;
            }
            Ok(())
        }

        /// Deletes a named profile definition and removes its partition folder.
        ///
        /// Strictly refuses deleting the built-in `Default` profile or following symlinked roots.
        pub fn delete(&self, route: &str, profile_id: &str) -> Result<(), BrowserProfileError> {
            validate_route_key(route)?;
            if profile_id.eq_ignore_ascii_case(DEFAULT_PROFILE_ID) {
                return Err(BrowserProfileError::new(
                    BrowserProfileErrorCode::DefaultProtected,
                    "the Default browser profile cannot be deleted (use clear_data instead)",
                ));
            }
            let route_key = route_partition_key(route);
            let mut guard = self.manifest.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entries) = guard.routes.get(&route_key) else {
                return Err(BrowserProfileError::new(
                    BrowserProfileErrorCode::NotFound,
                    format!("profile '{profile_id}' does not exist on this route"),
                ));
            };
            let Some(idx) = entries.iter().position(|p| p.id == profile_id) else {
                return Err(BrowserProfileError::new(
                    BrowserProfileErrorCode::NotFound,
                    format!("profile '{profile_id}' does not exist on this route"),
                ));
            };
            let target_id = entries[idx].id.clone();
            let dir = self.profile_dir_for_key(&route_key, &target_id)?;
            let dir_exists = self.verify_contained_and_not_symlink(&dir)?;

            let entries = guard
                .routes
                .get_mut(&route_key)
                .expect("route key verified");
            entries.remove(idx);
            if entries.is_empty() {
                guard.routes.remove(&route_key);
            }
            self.persist_locked(&guard)?;

            if dir_exists {
                remove_dir_contents_no_follow(&dir)?;
                fs::remove_dir(&dir).map_err(io_err)?;
            }
            Ok(())
        }

        fn verify_exists_and_resolve_id(
            &self,
            route_key: &str,
            profile_id: &str,
        ) -> Result<String, BrowserProfileError> {
            if profile_id.eq_ignore_ascii_case(DEFAULT_PROFILE_ID) {
                return Ok(DEFAULT_PROFILE_ID.to_owned());
            }
            validate_profile_id(profile_id)?;
            let guard = self.manifest.lock().unwrap_or_else(|e| e.into_inner());
            let exists = guard
                .routes
                .get(route_key)
                .is_some_and(|list| list.iter().any(|p| p.id == profile_id));
            if !exists {
                return Err(BrowserProfileError::new(
                    BrowserProfileErrorCode::NotFound,
                    format!("profile '{profile_id}' does not exist on this route"),
                ));
            }
            Ok(profile_id.to_owned())
        }

        fn profile_dir_for_key(
            &self,
            route_key: &str,
            profile_id: &str,
        ) -> Result<PathBuf, BrowserProfileError> {
            let dir = self
                .base_dir
                .join("routes")
                .join(route_key)
                .join("profiles")
                .join(profile_id);
            if !dir.starts_with(&self.base_dir) {
                return Err(BrowserProfileError::new(
                    BrowserProfileErrorCode::InvalidProfileId,
                    "resolved profile directory escapes base directory",
                ));
            }
            self.verify_contained_and_not_symlink(&dir)?;
            Ok(dir)
        }

        fn verify_contained_and_not_symlink(
            &self,
            dir: &Path,
        ) -> Result<bool, BrowserProfileError> {
            let meta = match fs::symlink_metadata(dir) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(err) => return Err(io_err(err)),
            };
            if is_symlink_or_reparse(&meta) {
                return Err(BrowserProfileError::new(
                    BrowserProfileErrorCode::SymlinkForbidden,
                    "profile directory must not be a symlink",
                ));
            }
            let canon_base = fs::canonicalize(&self.base_dir).map_err(io_err)?;
            let canon_dir = fs::canonicalize(dir).map_err(io_err)?;
            if !canon_dir.starts_with(&canon_base) {
                return Err(BrowserProfileError::new(
                    BrowserProfileErrorCode::SymlinkForbidden,
                    "canonical profile directory escapes base directory",
                ));
            }
            Ok(true)
        }

        fn persist_locked(&self, manifest: &ProfileManifest) -> Result<(), BrowserProfileError> {
            let json = serde_json::to_string_pretty(manifest).map_err(|err| {
                BrowserProfileError::new(
                    BrowserProfileErrorCode::IoError,
                    format!("failed to serialize browser profile manifest: {err}"),
                )
            })?;
            let tmp_path = self.base_dir.join(format!("{MANIFEST_FILENAME}.tmp"));
            let final_path = self.base_dir.join(MANIFEST_FILENAME);
            fs::write(&tmp_path, json.as_bytes()).map_err(io_err)?;
            // On Windows, rename over an existing file can fail with sharing errors; remove fallback safely.
            if let Err(err) = fs::rename(&tmp_path, &final_path) {
                #[cfg(windows)]
                {
                    if final_path.exists() {
                        let _ = fs::remove_file(&final_path);
                    }
                    fs::rename(&tmp_path, &final_path).map_err(|retry_err| {
                        let _ = fs::remove_file(&tmp_path);
                        io_err(retry_err)
                    })?;
                    let _ = err;
                }
                #[cfg(not(windows))]
                {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(io_err(err));
                }
            }
            Ok(())
        }
    }

    fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            meta.file_type().is_symlink()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        }
        #[cfg(not(windows))]
        {
            meta.file_type().is_symlink()
        }
    }

    fn remove_dir_contents_no_follow(dir: &Path) -> Result<(), BrowserProfileError> {
        for entry in fs::read_dir(dir).map_err(io_err)? {
            let entry = entry.map_err(io_err)?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(io_err)?;
            if is_symlink_or_reparse(&meta) {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
                    // `Metadata::is_dir()` is false for symlinks, so inspect the raw attribute.
                    if (meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                        fs::remove_dir(&path).map_err(io_err)?;
                    } else {
                        fs::remove_file(&path).map_err(io_err)?;
                    }
                }
                #[cfg(not(windows))]
                {
                    fs::remove_file(&path).map_err(io_err)?;
                }
            } else if meta.is_dir() {
                remove_dir_contents_no_follow(&path)?;
                fs::remove_dir(&path).map_err(io_err)?;
            } else {
                fs::remove_file(&path).map_err(io_err)?;
            }
        }
        Ok(())
    }

    fn io_err(err: std::io::Error) -> BrowserProfileError {
        BrowserProfileError::new(BrowserProfileErrorCode::IoError, err.to_string())
    }

    fn now_epoch_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native_store::{BrowserProfileRecord, BrowserProfileStore};
