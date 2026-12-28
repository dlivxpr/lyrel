//! Mobile APNs (iOS) / FCM (Android) push token bridge contract.
//!
//! Provides a strongly-typed, non-panicking, non-blocking interface for registering,
//! observing, and clearing remote push notification tokens:
//! - On iOS/Android with a native host bridge attached, delegates token fetch and
//!   unregister calls to the registered native callbacks.
//! - On Android builds without proprietary FCM (e.g. F-Droid / `no-fcm`), reports
//!   `availability: "fcmDisabled"` with `fcmDisabled: true` so the client gracefully
//!   falls back to live-connection local notifications.
//! - On desktop (`windows`, `macos`, `linux`) and Web (`wasm32`), reports
//!   `availability: "unavailable"` with an explicit reason and never panics or blocks startup.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nsh_core::prelude::*;

use crate::error::{CODE_INVALID_ARGUMENT, coded_error, feature_unavailable_error};
use crate::qr_scanner::platform_hint_str;

const MAX_CHANGE_HISTORY: usize = 64;

/// Remote push notification provider reported by [`PushBridge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum PushProviderKind {
    /// Apple Push Notification service (iOS).
    Apns,
    /// Firebase Cloud Messaging (Android).
    Fcm,
    /// No remote push provider (desktop, web, or F-Droid/no-FCM build).
    None,
}

/// Availability state reported by [`PushBridge::status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum PushBridgeAvailability {
    /// A native APNs or FCM bridge is attached and enabled.
    Available,
    /// Android F-Droid / no-FCM build; fall back to live-connection local notifications.
    FcmDisabled,
    /// Platform does not support remote push tokens or no native bridge is attached.
    Unavailable,
}

/// Current availability and registration status of the mobile push token bridge.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct PushBridgeStatusDto {
    /// High-level availability (`"available"`, `"fcmDisabled"`, or `"unavailable"`).
    pub availability: PushBridgeAvailability,
    /// Active remote push provider (`"apns"`, `"fcm"`, or `"none"`).
    pub provider: PushProviderKind,
    /// Normalized platform identifier (`"ios"`, `"android"`, `"windows"`, `"macos"`, `"linux"`, or `"web"`).
    pub platform: String,
    /// Whether proprietary FCM is explicitly disabled (e.g. F-Droid source build).
    pub fcm_disabled: bool,
    /// Whether a push token is currently recorded in the bridge.
    pub registered: bool,
    /// Optional human-readable explanation when degraded or unavailable.
    pub reason: Option<String>,
}

/// Snapshot of a recorded APNs/FCM push token (redacted in Rust `Debug`).
#[derive(Clone, PartialEq, Eq, JsObject)]
pub struct PushTokenRecordDto {
    /// Raw platform push token (APNs hex token or FCM registration token).
    pub token: String,
    /// Push provider that issued this token.
    pub provider: PushProviderKind,
    /// Platform identifier on which the token was issued.
    pub platform: String,
    /// Unix epoch timestamp in milliseconds when this token was recorded.
    pub updated_at_ms: i64,
    /// Strictly increasing change revision assigned by the bridge.
    pub revision: u64,
}

impl fmt::Debug for PushTokenRecordDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushTokenRecordDto")
            .field("token", &"[REDACTED]")
            .field("provider", &self.provider)
            .field("platform", &self.platform)
            .field("updated_at_ms", &self.updated_at_ms)
            .field("revision", &self.revision)
            .finish()
    }
}

/// Token lifecycle event emitted when a push token is registered, rotated, or cleared.
#[derive(Clone, PartialEq, Eq, JsObject)]
pub struct PushTokenChangeEventDto {
    /// Change kind: `"registered"`, `"changed"`, or `"cleared"`.
    pub kind: String,
    /// Strictly increasing revision assigned by the bridge.
    pub revision: u64,
    /// Latest token record (`None` when `kind === "cleared"`).
    pub record: Option<PushTokenRecordDto>,
    /// Previous token value when replaced or cleared (redacted in Rust `Debug`).
    pub previous_token: Option<String>,
}

impl fmt::Debug for PushTokenChangeEventDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushTokenChangeEventDto")
            .field("kind", &self.kind)
            .field("revision", &self.revision)
            .field("record", &self.record)
            .field("has_previous_token", &self.previous_token.is_some())
            .finish()
    }
}

/// Platform backend trait implemented by native iOS/Android host shells and unit tests.
pub trait PushBridgeBackend: Send + Sync {
    /// Normalized platform hint (`"ios"`, `"android"`, `"windows"`, `"macos"`, `"linux"`, `"web"`).
    fn platform(&self) -> &str;

    /// Push provider supported by this backend.
    fn provider(&self) -> PushProviderKind;

    /// Whether proprietary FCM is explicitly disabled (e.g. F-Droid build).
    fn fcm_disabled(&self) -> bool {
        false
    }

    /// Whether a live native push bridge is attached and usable.
    fn is_attached(&self) -> bool;

    /// Optional reason string explaining degradation when unavailable or `fcm_disabled`.
    fn unavailable_reason(&self) -> Option<String> {
        None
    }

    /// Requests the current APNs/FCM token from the platform SDK.
    fn fetch_token(&self) -> Result<String, String>;

    /// Requests the platform SDK to unregister or invalidate the current push token.
    fn unregister(&self) -> Result<(), String>;
}

/// Callback signature for a native iOS/Android host shell token fetcher.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub type NativePushFetchFn = fn() -> Result<String, String>;

/// Callback signature for a native iOS/Android host shell token unregister handler.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub type NativePushUnregisterFn = fn() -> Result<(), String>;

/// Registration payload provided by a native iOS/Android host shell.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub struct NativePushHandlers {
    /// Push provider implemented by the host shell (`Apns` on iOS, `Fcm` on Android).
    pub provider: PushProviderKind,
    /// Set to `true` on Android F-Droid / no-FCM builds to force explicit degradation.
    pub fcm_disabled: bool,
    /// Fetches/registers the current device push token.
    pub fetch_token: NativePushFetchFn,
    /// Unregisters the device push token from the OS push service.
    pub unregister: NativePushUnregisterFn,
}

#[cfg(any(target_os = "ios", target_os = "android"))]
struct RegisteredNativeBackend {
    handlers: NativePushHandlers,
}

#[cfg(any(target_os = "ios", target_os = "android"))]
impl PushBridgeBackend for RegisteredNativeBackend {
    fn platform(&self) -> &str {
        platform_hint_str()
    }

    fn provider(&self) -> PushProviderKind {
        if self.handlers.fcm_disabled {
            PushProviderKind::None
        } else {
            self.handlers.provider
        }
    }

    fn fcm_disabled(&self) -> bool {
        self.handlers.fcm_disabled
    }

    fn is_attached(&self) -> bool {
        !self.handlers.fcm_disabled && self.handlers.provider != PushProviderKind::None
    }

    fn unavailable_reason(&self) -> Option<String> {
        if self.handlers.fcm_disabled {
            Some(
                "FCM is disabled in this build (no proprietary Google services); fall back to live-connection local notifications"
                    .to_owned(),
            )
        } else if self.handlers.provider == PushProviderKind::None {
            Some("no mobile push provider is configured".to_owned())
        } else {
            None
        }
    }

    fn fetch_token(&self) -> Result<String, String> {
        if self.handlers.fcm_disabled {
            return Err(feature_unavailable_error(
                "PushBridge.registerToken",
                "FCM is disabled in this build; using live-connection local notifications",
            ));
        }
        (self.handlers.fetch_token)()
    }

    fn unregister(&self) -> Result<(), String> {
        if self.handlers.fcm_disabled {
            return Ok(());
        }
        (self.handlers.unregister)()
    }
}

struct DefaultPlatformBackend;

impl PushBridgeBackend for DefaultPlatformBackend {
    fn platform(&self) -> &str {
        platform_hint_str()
    }

    fn provider(&self) -> PushProviderKind {
        PushProviderKind::None
    }

    fn fcm_disabled(&self) -> bool {
        is_fcm_disabled_env()
    }

    fn is_attached(&self) -> bool {
        false
    }

    fn unavailable_reason(&self) -> Option<String> {
        if is_fcm_disabled_env() {
            return Some(
                "FCM is disabled in this build (LYREL_DISABLE_FCM=1); fall back to live-connection local notifications"
                    .to_owned(),
            );
        }
        let platform = platform_hint_str();
        Some(match platform {
            "ios" => "native APNs push bridge is not attached in this host build".to_owned(),
            "android" => "native FCM push bridge is not attached in this host build".to_owned(),
            "web" => "native APNs/FCM push tokens are unavailable on web; use browser notifications when online".to_owned(),
            other => format!("native APNs/FCM push tokens are unavailable on desktop platform '{other}'; use local desktop notifications"),
        })
    }

    fn fetch_token(&self) -> Result<String, String> {
        Err(feature_unavailable_error(
            "PushBridge.registerToken",
            &self
                .unavailable_reason()
                .unwrap_or_else(|| "remote push bridge unavailable".to_owned()),
        ))
    }

    fn unregister(&self) -> Result<(), String> {
        Ok(())
    }
}

fn is_fcm_disabled_env() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(val) = std::env::var("LYREL_DISABLE_FCM") {
            let norm = val.trim().to_ascii_lowercase();
            return matches!(norm.as_str(), "1" | "true" | "yes" | "on");
        }
        false
    }
    #[cfg(target_arch = "wasm32")]
    {
        false
    }
}

#[derive(Default)]
struct PushBridgeState {
    next_revision: u64,
    current: Option<PushTokenRecordDto>,
    history: VecDeque<PushTokenChangeEventDto>,
    fcm_disabled_override: Option<bool>,
}

/// Core push token bridge controller backed by an injectable [`PushBridgeBackend`].
pub struct PushBridgeController {
    backend: Mutex<Arc<dyn PushBridgeBackend>>,
    state: Mutex<PushBridgeState>,
}

impl PushBridgeController {
    /// Creates a new controller with the provided platform backend.
    pub fn new(backend: Arc<dyn PushBridgeBackend>) -> Self {
        Self {
            backend: Mutex::new(backend),
            state: Mutex::new(PushBridgeState::default()),
        }
    }

    /// Replaces the active backend (e.g. when a native host attaches after startup).
    pub fn set_backend(&self, backend: Arc<dyn PushBridgeBackend>) {
        *self.backend.lock().unwrap_or_else(|e| e.into_inner()) = backend;
    }

    /// Overrides the `fcmDisabled` flag without restarting (useful for tests or F-Droid toggles).
    pub fn set_fcm_disabled(&self, disabled: bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.fcm_disabled_override = Some(disabled);
    }

    /// Returns the current availability and registration status without blocking.
    pub fn status(&self) -> PushBridgeStatusDto {
        let backend = self
            .backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let fcm_disabled = guard
            .fcm_disabled_override
            .unwrap_or_else(|| backend.fcm_disabled());
        let (availability, provider, reason) = if fcm_disabled {
            (
                PushBridgeAvailability::FcmDisabled,
                PushProviderKind::None,
                backend.unavailable_reason().or_else(|| {
                    Some(
                        "FCM is disabled in this build; fall back to live-connection local notifications"
                            .to_owned(),
                    )
                }),
            )
        } else if backend.is_attached() && backend.provider() != PushProviderKind::None {
            (PushBridgeAvailability::Available, backend.provider(), None)
        } else {
            (
                PushBridgeAvailability::Unavailable,
                PushProviderKind::None,
                backend.unavailable_reason().or_else(|| {
                    Some("remote push bridge is unavailable on this platform".to_owned())
                }),
            )
        };
        PushBridgeStatusDto {
            availability,
            provider,
            platform: backend.platform().to_owned(),
            fcm_disabled,
            registered: guard.current.is_some(),
            reason,
        }
    }

    /// Fetches a token from the attached native backend and records it.
    pub fn register_token(
        &self,
        now_ms: i64,
    ) -> Result<(PushTokenRecordDto, PushTokenChangeEventDto), String> {
        let backend = self
            .backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let fcm_disabled = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fcm_disabled_override
            .unwrap_or_else(|| backend.fcm_disabled());
        if fcm_disabled {
            return Err(feature_unavailable_error(
                "PushBridge.registerToken",
                "FCM is disabled in this build; fall back to live-connection local notifications",
            ));
        }
        if !backend.is_attached() || backend.provider() == PushProviderKind::None {
            return Err(feature_unavailable_error(
                "PushBridge.registerToken",
                &backend.unavailable_reason().unwrap_or_else(|| {
                    "remote push bridge is unavailable on this platform".to_owned()
                }),
            ));
        }
        let raw_token = backend.fetch_token()?;
        self.record_token(&raw_token, backend.provider(), now_ms)
    }

    /// Validates and records a platform push token, emitting a `"registered"` or `"changed"` event.
    pub fn record_token(
        &self,
        raw_token: &str,
        provider: PushProviderKind,
        updated_at_ms: i64,
    ) -> Result<(PushTokenRecordDto, PushTokenChangeEventDto), String> {
        let token = validate_push_token(raw_token)?;
        if provider == PushProviderKind::None {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "push token provider must be 'apns' or 'fcm'",
                false,
            ));
        }
        let platform = self
            .backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .platform()
            .to_owned();

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let previous = guard.current.as_ref().map(|r| r.token.clone());
        let kind = if previous.is_some() {
            "changed"
        } else {
            "registered"
        };
        guard.next_revision = guard.next_revision.saturating_add(1).max(1);
        let revision = guard.next_revision;
        let record = PushTokenRecordDto {
            token,
            provider,
            platform,
            updated_at_ms,
            revision,
        };
        guard.current = Some(record.clone());
        let event = PushTokenChangeEventDto {
            kind: kind.to_owned(),
            revision,
            record: Some(record.clone()),
            previous_token: previous,
        };
        push_history(&mut guard.history, event.clone());
        Ok((record, event))
    }

    /// Clears the recorded token and calls the native backend unregister hook when attached.
    pub fn unregister_token(&self) -> Result<(bool, Option<PushTokenChangeEventDto>), String> {
        let backend = self
            .backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if backend.is_attached() {
            backend.unregister()?;
        }
        Ok(self.clear_token())
    }

    /// Clears the locally recorded token without failing on unavailable backends.
    pub fn clear_token(&self) -> (bool, Option<PushTokenChangeEventDto>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(prev) = guard.current.take() else {
            return (false, None);
        };
        guard.next_revision = guard.next_revision.saturating_add(1).max(1);
        let revision = guard.next_revision;
        let event = PushTokenChangeEventDto {
            kind: "cleared".to_owned(),
            revision,
            record: None,
            previous_token: Some(prev.token),
        };
        push_history(&mut guard.history, event.clone());
        (true, Some(event))
    }

    /// Returns the currently recorded token, if any.
    pub fn current_token(&self) -> Option<PushTokenRecordDto> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current
            .clone()
    }

    /// Returns buffered token lifecycle events strictly newer than `after_revision`.
    pub fn poll_changes(&self, after_revision: u64) -> Vec<PushTokenChangeEventDto> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .history
            .iter()
            .filter(|evt| evt.revision > after_revision)
            .cloned()
            .collect()
    }
}

fn push_history(history: &mut VecDeque<PushTokenChangeEventDto>, event: PushTokenChangeEventDto) {
    while history.len() >= MAX_CHANGE_HISTORY {
        history.pop_front();
    }
    history.push_back(event);
}

fn validate_push_token(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.trim().is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "push token must not be empty",
            false,
        ));
    }
    if raw.len() > 4096 {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "push token exceeds maximum length of 4096 bytes",
            false,
        ));
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "push token must not contain whitespace or control characters",
            false,
        ));
    }
    Ok(raw.to_owned())
}

fn current_epoch_ms() -> i64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}

static SHARED_CONTROLLER: OnceLock<PushBridgeController> = OnceLock::new();
static NEXT_LISTENER_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static TOKEN_CHANGE_LISTENERS: RefCell<HashMap<u64, Callback<PushTokenChangeEventDto>>> =
        RefCell::new(HashMap::new());
}

fn shared_controller() -> &'static PushBridgeController {
    SHARED_CONTROLLER.get_or_init(|| PushBridgeController::new(Arc::new(DefaultPlatformBackend)))
}

fn emit_token_change(event: &PushTokenChangeEventDto) {
    let listeners: Vec<Callback<PushTokenChangeEventDto>> =
        TOKEN_CHANGE_LISTENERS.with(|map| map.borrow().values().cloned().collect());
    for listener in listeners {
        let _ = listener.call(event.clone());
    }
}

/// Registers native iOS/Android push handlers on the shared [`PushBridge`].
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn register_mobile_push_handlers(handlers: NativePushHandlers) {
    shared_controller().set_backend(Arc::new(RegisteredNativeBackend { handlers }));
}

/// Delivers a native OS push token registration or rotation event into the shared [`PushBridge`].
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn notify_mobile_push_token_changed(
    provider: PushProviderKind,
    token: &str,
    updated_at_ms: i64,
) -> Result<PushTokenRecordDto, String> {
    let (record, event) = shared_controller().record_token(token, provider, updated_at_ms)?;
    emit_token_change(&event);
    Ok(record)
}

/// Clears the shared [`PushBridge`] token when the OS invalidates it.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn notify_mobile_push_token_cleared() -> bool {
    let (cleared, event) = shared_controller().clear_token();
    if let Some(evt) = event {
        emit_token_change(&evt);
    }
    cleared
}

/// Mobile APNs/FCM push token bridge exposed to TSX as `PushBridge`.
///
/// Always reports explicit degradation status (`"fcmDisabled"` or `"unavailable"`) on
/// non-mobile, web, or F-Droid/no-FCM builds without panicking or blocking startup.
#[module]
pub struct PushBridge;

#[module]
impl PushBridge {
    /// Returns the current availability, provider, platform, and registration status.
    pub fn status() -> PushBridgeStatusDto {
        shared_controller().status()
    }

    /// Requests and registers the native APNs/FCM push token when available.
    ///
    /// Returns `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on desktop, web, or F-Droid/no-FCM builds.
    pub async fn register_token() -> Result<PushTokenRecordDto, String> {
        let (record, event) = shared_controller().register_token(current_epoch_ms())?;
        emit_token_change(&event);
        Ok(record)
    }

    /// Returns the currently recorded push token snapshot, if any.
    pub fn current_token() -> Option<PushTokenRecordDto> {
        shared_controller().current_token()
    }

    /// Returns buffered token lifecycle events with `revision > afterRevision`.
    pub fn poll_changes(after_revision: Option<u64>) -> Vec<PushTokenChangeEventDto> {
        shared_controller().poll_changes(after_revision.unwrap_or(0))
    }

    /// Subscribes to push token registration, rotation, and clear events.
    pub fn on_token_change(
        #[args(event)] listener: Callback<PushTokenChangeEventDto>,
        cx: &mut ModuleCx,
    ) -> Stop {
        let _ = cx;
        let id = NEXT_LISTENER_ID.fetch_add(1, Ordering::Relaxed);
        TOKEN_CHANGE_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            TOKEN_CHANGE_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
        })
    }

    /// Unregisters and clears the current push token (no-op returning `false` when none exists).
    pub async fn unregister_token() -> Result<bool, String> {
        let (cleared, event) = shared_controller().unregister_token()?;
        if let Some(evt) = event {
            emit_token_change(&evt);
        }
        Ok(cleared)
    }

    /// Records a platform push token received from an OS shell wrapper or test harness.
    pub fn record_token(
        token: String,
        provider: PushProviderKind,
        updated_at_ms: Option<i64>,
    ) -> Result<PushTokenRecordDto, String> {
        let ts = updated_at_ms.unwrap_or_else(current_epoch_ms);
        let (record, event) = shared_controller().record_token(&token, provider, ts)?;
        emit_token_change(&event);
        Ok(record)
    }

    /// Clears the locally recorded push token without invoking remote/OS unregistration.
    pub fn clear_token() -> bool {
        let (cleared, event) = shared_controller().clear_token();
        if let Some(evt) = event {
            emit_token_change(&evt);
        }
        cleared
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use super::*;
    use crate::error::CODE_FEATURE_UNAVAILABLE_ON_PLATFORM;

    struct MockPushBackend {
        platform: String,
        provider: PushProviderKind,
        fcm_disabled: bool,
        attached: bool,
        token: Mutex<Result<String, String>>,
        unregisters: AtomicU32,
    }

    impl PushBridgeBackend for MockPushBackend {
        fn platform(&self) -> &str {
            &self.platform
        }

        fn provider(&self) -> PushProviderKind {
            self.provider
        }

        fn fcm_disabled(&self) -> bool {
            self.fcm_disabled
        }

        fn is_attached(&self) -> bool {
            self.attached
        }

        fn unavailable_reason(&self) -> Option<String> {
            if self.fcm_disabled {
                Some("mock F-Droid no-FCM build".to_owned())
            } else if !self.attached {
                Some("mock bridge detached".to_owned())
            } else {
                None
            }
        }

        fn fetch_token(&self) -> Result<String, String> {
            self.token.lock().unwrap().clone()
        }

        fn unregister(&self) -> Result<(), String> {
            self.unregisters.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn default_non_mobile_platform_reports_unavailable_without_panic() {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            let ctrl = PushBridgeController::new(Arc::new(DefaultPlatformBackend));
            let status = ctrl.status();
            assert_eq!(status.availability, PushBridgeAvailability::Unavailable);
            assert_eq!(status.provider, PushProviderKind::None);
            assert!(!status.registered);
            assert!(status.reason.is_some());

            let err = ctrl.register_token(1_000).unwrap_err();
            assert!(
                err.starts_with(CODE_FEATURE_UNAVAILABLE_ON_PLATFORM),
                "unexpected error: {err}"
            );
            let (cleared, evt) = ctrl.unregister_token().unwrap();
            assert!(!cleared);
            assert!(evt.is_none());
        }
    }

    #[test]
    fn fcm_disabled_reports_explicit_degraded_status_and_blocks_registration() {
        let backend = Arc::new(MockPushBackend {
            platform: "android".to_owned(),
            provider: PushProviderKind::Fcm,
            fcm_disabled: true,
            attached: false,
            token: Mutex::new(Ok("fcm-should-not-be-used".to_owned())),
            unregisters: AtomicU32::new(0),
        });
        let ctrl = PushBridgeController::new(backend);
        let status = ctrl.status();
        assert_eq!(status.availability, PushBridgeAvailability::FcmDisabled);
        assert!(status.fcm_disabled);
        assert_eq!(status.provider, PushProviderKind::None);
        assert_eq!(status.platform, "android");
        assert!(status.reason.unwrap().contains("F-Droid"));

        let err = ctrl.register_token(1_000).unwrap_err();
        assert!(err.starts_with(CODE_FEATURE_UNAVAILABLE_ON_PLATFORM));
        assert!(ctrl.current_token().is_none());
    }

    #[test]
    fn apns_register_rotate_poll_and_unregister_lifecycle() {
        let backend = Arc::new(MockPushBackend {
            platform: "ios".to_owned(),
            provider: PushProviderKind::Apns,
            fcm_disabled: false,
            attached: true,
            token: Mutex::new(Ok("apns-token-001".to_owned())),
            unregisters: AtomicU32::new(0),
        });
        let ctrl = PushBridgeController::new(backend.clone());

        let (rec1, evt1) = ctrl.register_token(100).unwrap();
        assert_eq!(rec1.provider, PushProviderKind::Apns);
        assert_eq!(rec1.platform, "ios");
        assert_eq!(rec1.revision, 1);
        assert_eq!(evt1.kind, "registered");
        assert!(evt1.previous_token.is_none());
        assert!(ctrl.status().registered);

        // Debug representation must redact tokens.
        let debug_rec = format!("{rec1:?}");
        assert!(!debug_rec.contains("apns-token-001"));
        assert!(debug_rec.contains("[REDACTED]"));

        // Rotate token.
        *backend.token.lock().unwrap() = Ok("apns-token-002".to_owned());
        let (rec2, evt2) = ctrl.register_token(200).unwrap();
        assert_eq!(rec2.revision, 2);
        assert_eq!(evt2.kind, "changed");
        assert_eq!(evt2.previous_token.as_deref(), Some("apns-token-001"));
        assert_eq!(ctrl.current_token().unwrap().token, "apns-token-002");

        // Poll strictly after revision 1 returns only rotation.
        let polled = ctrl.poll_changes(1);
        assert_eq!(polled.len(), 1);
        assert_eq!(polled[0].revision, 2);
        assert_eq!(polled[0].kind, "changed");

        // Unregister invokes native hook and clears token.
        let (cleared, evt3) = ctrl.unregister_token().unwrap();
        assert!(cleared);
        assert_eq!(evt3.unwrap().kind, "cleared");
        assert_eq!(backend.unregisters.load(Ordering::SeqCst), 1);
        assert!(ctrl.current_token().is_none());
        assert!(!ctrl.status().registered);
    }

    #[test]
    fn record_token_rejects_empty_whitespace_and_none_provider() {
        let ctrl = PushBridgeController::new(Arc::new(DefaultPlatformBackend));
        assert!(ctrl.record_token("   ", PushProviderKind::Apns, 1).is_err());
        assert!(
            ctrl.record_token("has space", PushProviderKind::Fcm, 1)
                .is_err()
        );
        assert!(
            ctrl.record_token("valid-tok\n", PushProviderKind::Fcm, 1)
                .is_err()
        );
        // Note: trailing \n is trimmed, embed control char is rejected.
        assert!(
            ctrl.record_token("valid\0tok", PushProviderKind::Fcm, 1)
                .is_err()
        );
        assert!(
            ctrl.record_token("valid-tok", PushProviderKind::None, 1)
                .is_err()
        );
    }
}
