//! Pi CLI (`pi --mode rpc`) **Provider** adapter split into extensions, provider, session,
//! stream event translation, and history import.

pub mod extensions;
pub mod history_import;
pub mod provider;
pub mod session;
pub mod stream_events;

pub use extensions::{
    PiExtensionAdapter, PiExtensionCategory, PiExtensionRegistry, PiMcpDetection, PiMcpKind,
    write_system_prompt_extension,
};
pub use history_import::{PiImportedSession, import_pi_session_jsonl};
pub use provider::{
    PI_DEFAULT_COMMAND, PI_EXTENSION_ADAPTER_COUNT, PI_PROVIDER_ID, PiCommandInfo, PiConfig,
    PiProvider, PreparedPiPrompt, model_supports_images, prepare_pi_prompt,
};
pub use session::PiAgentSession;
