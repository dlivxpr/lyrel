//! Complete `lyrel.db` SQLite schema matching Paseo `v0.22.4` (11 modules, 28 tables).

use lyrel_protocol::envelope::DaemonPermission;
use rusqlite::{Connection, Result as SqlResult};

/// A single append-only schema migration step.
pub struct Migration {
    /// SQL statements executed in order to apply this migration.
    pub up: fn(&Connection) -> SqlResult<()>,
    /// Marks migrations that prevent older daemons from safely reading this module.
    pub breaking: bool,
}

/// A versioned schema module stored in `schema_versions`.
pub struct SchemaModule {
    /// Stable module name persisted as `schema_versions.module`.
    pub name: &'static str,
    /// Append-only migration history; `version` equals `migrations.len()`.
    pub migrations: &'static [Migration],
}

/// All 9 additive semantic permissions granted to the seeded `owner` account.
pub const OWNER_PERMISSIONS: [DaemonPermission; 9] = [
    DaemonPermission::DaemonRead,
    DaemonPermission::DaemonManage,
    DaemonPermission::TunnelManage,
    DaemonPermission::AccessManage,
    DaemonPermission::WorkspaceRead,
    DaemonPermission::WorkspaceWrite,
    DaemonPermission::WorkspaceManage,
    DaemonPermission::AutomationManage,
    DaemonPermission::HubExecute,
];

/// Returns all 10 versioned schema modules managed alongside `schema_versions` (11 modules / 28 tables total).
pub fn daemon_schema_modules() -> &'static [SchemaModule] {
    MODULES
}

static MODULES: &[SchemaModule] = &[
    SchemaModule {
        name: "timeline",
        migrations: &[
            Migration {
                up: timeline_v1,
                breaking: false,
            },
            Migration {
                up: timeline_v2,
                breaking: true,
            },
        ],
    },
    SchemaModule {
        name: "agent_message_queues",
        migrations: &[
            Migration {
                up: agent_message_queues_v1,
                breaking: false,
            },
            Migration {
                up: agent_message_queues_v2,
                breaking: false,
            },
        ],
    },
    SchemaModule {
        name: "agent_subscriptions",
        migrations: &[Migration {
            up: agent_subscriptions_v1,
            breaking: false,
        }],
    },
    SchemaModule {
        name: "mcp_server",
        migrations: &[
            Migration {
                up: mcp_server_v1,
                breaking: false,
            },
            Migration {
                up: mcp_server_v2,
                breaking: false,
            },
        ],
    },
    SchemaModule {
        name: "access",
        migrations: &[
            Migration {
                up: access_v1,
                breaking: false,
            },
            Migration {
                up: access_v2,
                breaking: true,
            },
            Migration {
                up: access_v3,
                breaking: false,
            },
        ],
    },
    SchemaModule {
        name: "workspaces",
        migrations: &[Migration {
            up: workspaces_v1,
            breaking: false,
        }],
    },
    SchemaModule {
        name: "creations",
        migrations: &[Migration {
            up: creations_v1,
            breaking: false,
        }],
    },
    SchemaModule {
        name: "message_receipts",
        migrations: &[Migration {
            up: message_receipts_v1,
            breaking: false,
        }],
    },
    SchemaModule {
        name: "agents",
        migrations: &[
            Migration {
                up: agents_v1,
                breaking: false,
            },
            Migration {
                up: agents_v2,
                breaking: false,
            },
        ],
    },
    SchemaModule {
        name: "provider_instances",
        migrations: &[Migration {
            up: provider_instances_v1,
            breaking: false,
        }],
    },
];

// ── 2. timeline (v2, breaking: true, 6 tables) ──────────────────────────────

fn timeline_v1(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE TABLE timeline_scopes (
           id INTEGER PRIMARY KEY, agent_id TEXT NOT NULL, subagent_id TEXT, epoch TEXT NOT NULL,
           next_seq INTEGER NOT NULL, min_seq INTEGER NOT NULL, active_count INTEGER NOT NULL,
           active_max_seq_end INTEGER NOT NULL, retirement_count INTEGER NOT NULL,
           rewind TEXT, descriptor TEXT, child_retired INTEGER NOT NULL DEFAULT 0,
           provider_switch TEXT, active_segment_start_seq INTEGER NOT NULL DEFAULT 0
         );
         CREATE UNIQUE INDEX timeline_scopes_root ON timeline_scopes (agent_id) WHERE subagent_id IS NULL;
         CREATE UNIQUE INDEX timeline_scopes_child ON timeline_scopes (agent_id, subagent_id) WHERE subagent_id IS NOT NULL;

         CREATE TABLE timeline_rows (
           scope_id INTEGER NOT NULL REFERENCES timeline_scopes (id) ON DELETE CASCADE,
           seq_start INTEGER NOT NULL, seq_end INTEGER NOT NULL, retired_by INTEGER,
           span_start INTEGER NOT NULL, identity TEXT, identity_live INTEGER NOT NULL,
           turn_id TEXT, turn_trigger INTEGER NOT NULL, item_type TEXT NOT NULL,
           client_message_id TEXT, row TEXT NOT NULL, PRIMARY KEY (scope_id, seq_start)
         );
         CREATE INDEX timeline_rows_active ON timeline_rows (scope_id, seq_start) WHERE retired_by IS NULL;
         CREATE INDEX timeline_rows_span ON timeline_rows (scope_id, seq_start) WHERE retired_by IS NULL AND span_start = 1;
         CREATE INDEX timeline_rows_identity ON timeline_rows (scope_id, identity) WHERE identity_live = 1;
         CREATE INDEX timeline_rows_turn ON timeline_rows (scope_id, turn_id, seq_start) WHERE retired_by IS NULL AND turn_id IS NOT NULL;
         CREATE INDEX timeline_rows_type ON timeline_rows (scope_id, item_type, seq_start) WHERE retired_by IS NULL;
         CREATE INDEX timeline_rows_client_message ON timeline_rows (scope_id, client_message_id) WHERE client_message_id IS NOT NULL;
         CREATE INDEX timeline_rows_retired ON timeline_rows (scope_id, retired_by, seq_start) WHERE retired_by IS NOT NULL;

         CREATE TABLE timeline_text (
           scope_id INTEGER NOT NULL REFERENCES timeline_scopes (id) ON DELETE CASCADE,
           seq_start INTEGER NOT NULL, seq INTEGER NOT NULL, text_json TEXT NOT NULL,
           PRIMARY KEY (scope_id, seq_start, seq)
         );
         CREATE TABLE timeline_source_ranges (
           scope_id INTEGER NOT NULL REFERENCES timeline_scopes (id) ON DELETE CASCADE,
           start_seq INTEGER NOT NULL, end_seq INTEGER NOT NULL, row_seq_start INTEGER,
           PRIMARY KEY (scope_id, start_seq)
         );
         CREATE TABLE timeline_retirements (
           scope_id INTEGER NOT NULL REFERENCES timeline_scopes (id) ON DELETE CASCADE,
           seq INTEGER NOT NULL, retire_from_seq INTEGER NOT NULL, PRIMARY KEY (scope_id, seq)
         );
         CREATE TABLE timeline_retired_keys (
           scope_id INTEGER NOT NULL REFERENCES timeline_scopes (id) ON DELETE CASCADE,
           kind TEXT NOT NULL, key TEXT NOT NULL, PRIMARY KEY (scope_id, kind, key)
         );",
    )
}

fn timeline_v2(_conn: &Connection) -> SqlResult<()> {
    // Breaking version bump matching Paseo v0.22.4 timeline v2 (tables already match v2 shape).
    Ok(())
}

// ── 3. agent_message_queues (v2, additive, 2 tables) ────────────────────────

fn agent_message_queues_v1(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE TABLE agent_message_queue_recipients (
           recipient_id TEXT PRIMARY KEY, next_seq INTEGER NOT NULL CHECK (next_seq >= 1)
         );
         CREATE TABLE agent_message_queue_items (
           recipient_id TEXT NOT NULL REFERENCES agent_message_queue_recipients (recipient_id) ON DELETE CASCADE,
           id_json TEXT NOT NULL, seq INTEGER NOT NULL CHECK (seq >= 1), enqueued_at TEXT NOT NULL,
           text_json TEXT NOT NULL, attachments_json TEXT NOT NULL, source_json TEXT,
           session_mode_json TEXT, provider_switch_json TEXT,
           unarchive INTEGER NOT NULL CHECK (unarchive IN (0, 1)),
           clear_pending_permissions INTEGER NOT NULL CHECK (clear_pending_permissions IN (0, 1)),
           urgency TEXT CHECK (urgency IS NULL OR urgency IN ('steer', 'interrupt')),
           held INTEGER NOT NULL CHECK (held IN (0, 1)),
           state TEXT NOT NULL CHECK (state IN ('queued', 'dispatching')),
           dispatch_attempted_at TEXT, fingerprint_json TEXT, author_json TEXT,
           PRIMARY KEY (recipient_id, id_json), UNIQUE (recipient_id, seq)
         );",
    )
}

fn agent_message_queues_v2(_conn: &Connection) -> SqlResult<()> {
    // Additive v2 already reflected in v1 create DDL (author_json column).
    Ok(())
}

// ── 4. agent_subscriptions (v1, 1 table) ────────────────────────────────────

fn agent_subscriptions_v1(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE TABLE agent_subscriptions (
           id TEXT PRIMARY KEY, subscriber_agent_id TEXT NOT NULL, target_agent_id TEXT NOT NULL,
           target_server_id TEXT, bound_to_parent INTEGER NOT NULL CHECK (bound_to_parent IN (0, 1)),
           last_notified_turn_id TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
         );
         CREATE UNIQUE INDEX agent_subscriptions_edge_idx ON agent_subscriptions (subscriber_agent_id, target_agent_id, COALESCE(target_server_id, ''));
         CREATE INDEX agent_subscriptions_target_idx ON agent_subscriptions (target_agent_id, COALESCE(target_server_id, ''));
         CREATE INDEX agent_subscriptions_subscriber_idx ON agent_subscriptions (subscriber_agent_id);",
    )
}

// ── 5. mcp_server (v2, additive, 2 tables) ──────────────────────────────────

fn mcp_server_v1(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE TABLE mcp_server_credentials (
           id TEXT PRIMARY KEY, label TEXT NOT NULL, secret_hash TEXT NOT NULL,
           permissions_json TEXT NOT NULL, created_at TEXT NOT NULL, last_used_at TEXT, expires_at TEXT,
           auth_kind TEXT NOT NULL DEFAULT 'token', redirect_host TEXT
         );
         CREATE TABLE mcp_server_oauth_keys (
           id INTEGER PRIMARY KEY CHECK (id = 1), signing_key TEXT NOT NULL, created_at TEXT NOT NULL
         );",
    )
}

fn mcp_server_v2(_conn: &Connection) -> SqlResult<()> {
    // Additive v2 already reflected in v1 create DDL (auth_kind / redirect_host).
    Ok(())
}

// ── 6. access (v3; v2 breaking: true; v3 additive; 4 tables + seed) ─────────

fn access_v1(conn: &Connection) -> SqlResult<()> {
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let perms_json = serde_json::to_string(&OWNER_PERMISSIONS)
        .expect("OWNER_PERMISSIONS serialization cannot fail");

    conn.execute_batch(
        "CREATE TABLE access_policy (
           id INTEGER PRIMARY KEY CHECK (id = 1), mode TEXT NOT NULL CHECK (mode IN ('open', 'protected')),
           relay_requires_auth INTEGER NOT NULL DEFAULT 0 CHECK (relay_requires_auth IN (0, 1)),
           updated_at TEXT NOT NULL
         );
         CREATE TABLE accounts (
           id TEXT PRIMARY KEY, label TEXT NOT NULL, avatar_revision TEXT, permissions_json TEXT NOT NULL,
           created_at TEXT NOT NULL, revoked_at TEXT,
           service INTEGER NOT NULL DEFAULT 0 CHECK (service IN (0, 1)),
           metadata_json TEXT NOT NULL DEFAULT '{}',
           external_provider TEXT, external_subject TEXT
         );
         CREATE TABLE device_credentials (
           id TEXT PRIMARY KEY, account_id TEXT NOT NULL REFERENCES accounts(id),
           alg TEXT NOT NULL CHECK (alg IN ('ed25519')), public_key_b64 TEXT NOT NULL UNIQUE,
           label TEXT NOT NULL, client_type TEXT NOT NULL, created_at TEXT NOT NULL,
           last_used_at TEXT NOT NULL, revoked_at TEXT
         );
         CREATE INDEX idx_device_credentials_account ON device_credentials (account_id);
         CREATE TABLE pairing_invitations (
           id TEXT PRIMARY KEY, token_hash TEXT NOT NULL UNIQUE,
           target_kind TEXT NOT NULL CHECK (target_kind IN ('existing_account', 'new_account')),
           target_account_id TEXT REFERENCES accounts(id), target_label TEXT,
           target_permissions_json TEXT, expires_at TEXT NOT NULL,
           created_by_account_id TEXT NOT NULL REFERENCES accounts(id),
           created_at TEXT NOT NULL, consumed_at TEXT
         );
         CREATE INDEX idx_pairing_invitations_expires ON pairing_invitations (expires_at);",
    )?;

    conn.execute(
        "INSERT INTO access_policy (id, mode, relay_requires_auth, updated_at) VALUES (1, 'open', 0, ?1)",
        [&now],
    )?;
    conn.execute(
        "INSERT INTO accounts (id, label, permissions_json, created_at, service, metadata_json) VALUES ('owner', 'Owner', ?1, ?2, 0, '{}')",
        [&perms_json, &now],
    )?;
    Ok(())
}

fn access_v2(_conn: &Connection) -> SqlResult<()> {
    // Breaking v2 schema shape (service + metadata_json instead of kind) already created above.
    Ok(())
}

fn access_v3(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_accounts_external_subject ON accounts (external_provider, external_subject)
           WHERE external_provider IS NOT NULL AND external_subject IS NOT NULL;",
    )
}

// ── 7. workspaces (v1, 2 tables) ────────────────────────────────────────────

fn workspaces_v1(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS workspaces (
           workspace_id TEXT PRIMARY KEY, project_id TEXT, background INTEGER NOT NULL DEFAULT 0,
           created_at TEXT NOT NULL, updated_at TEXT NOT NULL, archived_at TEXT, record_json TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS workspace_registry_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS idx_workspaces_active ON workspaces (workspace_id) WHERE archived_at IS NULL;
         CREATE INDEX IF NOT EXISTS idx_workspaces_archived_all ON workspaces (archived_at DESC, workspace_id ASC) WHERE archived_at IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_workspaces_archived_visibility ON workspaces (background, archived_at DESC, workspace_id ASC) WHERE archived_at IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_workspaces_untrusted ON workspaces (workspace_id) WHERE json_extract(record_json, '$.untrustedSource') IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_workspaces_labeled ON workspaces (workspace_id) WHERE json_extract(record_json, '$.labels') IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_workspaces_legacy_cwd_lower ON workspaces (LOWER(json_extract(record_json, '$.cwd')));
         CREATE INDEX IF NOT EXISTS idx_workspaces_legacy_worktree_root_lower ON workspaces (LOWER(json_extract(record_json, '$.worktreeRoot')));",
    )
}

// ── 8. creations (v1, 3 tables) ─────────────────────────────────────────────

fn creations_v1(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS creation_receipts (
           identity TEXT PRIMARY KEY, kind TEXT NOT NULL, fingerprint TEXT NOT NULL, in_flight TEXT,
           phase TEXT NOT NULL, snapshot_json TEXT NOT NULL,
           created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS creation_claims (
           claim_hash TEXT PRIMARY KEY, identity TEXT NOT NULL REFERENCES creation_receipts(identity) ON DELETE CASCADE
         );
         CREATE TABLE IF NOT EXISTS creation_store_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS idx_creation_receipts_prune ON creation_receipts (updated_at_ms) WHERE in_flight IS NULL AND phase IN ('completed', 'failed');
         CREATE INDEX IF NOT EXISTS idx_creation_claims_identity ON creation_claims (identity);",
    )
}

// ── 9. message_receipts (v1, 2 tables) ──────────────────────────────────────

fn message_receipts_v1(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS message_receipts (
           receipt_key TEXT PRIMARY KEY, agent_id TEXT NOT NULL, fingerprint TEXT NOT NULL,
           state TEXT NOT NULL, updated_at_ms INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS message_receipts_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS idx_message_receipts_prune ON message_receipts (updated_at_ms) WHERE state = 'completed';",
    )
}

// ── 10. agents (v2, additive, 3 tables) ─────────────────────────────────────

fn agents_v1(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agents (
           id TEXT PRIMARY KEY, provider TEXT NOT NULL, cwd TEXT NOT NULL, workspace_id TEXT,
           title TEXT, last_status TEXT NOT NULL, internal INTEGER NOT NULL DEFAULT 0,
           background INTEGER NOT NULL DEFAULT 0, owner_daemon_id TEXT, owner_execution_id TEXT,
           created_at TEXT NOT NULL, updated_at TEXT NOT NULL, last_activity_at TEXT,
           last_user_message_at TEXT, archived_at TEXT, record_json TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS agent_provider_sessions (
           agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
           provider TEXT NOT NULL, session_id TEXT NOT NULL,
           is_current INTEGER NOT NULL, is_session_id INTEGER NOT NULL,
           PRIMARY KEY (agent_id, provider, session_id, is_current)
         );
         CREATE TABLE IF NOT EXISTS agent_storage_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS idx_agents_active ON agents (id) WHERE archived_at IS NULL;
         CREATE INDEX IF NOT EXISTS idx_agents_workspace_archived ON agents (workspace_id, archived_at, id) WHERE workspace_id IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_agents_missing_workspace ON agents (id) WHERE workspace_id IS NULL;
         CREATE INDEX IF NOT EXISTS idx_agents_workspace_prompt ON agents (workspace_id, last_user_message_at DESC, id, internal, background)
           WHERE workspace_id IS NOT NULL AND internal = 0 AND background = 0 AND last_user_message_at IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_agents_daemon_execution ON agents (owner_daemon_id, owner_execution_id)
           WHERE owner_daemon_id IS NOT NULL AND owner_execution_id IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_agents_holding_sessions ON agents (id, provider, archived_at, internal, background)
           WHERE (archived_at IS NULL OR internal = 1 OR background = 1);
         CREATE INDEX IF NOT EXISTS idx_agents_title ON agents (title) WHERE title IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_agents_archived_mid_turn ON agents (id)
           WHERE archived_at IS NOT NULL AND last_status IN ('initializing', 'running');
         CREATE INDEX IF NOT EXISTS idx_agent_provider_sessions_lookup ON agent_provider_sessions (provider, session_id, is_current);
         CREATE INDEX IF NOT EXISTS idx_agents_history ON agents (
           CAST(round(ifnull(max(ifnull(unixepoch(updated_at, 'subsec'), unixepoch(last_activity_at, 'subsec')), ifnull(unixepoch(last_activity_at, 'subsec'), unixepoch(updated_at, 'subsec'))), 0) * 1000) AS INTEGER)
         ) WHERE internal = 0;",
    )
}

fn agents_v2(_conn: &Connection) -> SqlResult<()> {
    // Additive v2 columns already present in v1 create DDL.
    Ok(())
}

// ── 11. provider_instances (v1, 2 tables) ───────────────────────────────────

fn provider_instances_v1(conn: &Connection) -> SqlResult<()> {
    conn.execute_batch(
        "CREATE TABLE provider_instances (
           instance_id TEXT PRIMARY KEY, owner_provider TEXT,
           owns_directory INTEGER NOT NULL DEFAULT 0 CHECK (owns_directory IN (0, 1)),
           deletion_pending INTEGER NOT NULL DEFAULT 0 CHECK (deletion_pending IN (0, 1))
         );
         CREATE TABLE provider_instance_secrets (
           instance_id TEXT NOT NULL REFERENCES provider_instances(instance_id) ON DELETE CASCADE,
           secret_key TEXT NOT NULL, secret_value TEXT NOT NULL, PRIMARY KEY (instance_id, secret_key)
         );",
    )
}
