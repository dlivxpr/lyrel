//! Registry of built-in standalone and provider-embedded pure-Rust **Usage sources** (Slice 5).

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod copilot;
pub mod cursor;
pub mod grok;
pub mod kimi;
pub mod minimax;
pub mod mistral_vibe;
pub mod muse;
pub mod omp;
pub mod opencode_go;
pub mod openrouter_host;
pub mod zai;

use std::sync::Arc;

use crate::usage::UsageSource;

/// Returns all 14 built-in pure-Rust **Usage sources** (11 standalone + 3 provider-embedded).
pub fn default_all_sources() -> Vec<Arc<dyn UsageSource>> {
    vec![
        // 11 standalone sources
        Arc::new(claude::ClaudeUsageSource),
        Arc::new(codex::CodexUsageSource),
        Arc::new(copilot::CopilotUsageSource),
        Arc::new(cursor::CursorUsageSource),
        Arc::new(grok::GrokUsageSource),
        Arc::new(kimi::KimiUsageSource),
        Arc::new(minimax::MiniMaxUsageSource),
        Arc::new(omp::OmpUsageSource::new()),
        Arc::new(opencode_go::OpenCodeGoUsageSource),
        Arc::new(openrouter_host::OpenRouterHostUsageSource),
        Arc::new(zai::ZaiUsageSource),
        // 3 provider-embedded sources
        Arc::new(antigravity::AntigravityUsageSource),
        Arc::new(mistral_vibe::MistralVibeUsageSource),
        Arc::new(muse::MuseUsageSource::new()),
    ]
}
