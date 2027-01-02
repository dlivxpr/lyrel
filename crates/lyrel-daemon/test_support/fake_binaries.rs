#[path = "fakes/cloudflared.rs"]
mod m_cloudflared;
#[path = "fakes/fake_acp.rs"]
mod m_fake_acp;
#[path = "fakes/fake_acp_agent.rs"]
mod m_fake_acp_agent;
#[path = "fakes/fake_claude.rs"]
mod m_fake_claude;
#[path = "fakes/fake_cli.rs"]
mod m_fake_cli;
#[path = "fakes/fake_codex.rs"]
mod m_fake_codex;
#[path = "fakes/fake_muse.rs"]
mod m_fake_muse;
#[path = "fakes/fake_omp.rs"]
mod m_fake_omp;
#[path = "fakes/fake_omp_v19.rs"]
mod m_fake_omp_v19;
#[path = "fakes/fake_opencode.rs"]
mod m_fake_opencode;
#[path = "fakes/fake_opencode_v27.rs"]
mod m_fake_opencode_v27;
#[path = "fakes/fake_pi.rs"]
mod m_fake_pi;
#[path = "fakes/fake_pi_v1_12.rs"]
mod m_fake_pi_v1_12;
#[path = "fakes/fake_rpc_echo.rs"]
mod m_fake_rpc_echo;
#[path = "fakes/fake_wrapper.rs"]
mod m_fake_wrapper;
#[path = "fakes/gh.rs"]
mod m_gh;
#[path = "fakes/glab.rs"]
mod m_glab;
#[path = "fakes/hello_plugin.rs"]
mod m_hello_plugin;
#[path = "fakes/hook_and_tool_plugin.rs"]
mod m_hook_and_tool_plugin;
#[path = "fakes/hook_plugin.rs"]
mod m_hook_plugin;
#[path = "fakes/provider_plugin.rs"]
mod m_provider_plugin;
#[path = "fakes/script.rs"]
mod m_script;
#[path = "fakes/script_cloudflared.rs"]
mod m_script_cloudflared;
#[path = "fakes/speech_worker.rs"]
mod m_speech_worker;
#[path = "fakes/tailscale.rs"]
mod m_tailscale;
#[path = "fakes/tea.rs"]
mod m_tea;
#[path = "fakes/usage_agy.rs"]
mod m_usage_agy;
#[path = "fakes/usage_muse.rs"]
mod m_usage_muse;
#[path = "fakes/usage_omp.rs"]
mod m_usage_omp;
#[path = "fakes/usage_omp_overflow_hang.rs"]
mod m_usage_omp_overflow_hang;
#[path = "fakes/usage_omp_sleep.rs"]
mod m_usage_omp_sleep;
#[path = "fakes/voice_worker.rs"]
mod m_voice_worker;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args
        .windows(2)
        .find(|w| w[0] == "--lyrel-fake-mode")
        .map(|w| w[1].clone())
        .or_else(|| {
            std::env::var("LYREL_FAKE_MODE")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| {
            let arg0 = std::env::args_os().next().unwrap_or_default();
            let path = std::path::Path::new(&arg0);
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
        });
    match mode.as_str() {
        "gh" => m_gh::run(),
        "glab" => m_glab::run(),
        "tea" => m_tea::run(),
        "cloudflared" => m_cloudflared::run(),
        "tailscale" => m_tailscale::run(),
        "script" => m_script::run(),
        "script_cloudflared" => m_script_cloudflared::run(),
        "fake_claude" => m_fake_claude::run(),
        "fake_codex" => m_fake_codex::run(),
        "fake_wrapper" => m_fake_wrapper::run(),
        "fake_opencode" => m_fake_opencode::run(),
        "fake_rpc_echo" => m_fake_rpc_echo::run(),
        "fake_pi" => m_fake_pi::run(),
        "fake_omp" => m_fake_omp::run(),
        "fake_acp" => m_fake_acp::run(),
        "fake_muse" => m_fake_muse::run(),
        "fake_omp_v19" => m_fake_omp_v19::run(),
        "fake_pi_v1_12" => m_fake_pi_v1_12::run(),
        "fake_acp_agent" => m_fake_acp_agent::run(),
        "fake_opencode_v27" => m_fake_opencode_v27::run(),
        "fake_cli" => m_fake_cli::run(),
        "usage_omp" => m_usage_omp::run(),
        "usage_agy" => m_usage_agy::run(),
        "usage_muse" => m_usage_muse::run(),
        "voice_worker" => m_voice_worker::run(),
        "hello_plugin" => m_hello_plugin::run(),
        "hook_plugin" => m_hook_plugin::run(),
        "provider_plugin" => m_provider_plugin::run(),
        "usage_omp_sleep" => m_usage_omp_sleep::run(),
        "usage_omp_overflow_hang" => m_usage_omp_overflow_hang::run(),
        "hook_and_tool_plugin" => m_hook_and_tool_plugin::run(),
        "speech_worker" => m_speech_worker::run(),
        other => {
            eprintln!("lyrel-test-fake: unknown mode '{other}'");
            std::process::exit(127);
        }
    }
}
