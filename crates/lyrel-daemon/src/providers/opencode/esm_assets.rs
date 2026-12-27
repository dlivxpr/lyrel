//! Static minimal ESM bridge package deployed into OpenCode's plugin configuration directory.
//!
//! Lyrel itself executes ZERO Node.js: these files are pure static assets written atomically so
//! OpenCode loads the bridge plugin inside its own runtime, enables per-session `session-mcp`
//! without touching global MCP configuration, enforces the `2.0.29+` `permission.assert` gate,
//! and bridges structured output back to `/_internal/opencode`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::agent_types::AgentProviderError;
use crate::atomic_fs::{ensure_private_dir, write_file_atomic};

/// Directory name created inside the OpenCode plugin configuration directory.
pub const OPENCODE_BRIDGE_DIR_NAME: &str = "lyrel-opencode-bridge";

/// Static `package.json` for the OpenCode ESM bridge package.
pub const BRIDGE_PACKAGE_JSON: &str = r#"{
  "name": "lyrel-opencode-bridge",
  "version": "1.0.0",
  "private": true,
  "type": "module",
  "main": "./index.js",
  "exports": {
    ".": "./index.js"
  }
}
"#;

/// Static `index.js` ESM bridge plugin loaded by OpenCode itself (zero Node.js in Lyrel).
///
/// Key invariants:
/// - Uses scoped `session-mcp` per session; NEVER mutates global OpenCode MCP registries.
/// - Enforces the `2.0.29+` `permission.assert` gate and rejects older v2 runtimes cleanly.
/// - Bridges tool execution and structured output to the authenticated `/_internal/opencode`
///   loopback bridge.
pub const BRIDGE_INDEX_JS: &str = r#"// Generated static asset deployed by Lyrel (zero Node.js executed by Lyrel).
// Scoped session-mcp bridge with 2.0.29+ permission.assert gate and structured output forwarding.

export const MIN_PERMISSION_ASSERT_VERSION = "2.0.29";
export const BRIDGE_PREFIX = "/_internal/opencode";

function parseTriplet(raw) {
  if (typeof raw !== "string") return null;
  const cleaned = raw.trim().replace(/^v/i, "").split("+")[0].split("-")[0];
  const parts = cleaned.split(".");
  if (parts.length < 2) return null;
  const major = Number.parseInt(parts[0], 10);
  const minor = Number.parseInt(parts[1], 10);
  const patch = parts.length >= 3 ? Number.parseInt(parts[2], 10) : 0;
  if ([major, minor, patch].some((n) => !Number.isFinite(n) || n < 0)) return null;
  return [major, minor, patch];
}

export function supportsPermissionAssert(versionRaw) {
  const ver = parseTriplet(versionRaw);
  if (!ver || ver[0] !== 2) return false;
  const min = [2, 0, 29];
  for (let i = 0; i < 3; i++) {
    if (ver[i] > min[i]) return true;
    if (ver[i] < min[i]) return false;
  }
  return true;
}

async function bridgePost(bridgeUrl, bridgeToken, path, payload) {
  const res = await fetch(`${bridgeUrl.replace(/\/+$/, "")}${path}`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "Authorization": `Bearer ${bridgeToken}`,
    },
    body: JSON.stringify(payload),
  });
  const text = await res.text();
  let data = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    data = { raw: text };
  }
  return { ok: res.ok, status: res.status, data };
}

export function createLyrelBridgePlugin(options = {}) {
  const bridgeUrl = options.bridgeUrl ?? process.env.LYREL_OPENCODE_BRIDGE_URL ?? "";
  const bridgeToken = options.bridgeToken ?? process.env.LYREL_OPENCODE_BRIDGE_TOKEN ?? "";
  const opencodeVersion = options.opencodeVersion ?? process.env.LYREL_OPENCODE_VERSION ?? "";

  return {
    name: "lyrel-opencode-bridge",
    sessionMcp: true,
    globalMcpRegistration: false,
    supportsPermissionAssert: supportsPermissionAssert(opencodeVersion),

    async createSessionMcp(sessionId) {
      if (!supportsPermissionAssert(opencodeVersion)) {
        return {
          ok: false,
          code: "opencode_permission_assert_unsupported",
          message: `OpenCode ${opencodeVersion || "unknown"} does not support permission.assert; requires v2 >= ${MIN_PERMISSION_ASSERT_VERSION}`,
        };
      }
      if (!bridgeUrl || !bridgeToken) {
        return {
          ok: false,
          code: "opencode_bridge_unconfigured",
          message: "Missing LYREL_OPENCODE_BRIDGE_URL or LYREL_OPENCODE_BRIDGE_TOKEN",
        };
      }
      const listed = await bridgePost(bridgeUrl, bridgeToken, "/tools/list", { sessionId });
      if (!listed.ok) {
        return { ok: false, code: "opencode_bridge_error", status: listed.status, data: listed.data };
      }
      return {
        ok: true,
        mode: "session-mcp",
        sessionId,
        tools: listed.data?.tools ?? [],
        async callTool(name, args = {}) {
          const perm = await bridgePost(bridgeUrl, bridgeToken, "/permission/assert", {
            sessionId,
            toolName: name,
            arguments: args,
          });
          if (!perm.ok || perm.data?.decision !== "allow") {
            return {
              ok: false,
              code: perm.data?.code ?? "permission_denied",
              decision: perm.data?.decision ?? "deny",
              message: perm.data?.message ?? "Tool execution blocked by permission.assert",
            };
          }
          return bridgePost(bridgeUrl, bridgeToken, "/tools/call", {
            sessionId,
            name,
            arguments: args,
          });
        },
        async emitStructuredOutput(output) {
          return bridgePost(bridgeUrl, bridgeToken, "/structured-output", {
            sessionId,
            output,
          });
        },
      };
    },
  };
}

export default createLyrelBridgePlugin;
"#;

/// Metadata describing a deployed static ESM bridge package directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployedEsmBridge {
    pub package_dir: PathBuf,
    pub package_json_path: PathBuf,
    pub entrypoint_path: PathBuf,
    pub manifest_path: PathBuf,
}

/// Atomically writes the minimal static ESM bridge package into `<plugin_config_dir>/lyrel-opencode-bridge`.
pub fn deploy_esm_bridge_package(
    plugin_config_dir: &Path,
) -> Result<DeployedEsmBridge, AgentProviderError> {
    let package_dir = plugin_config_dir.join(OPENCODE_BRIDGE_DIR_NAME);
    ensure_private_dir(&package_dir).map_err(|err| AgentProviderError::Other {
        code: "opencode_bridge_deploy_failed",
        message: format!(
            "Failed to create OpenCode plugin directory '{}': {err}",
            package_dir.display()
        ),
    })?;

    let package_json_path = package_dir.join("package.json");
    let entrypoint_path = package_dir.join("index.js");
    let manifest_path = package_dir.join("manifest.json");

    let manifest = serde_json::to_vec_pretty(&json!({
        "name": OPENCODE_BRIDGE_DIR_NAME,
        "version": "1.0.0",
        "bridgePrefix": "/_internal/opencode",
        "minV2Version": "2.0.10",
        "minPermissionAssertVersion": "2.0.29",
        "sessionMcp": true,
        "globalMcpRegistration": false,
        "structuredOutput": true
    }))
    .map_err(|err| AgentProviderError::Other {
        code: "opencode_bridge_deploy_failed",
        message: format!("Failed to serialize OpenCode bridge manifest: {err}"),
    })?;

    write_file_atomic(&package_json_path, BRIDGE_PACKAGE_JSON.as_bytes()).map_err(|err| {
        AgentProviderError::Other {
            code: "opencode_bridge_deploy_failed",
            message: format!("Failed to write package.json: {err}"),
        }
    })?;
    write_file_atomic(&entrypoint_path, BRIDGE_INDEX_JS.as_bytes()).map_err(|err| {
        AgentProviderError::Other {
            code: "opencode_bridge_deploy_failed",
            message: format!("Failed to write index.js: {err}"),
        }
    })?;
    write_file_atomic(&manifest_path, &manifest).map_err(|err| AgentProviderError::Other {
        code: "opencode_bridge_deploy_failed",
        message: format!("Failed to write manifest.json: {err}"),
    })?;

    Ok(DeployedEsmBridge {
        package_dir,
        package_json_path,
        entrypoint_path,
        manifest_path,
    })
}
