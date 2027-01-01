//! Offline example Lyrel plugin exercising all 27 lifecycle hooks, `agent.open.before`
//! contribution merging, and single-valued `launchWrap` policies (`same`, `conflict`, `omit`,
//! `invalid`).
//!
//! Policy is loaded dynamically on each hook invocation from `<dataDir>/hook-policy.json` (if
//! present), and every observed hook event is appended as JSONL to `<dataDir>/hook-events.jsonl`.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::thread;
use std::time::Duration;

use lyrel_plugin_sdk::{
    HookDecision, LaunchWrap, PluginContext, PluginHandler, PluginHookName, PluginLogLevel,
    PluginRegistration, PluginSdkError, PluginServer,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookRule {
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    patch: Option<Value>,
    #[serde(default)]
    warnings: Vec<String>,
    #[serde(default)]
    wrap: Option<LaunchWrap>,
    #[serde(default)]
    delay_ms: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookPolicy {
    #[serde(default)]
    rules: BTreeMap<String, HookRule>,
}

struct HookExamplePlugin {
    seq: u64,
}

impl HookExamplePlugin {
    fn new() -> Self {
        Self { seq: 0 }
    }

    fn record_event(&mut self, data_dir: &Path, hook: PluginHookName, payload: &Value) {
        self.seq += 1;
        let path = data_dir.join("hook-events.jsonl");
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let entry = json!({
                "seq": self.seq,
                "hook": hook.wire_name(),
                "payload": payload,
            });
            let _ = writeln!(file, "{entry}");
        }
    }

    fn load_policy(data_dir: &Path) -> HookPolicy {
        let path = data_dir.join("hook-policy.json");
        let Ok(raw) = fs::read_to_string(path) else {
            return HookPolicy::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }
}

impl PluginHandler for HookExamplePlugin {
    fn version(&self) -> &str {
        "0.1.0"
    }

    fn registration(&self) -> PluginRegistration {
        PluginRegistration {
            hooks: PluginHookName::ALL.to_vec(),
            ..Default::default()
        }
    }

    fn on_ready<W: Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
    ) -> Result<(), lyrel_plugin_sdk::IpcFrameError> {
        ctx.lyrel.log(
            PluginLogLevel::Info,
            "hook_plugin ready with all 27 hooks registered",
            None,
        )
    }

    fn on_hook<W: Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        hook: PluginHookName,
        payload: Value,
    ) -> Result<HookDecision, PluginSdkError> {
        let wire = hook.wire_name();
        self.record_event(ctx.data_dir, hook, &payload);
        let policy = Self::load_policy(ctx.data_dir);
        let Some(rule) = policy.rules.get(wire) else {
            return Ok(HookDecision::Continue);
        };

        if let Some(delay) = rule.delay_ms
            && delay > 0
        {
            thread::sleep(Duration::from_millis(delay));
        }

        match rule.action.as_deref() {
            Some("block") => Ok(HookDecision::Block {
                code: rule
                    .code
                    .clone()
                    .unwrap_or_else(|| "blocked_by_plugin".to_owned()),
                message: rule
                    .message
                    .clone()
                    .unwrap_or_else(|| format!("blocked {wire}")),
            }),
            Some("error") => Err(PluginSdkError::new(
                rule.code
                    .clone()
                    .unwrap_or_else(|| "hook_handler_failed".to_owned()),
                rule.message
                    .clone()
                    .unwrap_or_else(|| format!("handler failed on {wire}")),
            )),
            Some("modify") => Ok(HookDecision::Modify {
                patch: rule.patch.clone(),
                warnings: rule.warnings.clone(),
                wrap: rule.wrap.clone(),
            }),
            _ => Ok(HookDecision::Continue),
        }
    }
}

pub fn run() {
    let mut server = PluginServer::new(HookExamplePlugin::new());
    if let Err(err) = server.run_stdio() {
        eprintln!("hook_plugin exited with error: {err}");
        std::process::exit(1);
    }
}
