//! OMP CLI (`omp --mode rpc-ui`, default-disabled opt-in) **Provider** adapter split into
//! provider, session, stream event translation, and history import.

pub mod history_import;
pub mod provider;
pub mod session;
pub mod stream_events;

pub use history_import::{OmpImportedSession, import_omp_session_dir, write_branched_session_file};
pub use provider::{
    OMP_DEFAULT_COMMAND, OMP_DEFAULT_ENABLED, OMP_HOST_TOOL_LOAD_MODE, OMP_PROVIDER_ID, OmpConfig,
    OmpProvider, build_omp_native_tools, effective_signal_scope,
};
pub use session::OmpAgentSession;
pub(crate) use stream_events::merge_session_custom_env_and_args;
