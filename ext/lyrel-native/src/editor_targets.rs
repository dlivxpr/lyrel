//! Honest external editor and file-manager target registry.
//!
//! The registry is deliberately metadata-only: Lyrel does not currently probe or
//! launch editor-specific processes. Desktop path actions remain owned by the
//! existing `HostApi.openPath` / `HostApi.revealPath` APIs, while this module
//! gives clients a stable validation surface for target IDs and honest
//! capability gating on every platform, including `wasm32`.

use nsh_core::prelude::*;

/// Kind of native target in the external-target registry.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct EditorTargetDto {
    /// Stable target identifier used by client preferences and menus.
    pub id: String,
    /// Human-readable target label.
    pub label: String,
    /// Either `editor` or `fileManager`.
    pub kind: String,
    /// Target platform family (`desktop` for cross-platform editors, or a native file manager OS).
    pub platform: String,
    /// Whether the target accepts file line/column positioning when launched.
    pub supports_line_column: bool,
}

const TARGETS: &[(&str, &str, &str, &str, bool)] = &[
    ("cursor", "Cursor", "editor", "desktop", true),
    ("trae", "Trae", "editor", "desktop", true),
    ("kiro", "Kiro", "editor", "desktop", true),
    ("vscode", "VS Code", "editor", "desktop", true),
    (
        "vscode-insiders",
        "VS Code Insiders",
        "editor",
        "desktop",
        true,
    ),
    ("vscodium", "VSCodium", "editor", "desktop", true),
    ("zed", "Zed", "editor", "desktop", true),
    ("antigravity", "Antigravity", "editor", "desktop", true),
    (
        "android-studio",
        "Android Studio",
        "editor",
        "desktop",
        true,
    ),
    ("xcode", "Xcode", "editor", "desktop", true),
    ("intellij-idea", "IntelliJ IDEA", "editor", "desktop", true),
    ("aqua", "Aqua", "editor", "desktop", true),
    ("clion", "CLion", "editor", "desktop", true),
    ("datagrip", "DataGrip", "editor", "desktop", true),
    ("dataspell", "DataSpell", "editor", "desktop", true),
    ("goland", "GoLand", "editor", "desktop", true),
    ("phpstorm", "PhpStorm", "editor", "desktop", true),
    ("pycharm", "PyCharm", "editor", "desktop", true),
    ("rider", "Rider", "editor", "desktop", true),
    ("rubymine", "RubyMine", "editor", "desktop", true),
    ("rustrover", "RustRover", "editor", "desktop", true),
    ("webstorm", "WebStorm", "editor", "desktop", true),
    ("finder", "Finder", "fileManager", "macos", false),
    ("explorer", "Explorer", "fileManager", "windows", false),
    (
        "linux-file-manager",
        "File manager",
        "fileManager",
        "linux",
        false,
    ),
];

fn target_dto(target: &(&str, &str, &str, &str, bool)) -> EditorTargetDto {
    EditorTargetDto {
        id: target.0.to_owned(),
        label: target.1.to_owned(),
        kind: target.2.to_owned(),
        platform: target.3.to_owned(),
        supports_line_column: target.4,
    }
}

#[cfg(target_arch = "wasm32")]
fn platform_hint_str() -> &'static str {
    "web"
}

#[cfg(target_os = "windows")]
fn platform_hint_str() -> &'static str {
    "windows"
}

#[cfg(target_os = "macos")]
fn platform_hint_str() -> &'static str {
    "macos"
}

#[cfg(target_os = "linux")]
fn platform_hint_str() -> &'static str {
    "linux"
}

#[cfg(not(any(
    target_arch = "wasm32",
    target_os = "windows",
    target_os = "macos",
    target_os = "linux"
)))]
fn platform_hint_str() -> &'static str {
    "unknown"
}

/// Static external target registry and honest native capability gate.
#[module]
pub struct EditorTargets;

#[module]
impl EditorTargets {
    /// Returns the stable metadata-only registry of 25 known external targets.
    pub fn list() -> Vec<EditorTargetDto> {
        TARGETS.iter().map(target_dto).collect()
    }

    /// Returns one registered target or a stable invalid-target error.
    pub fn describe(target_id: String) -> Result<EditorTargetDto, String> {
        let id = target_id.trim();
        TARGETS
            .iter()
            .find(|target| target.0 == id)
            .map(target_dto)
            .ok_or_else(|| format!("ERR_INVALID_EDITOR_TARGET: unknown target '{id}'"))
    }

    /// Returns the runtime platform hint used for client capability filtering.
    pub fn platform_hint() -> String {
        platform_hint_str().to_owned()
    }

    /// Returns whether native target probing is wired for this build.
    ///
    /// This is `false` intentionally until a platform-specific probe contract
    /// exists; callers must not infer installation or launch availability from
    /// the static registry.
    pub fn native_probe_available() -> bool {
        false
    }

    /// Returns installed targets when probing exists; currently always empty.
    pub fn available() -> Vec<EditorTargetDto> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_expected_target_count_and_kinds() {
        assert_eq!(EditorTargets::list().len(), 25);
        assert_eq!(
            EditorTargets::list()
                .iter()
                .filter(|target| target.kind == "editor")
                .count(),
            22
        );
        assert_eq!(
            EditorTargets::list()
                .iter()
                .filter(|target| target.kind == "fileManager")
                .count(),
            3
        );
    }

    #[test]
    fn registry_validation_rejects_unknown_ids_without_launching() {
        assert_eq!(
            EditorTargets::describe("vscode".into()).unwrap().label,
            "VS Code"
        );
        let err = EditorTargets::describe("not-installed".into()).unwrap_err();
        assert!(err.starts_with("ERR_INVALID_EDITOR_TARGET"));
        assert!(!EditorTargets::native_probe_available());
        assert!(EditorTargets::available().is_empty());
    }
}
