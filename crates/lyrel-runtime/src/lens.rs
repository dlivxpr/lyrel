//! Extensible Command Lens registry and built-in Rust Command Lenses
//! (`git status`, `cargo test`, JSON viewer).
//!
//! Raw command bytes ALWAYS flow into `lyrel-vt`'s authoritative grid untouched.
//! Matched simple non-interactive main-screen commands emit an internal settled
//! `TSP flow` surface carrying `fold_start..=fold_end` logical line markers so
//! `lyrel-app` can fold the raw range and instantaneously unfold zero-copy on
//! user toggle or alt-screen entry.

use std::sync::Arc;

use lyrel_tsp::{Surface, WireNode};
use serde_json::{Map, Value, json};

pub const MAX_LENS_CAPTURE_BYTES: usize = 512 * 1024;

pub struct CommandContext<'a> {
    pub cmdline: &'a str,
    pub output: &'a str,
    pub exit_code: Option<i32>,
    pub start_anchor: u64,
    pub end_anchor: u64,
}

pub struct LensCard {
    pub lens_id: String,
    pub title: String,
    pub nodes: Vec<WireNode>,
}

/// Extensible Command Lens interface (implemented by built-in Rust lenses in M3a
/// and extended by `host.luau` plugins in M3b/#620).
pub trait CommandLens: Send + Sync {
    fn id(&self) -> &str;
    fn render(&self, ctx: &CommandContext<'_>) -> Option<LensCard>;
}

pub struct CommandLensRegistry {
    lenses: Vec<Arc<dyn CommandLens>>,
}

impl Default for CommandLensRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl CommandLensRegistry {
    pub fn with_builtins() -> Self {
        Self {
            lenses: vec![
                Arc::new(GitStatusLens),
                Arc::new(CargoTestLens),
                Arc::new(JsonViewerLens),
            ],
        }
    }

    /// Registers an additional lens (e.g. from `host.luau` in M3b).
    #[allow(dead_code)]
    pub fn register(&mut self, lens: Arc<dyn CommandLens>) {
        self.lenses.push(lens);
    }

    pub fn match_and_render(&self, ctx: &CommandContext<'_>) -> Option<LensCard> {
        if !is_simple_command(ctx.cmdline) {
            return None;
        }
        for lens in &self.lenses {
            if let Some(card) = lens.render(ctx) {
                return Some(card);
            }
        }
        None
    }

    pub fn build_flow_surface(
        &self,
        surface_id: String,
        ctx: &CommandContext<'_>,
    ) -> Option<Surface> {
        let card = self.match_and_render(ctx)?;
        Some(Surface::from_lens(
            surface_id,
            card.lens_id,
            card.title,
            ctx.start_anchor,
            ctx.end_anchor,
            card.nodes,
        ))
    }
}

/// Returns true only for simple non-interactive main-screen commands.
/// Rejects pipes (`|`), chains (`&&`, `||`, `;`, `&`), redirections (`>`, `<`),
/// command substitutions (`` ` ``, `$(`), and known interactive programs.
pub fn is_simple_command(cmdline: &str) -> bool {
    let trimmed = cmdline.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' && !in_single {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            if matches!(b, b'|' | b';' | b'>' | b'<' | b'&' | b'`') {
                return false;
            }
            if b == b'$' && bytes.get(i + 1) == Some(&b'(') {
                return false;
            }
        }
        i += 1;
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let Some(&program) = tokens.first() else {
        return false;
    };
    let prog = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .strip_suffix(".exe")
        .unwrap_or(program);
    if matches!(
        prog,
        "vim"
            | "nvim"
            | "vi"
            | "nano"
            | "emacs"
            | "less"
            | "more"
            | "top"
            | "htop"
            | "btop"
            | "man"
            | "ssh"
            | "tmux"
            | "screen"
            | "fzf"
            | "watch"
    ) {
        return false;
    }
    if prog == "git"
        && tokens
            .iter()
            .any(|t| matches!(*t, "-i" | "--interactive" | "-p" | "--patch"))
    {
        return false;
    }
    true
}

/// Strips ANSI CSI/OSC escape sequences so lenses parse clean command output.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            if i + 1 < bytes.len() {
                match bytes[i + 1] {
                    b'[' => {
                        i += 2;
                        while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                            i += 1;
                        }
                        if i < bytes.len() {
                            i += 1;
                        }
                        continue;
                    }
                    b']' | b'_' | b'P' => {
                        i += 2;
                        while i < bytes.len() {
                            if bytes[i] == 0x07 {
                                i += 1;
                                break;
                            }
                            if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                                i += 2;
                                break;
                            }
                            i += 1;
                        }
                        continue;
                    }
                    _ => {
                        i += 2;
                        continue;
                    }
                }
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            if ch != '\r' {
                out.push(ch);
            }
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn node(
    id: impl Into<String>,
    kind: impl Into<String>,
    props: Value,
    children: Vec<WireNode>,
) -> WireNode {
    let p = match props {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    WireNode {
        id: id.into(),
        k: kind.into(),
        p,
        c: children,
    }
}

struct GitStatusLens;

impl CommandLens for GitStatusLens {
    fn id(&self) -> &str {
        "builtin.git_status"
    }

    fn render(&self, ctx: &CommandContext<'_>) -> Option<LensCard> {
        let tokens: Vec<&str> = ctx.cmdline.split_whitespace().collect();
        if tokens.len() < 2 {
            return None;
        }
        let prog = tokens[0]
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(tokens[0])
            .strip_suffix(".exe")
            .unwrap_or(tokens[0]);
        if prog != "git" || tokens[1] != "status" {
            return None;
        }

        let clean = strip_ansi(ctx.output);
        let mut branch: Option<String> = None;
        let mut staged: Vec<String> = Vec::new();
        let mut modified: Vec<String> = Vec::new();
        let mut untracked: Vec<String> = Vec::new();
        let mut section = "";

        for raw_line in clean.lines() {
            let line = raw_line.trim_end();
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(b) = trimmed.strip_prefix("On branch ") {
                branch = Some(b.to_owned());
                continue;
            }
            if let Some(b) = trimmed.strip_prefix("## ") {
                branch = Some(b.to_owned());
                continue;
            }
            if trimmed.starts_with("Changes to be committed") {
                section = "staged";
                continue;
            }
            if trimmed.starts_with("Changes not staged for commit") {
                section = "modified";
                continue;
            }
            if trimmed.starts_with("Untracked files") {
                section = "untracked";
                continue;
            }
            if trimmed.starts_with('(') || trimmed.starts_with("no changes added") {
                continue;
            }
            if !section.is_empty() && (raw_line.starts_with('\t') || raw_line.starts_with("  ")) {
                match section {
                    "staged" => staged.push(trimmed.to_owned()),
                    "modified" => modified.push(trimmed.to_owned()),
                    "untracked" => untracked.push(trimmed.to_owned()),
                    _ => {}
                }
                continue;
            }
            // Short/porcelain format: XY path
            if line.len() >= 4 && &line[2..3] == " " {
                let x = line.as_bytes()[0];
                let y = line.as_bytes()[1];
                let path = line[3..].trim().to_owned();
                if x == b'?' && y == b'?' {
                    untracked.push(path);
                } else {
                    if x != b' ' {
                        staged.push(format!("{}: {path}", x as char));
                    }
                    if y != b' ' {
                        modified.push(format!("{}: {path}", y as char));
                    }
                }
            }
        }

        let mut header_children = Vec::new();
        if let Some(ref b) = branch {
            header_children.push(node(
                "git-branch",
                "badge",
                json!({ "text": format!("branch: {b}") }),
                vec![],
            ));
        }
        if staged.is_empty() && modified.is_empty() && untracked.is_empty() {
            header_children.push(node(
                "git-clean",
                "badge",
                json!({ "text": "clean" }),
                vec![],
            ));
        } else {
            if !staged.is_empty() {
                header_children.push(node(
                    "git-staged-count",
                    "badge",
                    json!({ "text": format!("staged: {}", staged.len()) }),
                    vec![],
                ));
            }
            if !modified.is_empty() {
                header_children.push(node(
                    "git-mod-count",
                    "badge",
                    json!({ "text": format!("modified: {}", modified.len()) }),
                    vec![],
                ));
            }
            if !untracked.is_empty() {
                header_children.push(node(
                    "git-untracked-count",
                    "badge",
                    json!({ "text": format!("untracked: {}", untracked.len()) }),
                    vec![],
                ));
            }
        }

        let mut nodes = vec![node("git-header", "row", json!({}), header_children)];
        let mut idx = 0usize;
        for (label, items) in [
            ("Staged", &staged),
            ("Modified", &modified),
            ("Untracked", &untracked),
        ] {
            for item in items.iter().take(32) {
                idx += 1;
                nodes.push(node(
                    format!("git-item-{idx}"),
                    "text",
                    json!({ "text": format!("[{label}] {item}") }),
                    vec![],
                ));
            }
        }

        Some(LensCard {
            lens_id: self.id().to_owned(),
            title: format!(
                "git status{}",
                branch.map_or(String::new(), |b| format!(" ({b})"))
            ),
            nodes,
        })
    }
}

struct CargoTestLens;

impl CommandLens for CargoTestLens {
    fn id(&self) -> &str {
        "builtin.cargo_test"
    }

    fn render(&self, ctx: &CommandContext<'_>) -> Option<LensCard> {
        let tokens: Vec<&str> = ctx.cmdline.split_whitespace().collect();
        if tokens.len() < 2 {
            return None;
        }
        let prog = tokens[0]
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(tokens[0])
            .strip_suffix(".exe")
            .unwrap_or(tokens[0]);
        if prog != "cargo" || !matches!(tokens[1], "test" | "nextest") {
            return None;
        }

        let clean = strip_ansi(ctx.output);
        let mut passed = 0usize;
        let mut failed = 0usize;
        let mut ignored = 0usize;
        let mut items: Vec<(String, String)> = Vec::new();
        let mut summary_line: Option<String> = None;

        for line in clean.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("test ") {
                if let Some((name, status)) = rest.rsplit_once(" ... ") {
                    let status = status.trim();
                    match status {
                        "ok" => passed += 1,
                        "FAILED" => failed += 1,
                        s if s.starts_with("ignored") => ignored += 1,
                        _ => {}
                    }
                    items.push((name.trim().to_owned(), status.to_owned()));
                } else if trimmed.starts_with("test result:") {
                    summary_line = Some(trimmed.to_owned());
                }
            }
        }

        if items.is_empty() && summary_line.is_none() {
            return None;
        }

        let overall = if failed > 0 || ctx.exit_code.is_some_and(|c| c != 0) {
            "FAILED"
        } else {
            "PASS"
        };
        let mut nodes = vec![node(
            "cargo-summary-row",
            "row",
            json!({}),
            vec![
                node("cargo-status", "badge", json!({ "text": overall }), vec![]),
                node(
                    "cargo-passed",
                    "badge",
                    json!({ "text": format!("{passed} passed") }),
                    vec![],
                ),
                node(
                    "cargo-failed",
                    "badge",
                    json!({ "text": format!("{failed} failed") }),
                    vec![],
                ),
                node(
                    "cargo-ignored",
                    "badge",
                    json!({ "text": format!("{ignored} ignored") }),
                    vec![],
                ),
            ],
        )];
        if let Some(summary) = summary_line {
            nodes.push(node(
                "cargo-result-line",
                "text",
                json!({ "text": summary }),
                vec![],
            ));
        }
        for (idx, (name, status)) in items.iter().take(40).enumerate() {
            nodes.push(node(
                format!("cargo-test-{idx}"),
                "text",
                json!({ "text": format!("{status}: {name}") }),
                vec![],
            ));
        }

        Some(LensCard {
            lens_id: self.id().to_owned(),
            title: format!("cargo test ({overall}: {passed} passed, {failed} failed)"),
            nodes,
        })
    }
}

struct JsonViewerLens;

impl CommandLens for JsonViewerLens {
    fn id(&self) -> &str {
        "builtin.json"
    }

    fn render(&self, ctx: &CommandContext<'_>) -> Option<LensCard> {
        let clean = strip_ansi(ctx.output);
        let trimmed = clean.trim();
        if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
            return None;
        }
        let parsed: Value = serde_json::from_str(trimmed).ok()?;
        let (kind_label, summary_rows) = match &parsed {
            Value::Object(map) => {
                let mut rows = Vec::new();
                for (idx, (k, v)) in map.iter().take(32).enumerate() {
                    let val_str = match v {
                        Value::String(s) => format!("{s:?}"),
                        other => other.to_string(),
                    };
                    rows.push(node(
                        format!("json-kv-{idx}"),
                        "text",
                        json!({ "text": format!("{k}: {val_str}") }),
                        vec![],
                    ));
                }
                (format!("JSON Object ({} keys)", map.len()), rows)
            }
            Value::Array(arr) => {
                let mut rows = Vec::new();
                for (idx, v) in arr.iter().take(32).enumerate() {
                    rows.push(node(
                        format!("json-el-{idx}"),
                        "text",
                        json!({ "text": format!("[{idx}] {v}") }),
                        vec![],
                    ));
                }
                (format!("JSON Array ({} items)", arr.len()), rows)
            }
            _ => return None,
        };

        let mut nodes = vec![node(
            "json-badge",
            "badge",
            json!({ "text": kind_label.clone() }),
            vec![],
        )];
        nodes.extend(summary_rows);

        Some(LensCard {
            lens_id: self.id().to_owned(),
            title: kind_label,
            nodes,
        })
    }
}

/// Command Lens adapter delegating to `host.luau` plugins registered inside
/// `lyrel_luau::host::HostPluginPool`.
pub struct LuauCommandLens {
    pool: Arc<lyrel_luau::host::HostPluginPool>,
}

impl LuauCommandLens {
    pub fn new(pool: Arc<lyrel_luau::host::HostPluginPool>) -> Self {
        Self { pool }
    }
}

impl CommandLens for LuauCommandLens {
    fn id(&self) -> &str {
        "luau.host_plugins"
    }

    fn render(&self, ctx: &CommandContext<'_>) -> Option<LensCard> {
        let plain = strip_ansi(ctx.output);
        let output = self.pool.render_lens(&lyrel_luau::host::HostLensContext {
            cmdline: ctx.cmdline.to_owned(),
            output: plain,
            exit_code: ctx.exit_code,
        })?;
        let mut children = Vec::new();
        children.push(node(
            "hdr",
            "text",
            json!({ "text": format!("{} ({})", output.title, output.plugin_id), "bold": true }),
            vec![],
        ));
        if !output.summary.is_empty() {
            children.push(node(
                "summary",
                "text",
                json!({ "text": output.summary }),
                vec![],
            ));
        }
        for (idx, line) in output.lines.iter().take(64).enumerate() {
            children.push(node(
                format!("line-{idx}"),
                "text",
                json!({ "text": line, "mono": true }),
                vec![],
            ));
        }
        Some(LensCard {
            lens_id: output.lens_id,
            title: output.title,
            nodes: vec![node("root", "column", json!({ "gap": 2 }), children)],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_command_filter_rejects_pipes_chains_redirects_and_interactive() {
        assert!(is_simple_command("git status"));
        assert!(is_simple_command("git status -sb"));
        assert!(is_simple_command("cargo test -p lyrel-tsp"));
        assert!(is_simple_command("curl -s https://example.com/api"));
        assert!(!is_simple_command("git status | head -n 5"));
        assert!(!is_simple_command("cargo test && echo done"));
        assert!(!is_simple_command("cargo test || true"));
        assert!(!is_simple_command("git status; ls"));
        assert!(!is_simple_command("git status > out.txt"));
        assert!(!is_simple_command("jq . < data.json"));
        assert!(!is_simple_command("vim src/main.rs"));
        assert!(!is_simple_command("git add -p"));
        assert!(!is_simple_command(""));
    }

    #[test]
    fn builtin_lenses_match_git_status_cargo_test_and_json() {
        let reg = CommandLensRegistry::with_builtins();

        let git = reg
            .match_and_render(&CommandContext {
                cmdline: "git status",
                output: "On branch main\nChanges not staged for commit:\n\tmodified:   src/lib.rs\n",
                exit_code: Some(0),
                start_anchor: 10,
                end_anchor: 14,
            })
            .expect("git status lens");
        assert_eq!(git.lens_id, "builtin.git_status");

        let cargo = reg
            .match_and_render(&CommandContext {
                cmdline: "cargo test",
                output: "test a ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored\n",
                exit_code: Some(0),
                start_anchor: 20,
                end_anchor: 25,
            })
            .expect("cargo test lens");
        assert_eq!(cargo.lens_id, "builtin.cargo_test");

        let json = reg
            .match_and_render(&CommandContext {
                cmdline: "cat status.json",
                output: "{\"ok\":true,\"count\":3}\n",
                exit_code: Some(0),
                start_anchor: 30,
                end_anchor: 32,
            })
            .expect("json viewer lens");
        assert_eq!(json.lens_id, "builtin.json");

        // Piped command must NOT match any lens.
        assert!(
            reg.match_and_render(&CommandContext {
                cmdline: "git status | cat",
                output: "On branch main\n",
                exit_code: Some(0),
                start_anchor: 40,
                end_anchor: 42,
            })
            .is_none()
        );
    }

    #[test]
    fn luau_host_plugin_registers_custom_command_lens_into_registry_and_builds_flow_surface() {
        let dir = tempfile::tempdir().unwrap();
        let pdir = dir.path().join("custom");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("plugin.toml"),
            "id = \"custom\"\nname = \"Custom\"\nversion = \"1.0.0\"\napi_version = 1\n[capabilities]\ncommand_lenses = true\n",
        )
        .unwrap();
        std::fs::write(
            pdir.join("host.luau"),
            r#"--!strict
local M = {}
function M.init(): ()
    lyrel.register_lens({
        id = "plugin.custom_lint",
        match_prefix = "custom-lint",
        render = function(ctx)
            return {
                title = "Custom Lint Card",
                summary = "ok: " .. ctx.cmdline,
                lines = { "0 errors" },
            }
        end,
    })
end
return M
"#,
        )
        .unwrap();

        let pool = Arc::new(lyrel_luau::host::HostPluginPool::load_from_dir(dir.path()));
        let mut reg = CommandLensRegistry::with_builtins();
        reg.register(Arc::new(LuauCommandLens::new(pool)));

        let surface = reg
            .build_flow_surface(
                "lens-luau-1".to_owned(),
                &CommandContext {
                    cmdline: "custom-lint src/",
                    output: "0 errors\n",
                    exit_code: Some(0),
                    start_anchor: 100,
                    end_anchor: 105,
                },
            )
            .expect("Luau custom Command Lens should produce a TSP flow surface");
        assert_eq!(surface.id, "lens-luau-1");
        assert_eq!(surface.lens_id.as_deref(), Some("plugin.custom_lint"));
        assert_eq!(surface.fold_start, Some(100));
        assert_eq!(surface.fold_end, Some(105));
    }
}
