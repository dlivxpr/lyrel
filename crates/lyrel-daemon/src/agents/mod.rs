//! **Agent session** domain module: models, `ProviderClient`/`AgentSession` traits,
//! `AgentManager` runtime coordination, dual serial lanes, SQLite persistence,
//! turn/permission/rewind coordination, provider handoff, queue, **Heartbeat**,
//! history import orchestration, and live stream event reduction.

pub mod heartbeat_scheduler;
pub mod history_import;
pub mod manager;
pub mod model;
pub mod orchestration_skills;
pub mod persistence;
pub mod provider_handoff;
pub mod queue;
pub mod queue_coordinator;
pub mod session_lanes;
pub mod skills;
pub mod stream_reducer;
pub mod subscriptions;
pub mod timeline;
pub mod traits;
pub mod turn_coordinator;

pub use manager::AgentManager;
pub use model::*;
pub use traits::*;
