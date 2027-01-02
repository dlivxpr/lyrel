//! Typed DTOs and pure JSON parsers for **Connected hosts**, **Hub**, Triggers-as-Code, and `network-tunnel`.

use nsh_core::prelude::*;
use serde_json::Value;

use crate::dto::{opt_str, payload_of, req_str, str_vec};
use crate::error::{CODE_RPC_ERROR, coded_error};

/// Local daemon identity inside a **Connected host** directory snapshot.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostSelfDto {
    /// Local daemon `serverId`.
    pub server_id: String,
    /// Local daemon display label.
    pub label: String,
}

/// Registered remote **Connected host** summary.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostSummaryDto {
    /// Stable registration identifier.
    pub registration_id: String,
    /// Pinned remote daemon `serverId` (once discovered).
    pub server_id: Option<String>,
    /// Optional operator label.
    pub label: Option<String>,
    /// Owning source ID (or percent-encoded `route:<principal>:<serverId>:<producer>`).
    pub source_id: String,
    /// Owning source deduplication key.
    pub source_key: String,
    /// Whether the registration is enabled.
    pub enabled: bool,
    /// Lifecycle status (`"connecting"`, `"online"`, `"offline"`, `"error"`, or `"disabled"`).
    pub status: String,
    /// Redacted target description (never carries credentials).
    pub target_description: String,
    /// ISO-8601 timestamp of the last online connection.
    pub last_online_at: Option<String>,
    /// ISO-8601 timestamp of the next scheduled retry.
    pub next_retry_at: Option<String>,
    /// Optional redacted error code.
    pub error_code: Option<String>,
    /// Optional redacted error message.
    pub error_message: Option<String>,
    /// JSON-serialized metadata map.
    pub metadata_json: String,
}

/// Response for `HostApi.hostsList`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostDirectoryDto {
    /// Local daemon identity.
    pub self_info: ConnectedHostSelfDto,
    /// Registered remote hosts.
    pub hosts: Vec<ConnectedHostSummaryDto>,
    /// Optional subscription ID when `observe: true`.
    pub subscription_id: Option<String>,
}

/// Input payload for `HostApi.hostsAdd`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostAddInputDto {
    /// Target connection URI/spec (e.g. `ws://...`, `relay://...`, or `ssh://...`).
    pub connection: String,
    /// Optional human-readable label.
    pub label: Option<String>,
    /// Optional source deduplication key.
    pub source_key: Option<String>,
    /// Optional JSON-serialized metadata string map (`{ "k": "v" }`).
    pub metadata_json: Option<String>,
}

/// Input payload for `HostApi.hostsUpdate`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostUpdateInputDto {
    /// Target **Connected host** registration ID.
    pub registration_id: String,
    /// Optional replacement label (`clear_label: true` sends `null`).
    pub label: Option<String>,
    /// When `true`, explicitly clears the label (`label: null`).
    pub clear_label: Option<bool>,
    /// Optional enable/disable toggle.
    pub enabled: Option<bool>,
    /// Optional replacement connection URI/spec.
    pub connection: Option<String>,
    /// Explicit operator confirmation to unpin and replace remote identity (requires `connection`).
    pub replace_identity: Option<bool>,
    /// Optional JSON-serialized replacement metadata string map.
    pub metadata_json: Option<String>,
}

/// Response for `HostApi.hostsRemove`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostRemoveResultDto {
    /// Removed registration ID.
    pub registration_id: String,
    /// Always `true` on success.
    pub removed: bool,
}

/// **Hub** relationship status snapshot.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct HubStatusDto {
    /// Lifecycle state (`"not_connected"`, `"pending"`, `"active"`, `"disconnecting"`, or `"revoked"`).
    pub state: String,
    /// Assigned daemon ID on the **Hub**, if enrolled.
    pub daemon_id: Option<String>,
    /// Normalized **Hub** origin URL, if enrolled.
    pub hub_origin: Option<String>,
    /// Explicit permissions currently granted to the **Hub** (default empty; requires `hub.execute`).
    pub permissions: Vec<String>,
    /// Timestamp of the last active connection, if any.
    pub connected_at: Option<String>,
    /// Redacted last error or `4403` mismatch/revocation reason.
    pub last_error: Option<String>,
}

/// Input payload for `HostApi.hubConnect`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct HubConnectInputDto {
    /// Direct **Hub** WebSocket URL (`wss://...` or loopback `ws://...`).
    pub hub_url: String,
    /// Enrollment / pairing token (never logged).
    pub token: String,
    /// Explicit permissions granted to the **Hub** (defaults to empty zero-permission grant).
    pub permissions: Option<Vec<String>>,
}

/// Response for `HostApi.hubDisconnect`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct HubDisconnectResultDto {
    /// Updated **Hub** relationship status.
    pub status: HubStatusDto,
    /// Optional non-fatal disconnect warning.
    pub warning: Option<String>,
}

/// Input payload for `HostApi.hubUpdatePermissions`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct HubPermissionsUpdateInputDto {
    /// Permissions to grant explicitly (e.g. `["hub.execute"]`).
    pub grant: Vec<String>,
    /// Permissions to revoke explicitly.
    pub revoke: Vec<String>,
}

/// One diagnostic emitted by `lyrel-workflows` during Triggers-as-Code validation.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TriggerDiagnosticDto {
    /// Severity level (`"error"` or `"warning"`).
    pub severity: String,
    /// Stable diagnostic code.
    pub code: String,
    /// Logical YAML/IR path.
    pub path: String,
    /// Optional 1-based line number.
    pub line: Option<u32>,
    /// Optional 1-based column number.
    pub column: Option<u32>,
    /// Human-readable message.
    pub message: String,
}

/// Validation result for one trigger YAML file.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TriggerValidationItemDto {
    /// Trigger file name (e.g. `daily-summary.yaml`).
    pub file_name: String,
    /// Compiled workflow identifier when valid.
    pub workflow_id: Option<String>,
    /// Whether static compilation and cycle checks passed with zero errors.
    pub valid: bool,
    /// Error diagnostics.
    pub errors: Vec<TriggerDiagnosticDto>,
    /// Non-fatal warnings.
    pub warnings: Vec<TriggerDiagnosticDto>,
}

/// Aggregated result for `HostApi.validateProjectTriggers`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProjectTriggersValidationDto {
    /// Scanned directory (`"lyrel"`, `"paseo_compat"`, or `None` if absent).
    pub source_dir: Option<String>,
    /// `true` when every discovered trigger is valid.
    pub all_valid: bool,
    /// Per-file validation outcomes.
    pub triggers: Vec<TriggerValidationItemDto>,
}

/// One-time ticket response for `HostApi.networkTunnelCreateTicket`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct NetworkTunnelTicketDto {
    /// One-time opaque tunnel ticket (never logged).
    pub ticket: String,
    /// RFC 3339 expiration timestamp.
    pub expires_at: String,
    /// Expiration timestamp in Unix epoch milliseconds.
    pub expires_at_ms: i64,
    /// Ticket lifetime in milliseconds (`30000` by default).
    pub ttl_ms: u64,
    /// Binary WebSocket upgrade path on the daemon (e.g. `"/ws/tunnel"`).
    pub path: String,
}

/// Parses a single `HostSummary` JSON object.
pub fn parse_connected_host_summary(v: &Value) -> Result<ConnectedHostSummaryDto, String> {
    let source = v.get("source").unwrap_or(&Value::Null);
    let err_obj = v.get("error").unwrap_or(&Value::Null);
    let metadata_json = v
        .get("metadata")
        .and_then(|m| serde_json::to_string(m).ok())
        .unwrap_or_else(|| "{}".to_owned());
    Ok(ConnectedHostSummaryDto {
        registration_id: req_str(v, "registrationId")?,
        server_id: opt_str(v, "serverId"),
        label: opt_str(v, "label"),
        source_id: opt_str(source, "id").unwrap_or_default(),
        source_key: opt_str(source, "key").unwrap_or_default(),
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        status: req_str(v, "status")?,
        target_description: opt_str(v, "targetDescription").unwrap_or_default(),
        last_online_at: opt_str(v, "lastOnlineAt"),
        next_retry_at: opt_str(v, "nextRetryAt"),
        error_code: opt_str(err_obj, "code").or_else(|| opt_str(v, "errorCode")),
        error_message: opt_str(err_obj, "message").or_else(|| opt_str(v, "errorMessage")),
        metadata_json,
    })
}

/// Parses `hosts.list.response`.
pub fn parse_hosts_list_response(resp: &Value) -> Result<ConnectedHostDirectoryDto, String> {
    let payload = payload_of(resp);
    let dir = payload
        .get("directory")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing directory in hosts.list", false))?;
    let self_val = dir
        .get("self")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing self in host directory", false))?;
    let hosts = dir
        .get("hosts")
        .and_then(Value::as_array)
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing hosts array", false))?
        .iter()
        .map(parse_connected_host_summary)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ConnectedHostDirectoryDto {
        self_info: ConnectedHostSelfDto {
            server_id: req_str(self_val, "serverId")?,
            label: opt_str(self_val, "label").unwrap_or_default(),
        },
        hosts,
        subscription_id: opt_str(payload, "subscriptionId"),
    })
}

/// Parses `hosts.add.response` and `hosts.update.response`.
pub fn parse_hosts_single_response(resp: &Value) -> Result<ConnectedHostSummaryDto, String> {
    let payload = payload_of(resp);
    let host = payload
        .get("host")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing host in response", false))?;
    parse_connected_host_summary(host)
}

/// Parses `hub.management.daemon.*` status objects.
pub fn parse_hub_status_response(resp: &Value) -> Result<HubStatusDto, String> {
    let payload = payload_of(resp);
    let s = payload.get("status").unwrap_or(payload);
    Ok(HubStatusDto {
        state: req_str(s, "state")?,
        daemon_id: opt_str(s, "daemonId"),
        hub_origin: opt_str(s, "hubOrigin"),
        permissions: str_vec(s, "permissions"),
        connected_at: opt_str(s, "connectedAt"),
        last_error: opt_str(s, "lastError"),
    })
}

/// Parses `hub.management.daemon.disconnect.response`.
pub fn parse_hub_disconnect_response(resp: &Value) -> Result<HubDisconnectResultDto, String> {
    let payload = payload_of(resp);
    Ok(HubDisconnectResultDto {
        status: parse_hub_status_response(payload)?,
        warning: opt_str(payload, "warning"),
    })
}

fn parse_diagnostic(v: &Value) -> TriggerDiagnosticDto {
    TriggerDiagnosticDto {
        severity: opt_str(v, "severity").unwrap_or_else(|| "error".to_owned()),
        code: opt_str(v, "code").unwrap_or_default(),
        path: opt_str(v, "path").unwrap_or_default(),
        line: v.get("line").and_then(Value::as_u64).map(|n| n as u32),
        column: v.get("column").and_then(Value::as_u64).map(|n| n as u32),
        message: opt_str(v, "message").unwrap_or_default(),
    }
}

/// Parses `lyrel.triggers.validate.response`.
pub fn parse_triggers_validate_response(
    resp: &Value,
) -> Result<ProjectTriggersValidationDto, String> {
    let payload = payload_of(resp);
    let val = payload
        .get("validation")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing validation in response", false))?;
    let triggers = val
        .get("triggers")
        .and_then(Value::as_array)
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing triggers array", false))?
        .iter()
        .map(|item| {
            let errors = item
                .get("errors")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(parse_diagnostic).collect::<Vec<_>>())
                .unwrap_or_default();
            let warnings = item
                .get("warnings")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(parse_diagnostic).collect::<Vec<_>>())
                .unwrap_or_default();
            Ok(TriggerValidationItemDto {
                file_name: req_str(item, "fileName")?,
                workflow_id: opt_str(item, "workflowId"),
                valid: item.get("valid").and_then(Value::as_bool).unwrap_or(false),
                errors,
                warnings,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let all_valid = triggers.iter().all(|t| t.valid);
    Ok(ProjectTriggersValidationDto {
        source_dir: opt_str(val, "sourceDir"),
        all_valid,
        triggers,
    })
}

/// Parses `network.tunnel.create_ticket.response`.
pub fn parse_network_tunnel_ticket_response(
    resp: &Value,
) -> Result<NetworkTunnelTicketDto, String> {
    let payload = payload_of(resp);
    Ok(NetworkTunnelTicketDto {
        ticket: req_str(payload, "ticket")?,
        expires_at: req_str(payload, "expiresAt")?,
        expires_at_ms: payload
            .get("expiresAtMs")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        ttl_ms: payload
            .get("ttlMs")
            .and_then(Value::as_u64)
            .unwrap_or(30_000),
        path: opt_str(payload, "path").unwrap_or_else(|| "/ws/tunnel".to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::access_pairing::*;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use lyrel_protocol::connection_offer::{
        ConnectionOffer, OFFER_FRAGMENT_PREFIX, encode_connection_offer,
    };
    use serde_json::json;

    #[test]
    fn parses_relay_access_hosts_hub_triggers_and_tunnel_payloads() {
        let relay = parse_relay_status_response(&json!({
            "type": "lyrel.relay.status.get.response",
            "payload": {
                "requestId": "r1",
                "status": {
                    "enabled": true,
                    "state": "connecting",
                    "endpoint": "relay.example.com:443",
                    "useTls": false,
                    "publicUseTls": true,
                    "pairingUrl": "lyrel://pair#offer=abc"
                }
            }
        }))
        .unwrap();
        assert!(relay.enabled);
        assert!(!relay.use_tls);
        assert!(relay.public_use_tls);

        let access = parse_access_status_response(&json!({
            "type": "access.status.get.response",
            "payload": {
                "policy": { "mode": "protected", "relayRequiresAuth": true, "updatedAt": "2026-12-27T00:00:00Z" },
                "currentAccount": { "id": "owner", "service": false, "label": "Owner", "permissions": ["access.manage"] }
            }
        }))
        .unwrap();
        assert_eq!(access.policy.mode, "protected");
        assert!(access.policy.relay_requires_auth);
        assert_eq!(access.current_account.permissions, vec!["access.manage"]);

        let pk = STANDARD.encode([3u8; 32]);
        let offer = ConnectionOffer::new_v2(
            "srv_1",
            &pk,
            "relay.example.com:443",
            Some(true),
            Some("inv_tok".to_owned()),
        )
        .unwrap();
        let app_link = format!(
            "lyrel://pair{OFFER_FRAGMENT_PREFIX}{}",
            encode_connection_offer(&offer).unwrap()
        );
        let inv = parse_access_invitation_create_response(&json!({
            "type": "access.invitation.create.response",
            "payload": {
                "invitation": {
                    "id": "inv_1",
                    "targetKind": "new_account",
                    "targetLabel": "Phone",
                    "targetPermissions": ["workspace.read"],
                    "expiresAt": "2026-12-28T00:00:00Z",
                    "createdByAccountId": "owner",
                    "createdAt": "2026-12-27T00:00:00Z"
                },
                "token": "inv_tok",
                "links": { "app": app_link }
            }
        }))
        .unwrap();
        assert!(
            inv.qr_data_url
                .as_deref()
                .unwrap()
                .starts_with("data:image/svg+xml;base64,")
        );

        let hosts = parse_hosts_list_response(&json!({
            "type": "hosts.list.response",
            "payload": {
                "directory": {
                    "self": { "serverId": "srv_a", "label": "Host A" },
                    "hosts": [{
                        "registrationId": "reg_1",
                        "serverId": "srv_b",
                        "label": "Host B",
                        "source": { "id": "owner", "key": "k1" },
                        "metadata": { "env": "dev" },
                        "enabled": true,
                        "status": "online",
                        "targetDescription": "ws://127.0.0.1:6790/ws"
                    }]
                }
            }
        }))
        .unwrap();
        assert_eq!(hosts.self_info.server_id, "srv_a");
        assert_eq!(hosts.hosts.len(), 1);
        assert_eq!(hosts.hosts[0].status, "online");

        let hub = parse_hub_status_response(&json!({
            "type": "hub.management.daemon.get_status.response",
            "payload": {
                "status": {
                    "state": "disconnected",
                    "permissions": []
                }
            }
        }))
        .unwrap();
        assert_eq!(hub.state, "disconnected");
        assert!(hub.permissions.is_empty());

        let trig = parse_triggers_validate_response(&json!({
            "type": "lyrel.triggers.validate.response",
            "payload": {
                "validation": {
                    "sourceDir": "lyrel",
                    "triggers": [{
                        "fileName": "bad.yaml",
                        "valid": false,
                        "errors": [{ "severity": "error", "code": "YAML_SYNTAX", "path": "$", "message": "oops" }],
                        "warnings": []
                    }]
                }
            }
        }))
        .unwrap();
        assert_eq!(trig.source_dir.as_deref(), Some("lyrel"));
        assert!(!trig.all_valid);

        let ticket = parse_network_tunnel_ticket_response(&json!({
            "type": "network.tunnel.create_ticket.response",
            "payload": {
                "ticket": "tkt_abc",
                "expiresAt": "2026-12-27T00:00:30Z",
                "expiresAtMs": 1000,
                "ttlMs": 30000,
                "path": "/ws/tunnel"
            }
        }))
        .unwrap();
        assert_eq!(ticket.ttl_ms, 30_000);
        assert_eq!(ticket.path, "/ws/tunnel");
    }

    #[test]
    fn rejects_missing_required_fields() {
        assert!(parse_relay_status_response(&json!({})).is_err());
        assert!(parse_access_status_response(&json!({})).is_err());
        assert!(parse_hosts_list_response(&json!({})).is_err());
        assert!(parse_hub_status_response(&json!({})).is_err());
        assert!(parse_triggers_validate_response(&json!({})).is_err());
        assert!(parse_network_tunnel_ticket_response(&json!({})).is_err());
    }
}
