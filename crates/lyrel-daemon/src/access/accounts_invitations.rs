//! Access policy persistence, accounts, device credentials, **Pairing invitations**,
//! external authentication accounts, and host password updates.

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, SecondsFormat, Utc};
use lyrel_plugin_sdk::hooks::PluginHookName;
use lyrel_protocol::envelope::{DaemonPermission, WsHelloDevice};
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::atomic_fs::write_file_atomic;
use crate::authorization::ALL_DAEMON_PERMISSIONS;
use crate::database::DatabaseError;
use crate::password_limiter::hash_password_blocking;
use crate::revocation::RevocationEvent;

use super::host_keypair::{HOST_PASSWORD_FILE, PersistedPasswordFile};
use super::{
    AccessError, AccessMode, AccessPolicy, AccessPolicyInfo, AccessService, AccountEntry,
    AccountsListSnapshot, ActiveSessionRegistry, AdmissionDecision, AdmissionSessionKind,
    AppliedPolicyUpdate, CreatedInvitation, CredentialSummary, HelloRejectionSpec,
    InvitationSummary, InvitationTarget, SessionAdmission, UpsertExternalAccountInput,
    dedup_permissions, now_iso, sha256_hex,
};

impl AccessService {
    /// Reads the current `access_policy` row.
    pub fn get_policy(&self) -> Result<AccessPolicy, AccessError> {
        let row = self.database.read(|conn| {
            conn.query_row(
                "SELECT mode, relay_requires_auth FROM access_policy WHERE id = 1",
                [],
                |r| {
                    let mode: String = r.get(0)?;
                    let relay: i64 = r.get(1)?;
                    Ok(AccessPolicy {
                        mode: AccessMode::from_db(&mode),
                        relay_requires_auth: relay != 0,
                    })
                },
            )
            .map_err(DatabaseError::Sqlite)
        })?;
        Ok(row)
    }

    /// Updates `access_policy`, enforcing the one-way `relay_requires_auth` latch.
    pub fn set_policy(
        &self,
        mode: Option<AccessMode>,
        relay_requires_auth: Option<bool>,
    ) -> Result<AccessPolicy, AccessError> {
        let now = now_iso();
        let next = self.database.write(move |tx| {
            let (prev_mode, prev_relay): (String, i64) = tx.query_row(
                "SELECT mode, relay_requires_auth FROM access_policy WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let next_mode = mode.unwrap_or_else(|| AccessMode::from_db(&prev_mode));
            // One-way latch: once relay auth is required or mode becomes protected, it stays enabled.
            let next_relay = prev_relay != 0
                || next_mode == AccessMode::Protected
                || relay_requires_auth == Some(true);
            tx.execute(
                "UPDATE access_policy SET mode = ?1, relay_requires_auth = ?2, updated_at = ?3 WHERE id = 1",
                params![next_mode.as_str(), i64::from(next_relay), now],
            )?;
            Ok(AccessPolicy {
                mode: next_mode,
                relay_requires_auth: next_relay,
            })
        })?;
        if let Some(hooks) = self.plugin_hooks() {
            hooks.emit_fire_and_forget(
                PluginHookName::AccessPolicyChangeAfter,
                json!({
                    "mode": next.mode.as_str(),
                    "relayRequiresAuth": next.relay_requires_auth,
                }),
            );
        }
        Ok(next)
    }

    /// Reads the current `access_policy` row including `updatedAt`.
    pub fn get_policy_info(&self) -> Result<AccessPolicyInfo, AccessError> {
        let row = self.database.read(|conn| {
            conn.query_row(
                "SELECT mode, relay_requires_auth, updated_at FROM access_policy WHERE id = 1",
                [],
                |r| {
                    let mode: String = r.get(0)?;
                    let relay: i64 = r.get(1)?;
                    let updated_at: String = r.get(2)?;
                    let parsed_mode = AccessMode::from_db(&mode);
                    Ok(AccessPolicyInfo {
                        mode: parsed_mode,
                        relay_requires_auth: relay != 0 || parsed_mode == AccessMode::Protected,
                        updated_at,
                    })
                },
            )
            .map_err(DatabaseError::Sqlite)
        })?;
        Ok(row)
    }

    /// Updates `access_policy` (enforcing the one-way `relay_requires_auth` latch) and returns
    /// both previous and new snapshots.
    pub fn set_policy_with_info(
        &self,
        mode: Option<AccessMode>,
        relay_requires_auth: Option<bool>,
    ) -> Result<AppliedPolicyUpdate, AccessError> {
        let now = now_iso();
        let applied = self.database.write(move |tx| {
            let (prev_mode_s, prev_relay_i, prev_updated): (String, i64, String) = tx.query_row(
                "SELECT mode, relay_requires_auth, updated_at FROM access_policy WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let prev_mode = AccessMode::from_db(&prev_mode_s);
            let previous = AccessPolicyInfo {
                mode: prev_mode,
                relay_requires_auth: prev_relay_i != 0 || prev_mode == AccessMode::Protected,
                updated_at: prev_updated,
            };
            let next_mode = mode.unwrap_or(prev_mode);
            let next_relay = previous.relay_requires_auth
                || next_mode == AccessMode::Protected
                || relay_requires_auth == Some(true);
            tx.execute(
                "UPDATE access_policy SET mode = ?1, relay_requires_auth = ?2, updated_at = ?3 WHERE id = 1",
                params![next_mode.as_str(), i64::from(next_relay), now],
            )?;
            Ok(AppliedPolicyUpdate {
                previous,
                current: AccessPolicyInfo {
                    mode: next_mode,
                    relay_requires_auth: next_relay,
                    updated_at: now,
                },
            })
        })?;
        if let Some(hooks) = self.plugin_hooks() {
            hooks.emit_fire_and_forget(
                PluginHookName::AccessPolicyChangeAfter,
                json!({
                    "previousMode": applied.previous.mode.as_str(),
                    "mode": applied.current.mode.as_str(),
                    "relayRequiresAuth": applied.current.relay_requires_auth,
                }),
            );
        }
        Ok(applied)
    }

    /// Returns a full manager-visible account entry, or `None` if not found / revoked.
    pub fn get_account_entry(&self, account_id: &str) -> Result<Option<AccountEntry>, AccessError> {
        let id = account_id.to_owned();
        let entry = self.database.read(|conn| {
            let row: Option<AccountRowData> = conn
                .query_row(
                    "SELECT id, service, label, avatar_revision, permissions_json, metadata_json, created_at, revoked_at
                     FROM accounts WHERE id = ?1",
                    [&id],
                    read_account_row,
                )
                .optional()
                .map_err(DatabaseError::Sqlite)?;
            let Some(row) = row else {
                return Ok(None);
            };
            if row.revoked_at.is_some() {
                return Ok(None);
            }
            let creds = query_credentials_for_account(conn, &row.id)?;
            Ok(Some(row.into_manager_entry(creds)))
        })?;
        Ok(entry)
    }

    /// Lists active accounts and (for `access.manage` callers) active invitations.
    pub fn list_accounts(
        &self,
        caller_account_id: &str,
        can_manage: bool,
    ) -> Result<AccountsListSnapshot, AccessError> {
        let caller_id = caller_account_id.to_owned();
        let now_dt = Utc::now();
        let snapshot = self.database.read(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, service, label, avatar_revision, permissions_json, metadata_json, created_at, revoked_at
                     FROM accounts WHERE revoked_at IS NULL ORDER BY created_at ASC, id ASC",
                )
                .map_err(DatabaseError::Sqlite)?;
            let rows = stmt
                .query_map([], read_account_row)
                .map_err(DatabaseError::Sqlite)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(DatabaseError::Sqlite)?;

            let mut accounts = Vec::with_capacity(rows.len());
            for row in rows {
                if can_manage {
                    let creds = query_credentials_for_account(conn, &row.id)?;
                    accounts.push(row.into_manager_entry(creds));
                } else {
                    let creds = if row.id == caller_id {
                        Some(query_credentials_for_account(conn, &row.id)?)
                    } else {
                        None
                    };
                    accounts.push(row.into_public_entry(creds));
                }
            }

            let invitations = if can_manage {
                Some(query_active_invitations(conn, now_dt)?)
            } else {
                None
            };

            Ok(AccountsListSnapshot {
                accounts,
                invitations,
            })
        })?;
        Ok(snapshot)
    }

    /// Lists all active (unconsumed, non-expired) pairing invitations without secret tokens.
    pub fn list_invitations(&self) -> Result<Vec<InvitationSummary>, AccessError> {
        let now_dt = Utc::now();
        let list = self
            .database
            .read(|conn| query_active_invitations(conn, now_dt))?;
        Ok(list)
    }

    /// Updates an active account's display label, explicit additive permissions, and/or metadata patch.
    pub fn update_account(
        &self,
        account_id: &str,
        label: Option<&str>,
        permissions: Option<&[DaemonPermission]>,
        metadata_patch: Option<&Map<String, Value>>,
    ) -> Result<AccountEntry, AccessError> {
        let id = account_id.to_owned();
        let label_owned = match label {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.len() > 128 {
                    return Err(AccessError::coded(
                        "invalid_account",
                        "Account label must be between 1 and 128 characters",
                    ));
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        let perms_owned = match permissions {
            Some(list) => {
                if list.is_empty() {
                    return Err(AccessError::coded(
                        "invalid_permissions",
                        "Permissions list must not be empty",
                    ));
                }
                let dedup = dedup_permissions(list);
                if id == "owner" && dedup.len() < ALL_DAEMON_PERMISSIONS.len() {
                    return Err(AccessError::coded(
                        "permission_denied",
                        "Built-in owner account permissions cannot be reduced",
                    ));
                }
                Some(dedup)
            }
            None => None,
        };
        let patch_owned = metadata_patch.cloned();

        let updated = self.database.write(move |tx| {
            let row: Option<AccountRowData> = tx
                .query_row(
                    "SELECT id, service, label, avatar_revision, permissions_json, metadata_json, created_at, revoked_at
                     FROM accounts WHERE id = ?1",
                    [&id],
                    read_account_row,
                )
                .optional()?;
            let Some(row) = row else {
                return Err(DatabaseError::Open(format!("NOT_FOUND:account {id}")));
            };
            if row.revoked_at.is_some() {
                return Err(DatabaseError::Open("REVOKED:Account is revoked".to_owned()));
            }
            let next_label = label_owned.unwrap_or(row.label);
            let next_perms_json = match perms_owned {
                Some(ref perms) => {
                    serde_json::to_string(perms).map_err(|e| DatabaseError::Open(e.to_string()))?
                }
                None => row.permissions_json,
            };
            let mut metadata: Map<String, Value> =
                serde_json::from_str(&row.metadata_json).unwrap_or_default();
            if let Some(patch) = patch_owned {
                for (k, v) in patch {
                    if v.is_null() {
                        metadata.remove(&k);
                    } else {
                        metadata.insert(k, v);
                    }
                }
            }
            let next_meta_json =
                serde_json::to_string(&metadata).map_err(|e| DatabaseError::Open(e.to_string()))?;
            tx.execute(
                "UPDATE accounts SET label = ?1, permissions_json = ?2, metadata_json = ?3 WHERE id = ?4",
                params![next_label, next_perms_json, next_meta_json, id],
            )?;
            let updated_row = AccountRowData {
                label: next_label,
                permissions_json: next_perms_json,
                metadata_json: next_meta_json,
                ..row
            };
            let creds = query_credentials_for_account(tx, &id)?;
            Ok(updated_row.into_manager_entry(creds))
        });

        match updated {
            Ok(entry) => {
                self.emit_accounts_changed();
                if let Some(hooks) = self.plugin_hooks() {
                    hooks.emit_fire_and_forget(
                        PluginHookName::AccessAccountChangeAfter,
                        json!({
                            "action": "updated",
                            "accountId": entry.id,
                            "label": entry.label,
                        }),
                    );
                }
                Ok(entry)
            }
            Err(DatabaseError::Open(msg)) if msg.starts_with("NOT_FOUND:") => {
                Err(AccessError::NotFound(msg["NOT_FOUND:".len()..].to_owned()))
            }
            Err(DatabaseError::Open(msg)) if msg.starts_with("REVOKED:") => Err(
                AccessError::coded("account_revoked", msg["REVOKED:".len()..].to_owned()),
            ),
            Err(e) => Err(AccessError::Database(e)),
        }
    }

    /// Creates or updates an external identity-backed account.
    pub fn upsert_external_account(
        &self,
        input: UpsertExternalAccountInput,
    ) -> Result<AccountEntry, AccessError> {
        let provider = input.provider.trim();
        let subject = input.subject.trim();
        let label = input.label.trim();
        if provider.is_empty() || provider.len() > 128 {
            return Err(AccessError::coded(
                "invalid_account",
                "provider must be between 1 and 128 characters",
            ));
        }
        if subject.is_empty() || subject.len() > 256 {
            return Err(AccessError::coded(
                "invalid_account",
                "subject must be between 1 and 256 characters",
            ));
        }
        if label.is_empty() || label.len() > 128 {
            return Err(AccessError::coded(
                "invalid_account",
                "label must be between 1 and 128 characters",
            ));
        }
        if input.permissions.is_empty() {
            return Err(AccessError::coded(
                "invalid_permissions",
                "permissions must not be empty",
            ));
        }
        let perms = dedup_permissions(&input.permissions);
        let perms_json = serde_json::to_string(&perms)?;
        let provider_owned = provider.to_owned();
        let subject_owned = subject.to_owned();
        let label_owned = label.to_owned();
        let service_flag = i64::from(input.service);
        let metadata_patch = input.metadata;
        let allow_reactivate = input.allow_reactivate;
        let now = now_iso();

        let result = self.database.write(move |tx| {
            let existing: Option<AccountRowData> = tx
                .query_row(
                    "SELECT id, service, label, avatar_revision, permissions_json, metadata_json, created_at, revoked_at
                     FROM accounts WHERE external_provider = ?1 AND external_subject = ?2",
                    params![provider_owned, subject_owned],
                    read_account_row,
                )
                .optional()?;

            if let Some(row) = existing {
                if row.revoked_at.is_some() && !allow_reactivate {
                    return Err(DatabaseError::Open(
                        "REVOKED:External account is revoked".to_owned(),
                    ));
                }
                let mut metadata: Map<String, Value> =
                    serde_json::from_str(&row.metadata_json).unwrap_or_default();
                if let Some(patch) = metadata_patch {
                    for (k, v) in patch {
                        if v.is_null() {
                            metadata.remove(&k);
                        } else {
                            metadata.insert(k, v);
                        }
                    }
                }
                let meta_json = serde_json::to_string(&metadata)
                    .map_err(|e| DatabaseError::Open(e.to_string()))?;
                tx.execute(
                    "UPDATE accounts
                     SET label = ?1, service = ?2, permissions_json = ?3, metadata_json = ?4, revoked_at = NULL
                     WHERE id = ?5",
                    params![label_owned, service_flag, perms_json, meta_json, row.id],
                )?;
                let creds = query_credentials_for_account(tx, &row.id)?;
                let updated = AccountRowData {
                    service: input.service,
                    label: label_owned,
                    permissions_json: perms_json,
                    metadata_json: meta_json,
                    revoked_at: None,
                    ..row
                };
                return Ok(updated.into_manager_entry(creds));
            }

            let acc_id = format!("acc_{}", Uuid::new_v4().simple());
            let mut metadata: Map<String, Value> = Map::new();
            if let Some(patch) = metadata_patch {
                for (k, v) in patch {
                    if !v.is_null() {
                        metadata.insert(k, v);
                    }
                }
            }
            let meta_json = serde_json::to_string(&metadata)
                .map_err(|e| DatabaseError::Open(e.to_string()))?;
            tx.execute(
                "INSERT INTO accounts (id, label, avatar_revision, permissions_json, created_at, revoked_at, service, metadata_json, external_provider, external_subject)
                 VALUES (?1, ?2, NULL, ?3, ?4, NULL, ?5, ?6, ?7, ?8)",
                params![
                    acc_id,
                    label_owned,
                    perms_json,
                    now,
                    service_flag,
                    meta_json,
                    provider_owned,
                    subject_owned
                ],
            )?;
            let created = AccountRowData {
                id: acc_id,
                service: input.service,
                label: label_owned,
                avatar_revision: None,
                permissions_json: perms_json,
                metadata_json: meta_json,
                created_at: now,
                revoked_at: None,
            };
            Ok(created.into_manager_entry(Vec::new()))
        });

        match result {
            Ok(entry) => {
                self.emit_accounts_changed();
                if let Some(hooks) = self.plugin_hooks() {
                    hooks.emit_fire_and_forget(
                        PluginHookName::AccessAccountChangeAfter,
                        json!({
                            "action": "updated",
                            "accountId": entry.id,
                            "label": entry.label,
                        }),
                    );
                }
                Ok(entry)
            }
            Err(DatabaseError::Open(msg)) if msg.starts_with("REVOKED:") => Err(
                AccessError::coded("account_revoked", msg["REVOKED:".len()..].to_owned()),
            ),
            Err(e) => Err(AccessError::Database(e)),
        }
    }

    /// Looks up the owning account ID of a device credential (if it exists).
    pub fn credential_owner_account(
        &self,
        credential_id: &str,
    ) -> Result<Option<String>, AccessError> {
        let id = credential_id.to_owned();
        let owner = self.database.read(|conn| {
            conn.query_row(
                "SELECT account_id FROM device_credentials WHERE id = ?1",
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(DatabaseError::Sqlite)
        })?;
        Ok(owner)
    }

    /// Checks whether a principal holds every permission in `requested` (used on invite creation).
    pub fn caller_can_grant_permissions(
        &self,
        caller_perms: &[DaemonPermission],
        requested: &[DaemonPermission],
    ) -> bool {
        caller_perms.contains(&DaemonPermission::AccessManage)
            && requested.iter().all(|p| caller_perms.contains(p))
    }

    /// Creates a persisted pairing invitation (stores only the SHA-256 token hash).
    pub fn create_invitation(
        &self,
        target: InvitationTarget,
        expires_at: DateTime<Utc>,
        created_by_account_id: &str,
    ) -> Result<CreatedInvitation, AccessError> {
        let id = format!("inv_{}", Uuid::new_v4().simple());
        let mut raw_token = [0u8; 24];
        getrandom::fill(&mut raw_token).map_err(|e| AccessError::Entropy(e.to_string()))?;
        let token = STANDARD.encode(raw_token);
        let token_hash = sha256_hex(&token);
        let expires_str = expires_at.to_rfc3339_opts(SecondsFormat::Millis, true);
        let now = now_iso();
        let created_by = created_by_account_id.to_owned();
        let id_db = id.clone();

        self.database.write(move |tx| {
            match target {
                InvitationTarget::ExistingAccount { account_id } => {
                    tx.execute(
                        "INSERT INTO pairing_invitations (id, token_hash, target_kind, target_account_id, target_label, target_permissions_json, expires_at, created_by_account_id, created_at, consumed_at)
                         VALUES (?1, ?2, 'existing_account', ?3, NULL, NULL, ?4, ?5, ?6, NULL)",
                        params![id_db, token_hash, account_id, expires_str, created_by, now],
                    )?;
                }
                InvitationTarget::NewAccount { label, permissions } => {
                    let perms_json = serde_json::to_string(&permissions)
                        .map_err(|e| DatabaseError::Open(e.to_string()))?;
                    tx.execute(
                        "INSERT INTO pairing_invitations (id, token_hash, target_kind, target_account_id, target_label, target_permissions_json, expires_at, created_by_account_id, created_at, consumed_at)
                         VALUES (?1, ?2, 'new_account', NULL, ?3, ?4, ?5, ?6, ?7, NULL)",
                        params![id_db, token_hash, label, perms_json, expires_str, created_by, now],
                    )?;
                }
            }
            Ok(())
        })?;

        self.emit_accounts_changed();
        if let Some(hooks) = self.plugin_hooks() {
            hooks.emit_fire_and_forget(
                PluginHookName::AccessInvitationChangeAfter,
                json!({
                    "action": "created",
                    "invitationId": id,
                }),
            );
        }
        Ok(CreatedInvitation {
            id,
            token,
            expires_at,
        })
    }

    /// Cancels an invitation by setting `consumed_at` (shared with redemption -> reports `invite_used`).
    pub fn revoke_invitation(&self, invitation_id: &str) -> Result<(), AccessError> {
        let _ = self.revoke_invitation_checked(invitation_id)?;
        Ok(())
    }

    /// Cancels an invitation and returns `true` if it was newly consumed, `false` if already consumed.
    pub fn revoke_invitation_checked(&self, invitation_id: &str) -> Result<bool, AccessError> {
        let now = now_iso();
        let id = invitation_id.to_owned();
        let state = self.database.write(move |tx| {
            let existing: Option<Option<String>> = tx
                .query_row(
                    "SELECT consumed_at FROM pairing_invitations WHERE id = ?1",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(consumed_at) = existing else {
                return Ok(None);
            };
            if consumed_at.is_some() {
                return Ok(Some(false));
            }
            tx.execute(
                "UPDATE pairing_invitations SET consumed_at = ?1 WHERE id = ?2",
                params![now, id],
            )?;
            Ok(Some(true))
        })?;
        match state {
            None => Err(AccessError::NotFound(format!("invitation {invitation_id}"))),
            Some(newly_revoked) => {
                if newly_revoked {
                    self.emit_accounts_changed();
                    if let Some(hooks) = self.plugin_hooks() {
                        hooks.emit_fire_and_forget(
                            PluginHookName::AccessInvitationChangeAfter,
                            json!({
                                "action": "revoked",
                                "invitationId": invitation_id,
                            }),
                        );
                    }
                }
                Ok(newly_revoked)
            }
        }
    }

    /// Revokes an enrolled device credential.
    pub fn revoke_credential(&self, credential_id: &str) -> Result<(), AccessError> {
        let _ = self.revoke_credential_checked(credential_id)?;
        Ok(())
    }

    /// Revokes a device credential and returns `(newly_revoked, owning_account_id)`.
    pub fn revoke_credential_checked(
        &self,
        credential_id: &str,
    ) -> Result<(bool, String), AccessError> {
        let now = now_iso();
        let id = credential_id.to_owned();
        let res = self.database.write(move |tx| {
            let existing: Option<(String, Option<String>)> = tx
                .query_row(
                    "SELECT account_id, revoked_at FROM device_credentials WHERE id = ?1",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((account_id, revoked_at)) = existing else {
                return Ok(None);
            };
            if revoked_at.is_some() {
                return Ok(Some((false, account_id)));
            }
            tx.execute(
                "UPDATE device_credentials SET revoked_at = ?1 WHERE id = ?2",
                params![now, id],
            )?;
            Ok(Some((true, account_id)))
        })?;
        match res {
            None => Err(AccessError::NotFound(format!("credential {credential_id}"))),
            Some((newly_revoked, account_id)) => {
                if newly_revoked {
                    self.emit_accounts_changed();
                }
                Ok((newly_revoked, account_id))
            }
        }
    }

    /// Revokes an account.
    pub fn revoke_account(&self, account_id: &str) -> Result<(), AccessError> {
        let _ = self.revoke_account_checked(account_id)?;
        Ok(())
    }

    /// Revokes an account and returns `true` if newly revoked, `false` if already revoked.
    pub fn revoke_account_checked(&self, account_id: &str) -> Result<bool, AccessError> {
        if account_id == "owner" {
            return Err(AccessError::coded(
                "permission_denied",
                "Built-in owner account cannot be revoked",
            ));
        }
        let now = now_iso();
        let id = account_id.to_owned();
        let res = self.database.write(move |tx| {
            let existing: Option<Option<String>> = tx
                .query_row(
                    "SELECT revoked_at FROM accounts WHERE id = ?1",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(revoked_at) = existing else {
                return Ok(None);
            };
            if revoked_at.is_some() {
                return Ok(Some(false));
            }
            tx.execute(
                "UPDATE accounts SET revoked_at = ?1 WHERE id = ?2",
                params![now, id],
            )?;
            Ok(Some(true))
        })?;
        match res {
            None => Err(AccessError::NotFound(format!("account {account_id}"))),
            Some(newly_revoked) => {
                if newly_revoked {
                    self.emit_accounts_changed();
                    if let Some(hooks) = self.plugin_hooks() {
                        hooks.emit_fire_and_forget(
                            PluginHookName::AccessAccountChangeAfter,
                            json!({
                                "action": "revoked",
                                "accountId": account_id,
                            }),
                        );
                    }
                }
                Ok(newly_revoked)
            }
        }
    }

    /// Sets, changes, or removes the host password, validating `enrolledCredentialId` for remote
    /// callers to prevent self-lockout and immediately evicting all `PasswordOnly` active sessions.
    pub async fn set_host_password(
        &self,
        caller_is_local_owner: bool,
        enrolled_credential_id: Option<&str>,
        new_password: Option<&str>,
        active_sessions: &ActiveSessionRegistry,
    ) -> Result<usize, AccessError> {
        if !caller_is_local_owner {
            let cred_id = enrolled_credential_id
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(cred_id) = cred_id else {
                return Err(AccessError::SelfLockoutPrevented(
                    "enrolledCredentialId is required when changing or removing the host password remotely".to_owned(),
                ));
            };
            self.validate_admin_credential(cred_id)?;
        }

        let new_hash = match new_password {
            Some(plain) => Some(Arc::<str>::from(
                hash_password_blocking(plain.to_owned()).await?,
            )),
            None => None,
        };

        let persisted = {
            let mut guard = self
                .password_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.version += 1;
            guard.hash = new_hash.clone();
            PersistedPasswordFile {
                hash: new_hash.map(|s| s.to_string()),
                version: guard.version,
            }
        };
        let encoded = serde_json::to_vec(&persisted)?;
        write_file_atomic(&self.home.join(HOST_PASSWORD_FILE), &encoded)?;

        let evicted = active_sessions.evict_password_only();
        if let Some(bus) = self
            .revocation_bus
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            bus.publish(RevocationEvent::PasswordChanged {
                removed: new_password.is_none(),
                reason: if new_password.is_none() {
                    "Host password removed".to_owned()
                } else {
                    "Host password changed".to_owned()
                },
            });
        }
        Ok(evicted)
    }

    fn validate_admin_credential(&self, credential_id: &str) -> Result<(), AccessError> {
        let cred_id = credential_id.to_owned();
        let row: Option<(Option<String>, Option<String>, String)> = self.database.read(|conn| {
            conn.query_row(
                "SELECT d.revoked_at, a.revoked_at, a.permissions_json
                 FROM device_credentials d
                 JOIN accounts a ON a.id = d.account_id
                 WHERE d.id = ?1",
                [&cred_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(DatabaseError::Sqlite)
        })?;
        let Some((dev_revoked, acc_revoked, perms_json)) = row else {
            return Err(AccessError::SelfLockoutPrevented(format!(
                "enrolledCredentialId '{credential_id}' does not exist"
            )));
        };
        if dev_revoked.is_some() {
            return Err(AccessError::SelfLockoutPrevented(format!(
                "enrolledCredentialId '{credential_id}' is revoked"
            )));
        }
        if acc_revoked.is_some() {
            return Err(AccessError::SelfLockoutPrevented(format!(
                "account for enrolledCredentialId '{credential_id}' is revoked"
            )));
        }
        let perms: Vec<DaemonPermission> = serde_json::from_str(&perms_json).unwrap_or_default();
        if !perms.contains(&DaemonPermission::DaemonManage)
            || !perms.contains(&DaemonPermission::AccessManage)
        {
            return Err(AccessError::SelfLockoutPrevented(
                "enrolledCredentialId account lacks daemon.manage and access.manage".to_owned(),
            ));
        }
        Ok(())
    }

    pub(super) fn lookup_device_credential(
        &self,
        public_key_b64: &str,
    ) -> Result<DeviceLookup, AccessError> {
        struct DeviceRow {
            cred_id: String,
            account_id: String,
            label: String,
            perms_json: String,
            dev_revoked: Option<String>,
            acc_revoked: Option<String>,
        }

        let key = public_key_b64.to_owned();
        let now = now_iso();
        let row: Option<DeviceRow> = self.database.read(|conn| {
            conn.query_row(
                "SELECT d.id, a.id, a.label, a.permissions_json, d.revoked_at, a.revoked_at
                     FROM device_credentials d
                     JOIN accounts a ON a.id = d.account_id
                     WHERE d.public_key_b64 = ?1",
                [&key],
                |r| {
                    Ok(DeviceRow {
                        cred_id: r.get(0)?,
                        account_id: r.get(1)?,
                        label: r.get(2)?,
                        perms_json: r.get(3)?,
                        dev_revoked: r.get(4)?,
                        acc_revoked: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(DatabaseError::Sqlite)
        })?;

        let Some(DeviceRow {
            cred_id,
            account_id,
            label,
            perms_json,
            dev_revoked,
            acc_revoked,
        }) = row
        else {
            return Ok(DeviceLookup::NotFound);
        };
        if dev_revoked.is_some() {
            return Ok(DeviceLookup::RevokedCredential);
        }
        if acc_revoked.is_some() {
            return Ok(DeviceLookup::RevokedAccount);
        }
        let cred_id_touch = cred_id.clone();
        let _ = self.database.write(move |tx| {
            tx.execute(
                "UPDATE device_credentials SET last_used_at = ?1 WHERE id = ?2",
                params![now, cred_id_touch],
            )?;
            Ok(())
        });
        let permissions: Vec<DaemonPermission> =
            serde_json::from_str(&perms_json).unwrap_or_default();
        Ok(DeviceLookup::FoundActive(SessionAdmission {
            account_id,
            account_label: label,
            permissions,
            kind: AdmissionSessionKind::DeviceCredential {
                credential_id: cred_id,
            },
        }))
    }

    pub(super) fn redeem_invitation(
        &self,
        token: &str,
        proven_device: Option<&WsHelloDevice>,
        client_type: &lyrel_protocol::envelope::WsClientType,
    ) -> AdmissionDecision {
        let token_hash = sha256_hex(token);
        let now_dt = Utc::now();
        let now_str = now_dt.to_rfc3339_opts(SecondsFormat::Millis, true);
        let client_type_str = serde_json::to_value(client_type)
            .ok()
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| "browser".to_owned());
        let device_owned = proven_device.cloned();
        let accepts = self.accepted_methods();

        let tx_res: Result<AdmissionDecision, DatabaseError> = self.database.write(move |tx| {
            struct InviteRow {
                inv_id: String,
                target_kind: String,
                target_account_id: Option<String>,
                target_label: Option<String>,
                target_perms_json: Option<String>,
                expires_at_str: String,
                consumed_at: Option<String>,
            }

            let row: Option<InviteRow> = tx
                .query_row(
                    "SELECT id, target_kind, target_account_id, target_label, target_permissions_json, expires_at, consumed_at
                     FROM pairing_invitations
                     WHERE token_hash = ?1",
                    [&token_hash],
                    |r| {
                        Ok(InviteRow {
                            inv_id: r.get(0)?,
                            target_kind: r.get(1)?,
                            target_account_id: r.get(2)?,
                            target_label: r.get(3)?,
                            target_perms_json: r.get(4)?,
                            expires_at_str: r.get(5)?,
                            consumed_at: r.get(6)?,
                        })
                    },
                )
                .optional()?;

            let Some(InviteRow {
                inv_id,
                target_kind,
                target_account_id,
                target_label,
                target_perms_json,
                expires_at_str,
                consumed_at,
            }) = row
            else {
                return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                    reason: "invalid_invite".to_owned(),
                    accepts,
                    message: Some("Invitation is invalid".to_owned()),
                    action: None,
                }));
            };

            // Redeeming and cancelling both populate `consumed_at` and report `invite_used`.
            if consumed_at.is_some() {
                return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                    reason: "invite_used".to_owned(),
                    accepts,
                    message: Some("Invitation was already used or cancelled".to_owned()),
                    action: None,
                }));
            }

            let expired = DateTime::parse_from_rfc3339(&expires_at_str)
                .map(|dt| dt.with_timezone(&Utc) <= now_dt)
                .unwrap_or(true);
            if expired {
                return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                    reason: "invite_expired".to_owned(),
                    accepts,
                    message: Some("Invitation has expired".to_owned()),
                    action: None,
                }));
            }

            let (account_id, account_label, permissions) = if target_kind == "new_account" {
                let acc_id = format!("acc_{}", Uuid::new_v4().simple());
                let label = target_label.unwrap_or_else(|| "Paired Device".to_owned());
                let perms_json = target_perms_json.unwrap_or_else(|| "[]".to_owned());
                let perms: Vec<DaemonPermission> =
                    serde_json::from_str(&perms_json).unwrap_or_default();
                tx.execute(
                    "INSERT INTO accounts (id, label, permissions_json, created_at, service, metadata_json)
                     VALUES (?1, ?2, ?3, ?4, 0, '{}')",
                    params![acc_id, label, perms_json, now_str],
                )?;
                (acc_id, label, perms)
            } else {
                let Some(acc_id) = target_account_id else {
                    return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "invalid_invite".to_owned(),
                        accepts,
                        message: Some("Invitation target account missing".to_owned()),
                        action: None,
                    }));
                };
                let acc_row: Option<(String, String, Option<String>)> = tx
                    .query_row(
                        "SELECT label, permissions_json, revoked_at FROM accounts WHERE id = ?1",
                        [&acc_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?;
                let Some((label, perms_json, revoked_at)) = acc_row else {
                    return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "invalid_invite".to_owned(),
                        accepts,
                        message: Some("Invitation target account not found".to_owned()),
                        action: None,
                    }));
                };
                if revoked_at.is_some() {
                    return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "account_revoked".to_owned(),
                        accepts,
                        message: Some("Account revoked".to_owned()),
                        action: None,
                    }));
                }
                let perms: Vec<DaemonPermission> =
                    serde_json::from_str(&perms_json).unwrap_or_default();
                (acc_id, label, perms)
            };

            tx.execute(
                "UPDATE pairing_invitations SET consumed_at = ?1 WHERE id = ?2",
                params![now_str, inv_id],
            )?;

            let kind = if let Some(dev) = device_owned {
                let cred_id = format!("cred_{}", Uuid::new_v4().simple());
                let label = dev.label.unwrap_or_else(|| "Paired device".to_owned());
                tx.execute(
                    "INSERT INTO device_credentials (id, account_id, alg, public_key_b64, label, client_type, created_at, last_used_at, revoked_at)
                     VALUES (?1, ?2, 'ed25519', ?3, ?4, ?5, ?6, ?6, NULL)
                     ON CONFLICT(public_key_b64) DO UPDATE SET
                       account_id = excluded.account_id,
                       label = excluded.label,
                       client_type = excluded.client_type,
                       last_used_at = excluded.last_used_at,
                       revoked_at = NULL",
                    params![cred_id, account_id, dev.public_key_b64, label, client_type_str, now_str],
                )?;
                let resolved_cred_id: String = tx.query_row(
                    "SELECT id FROM device_credentials WHERE public_key_b64 = ?1",
                    [&dev.public_key_b64],
                    |r| r.get(0),
                )?;
                AdmissionSessionKind::DeviceCredential {
                    credential_id: resolved_cred_id,
                }
            } else {
                AdmissionSessionKind::OpenMode
            };

            Ok(AdmissionDecision::Admitted(SessionAdmission {
                account_id,
                account_label,
                permissions,
                kind,
            }))
        });

        match tx_res {
            Ok(decision) => {
                if matches!(decision, AdmissionDecision::Admitted(_)) {
                    self.emit_accounts_changed();
                }
                decision
            }
            Err(err) => AdmissionDecision::Rejected(HelloRejectionSpec {
                reason: "invalid_invite".to_owned(),
                accepts: self.accepted_methods(),
                message: Some(err.to_string()),
                action: None,
            }),
        }
    }
}

pub(super) enum DeviceLookup {
    NotFound,
    RevokedCredential,
    RevokedAccount,
    FoundActive(SessionAdmission),
}

struct AccountRowData {
    id: String,
    service: bool,
    label: String,
    avatar_revision: Option<String>,
    permissions_json: String,
    metadata_json: String,
    created_at: String,
    revoked_at: Option<String>,
}

impl AccountRowData {
    fn resolved_permissions(&self) -> Vec<DaemonPermission> {
        if self.id == "owner" {
            return ALL_DAEMON_PERMISSIONS.to_vec();
        }
        serde_json::from_str(&self.permissions_json).unwrap_or_default()
    }

    fn into_manager_entry(self, credentials: Vec<CredentialSummary>) -> AccountEntry {
        let permissions = self.resolved_permissions();
        let metadata: Map<String, Value> =
            serde_json::from_str(&self.metadata_json).unwrap_or_default();
        AccountEntry {
            id: self.id,
            service: self.service,
            label: self.label,
            avatar_revision: self.avatar_revision,
            permissions: Some(permissions),
            metadata: Some(metadata),
            created_at: Some(self.created_at),
            credentials: Some(credentials),
        }
    }

    fn into_public_entry(self, credentials: Option<Vec<CredentialSummary>>) -> AccountEntry {
        AccountEntry {
            id: self.id,
            service: self.service,
            label: self.label,
            avatar_revision: self.avatar_revision,
            permissions: None,
            metadata: None,
            created_at: None,
            credentials,
        }
    }
}

fn read_account_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AccountRowData> {
    let service_int: i64 = r.get(1)?;
    Ok(AccountRowData {
        id: r.get(0)?,
        service: service_int != 0,
        label: r.get(2)?,
        avatar_revision: r.get(3)?,
        permissions_json: r.get(4)?,
        metadata_json: r.get(5)?,
        created_at: r.get(6)?,
        revoked_at: r.get(7)?,
    })
}

fn query_credentials_for_account(
    conn: &rusqlite::Connection,
    account_id: &str,
) -> Result<Vec<CredentialSummary>, DatabaseError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, account_id, alg, public_key_b64, label, client_type, created_at, last_used_at, revoked_at
             FROM device_credentials WHERE account_id = ?1 ORDER BY created_at ASC, id ASC",
        )
        .map_err(DatabaseError::Sqlite)?;
    let rows = stmt
        .query_map([account_id], |r| {
            Ok(CredentialSummary {
                id: r.get(0)?,
                account_id: r.get(1)?,
                alg: r.get(2)?,
                public_key_b64: r.get(3)?,
                label: r.get(4)?,
                client_type: r.get(5)?,
                created_at: r.get(6)?,
                last_used_at: r.get(7)?,
                revoked_at: r.get(8)?,
            })
        })
        .map_err(DatabaseError::Sqlite)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(DatabaseError::Sqlite)?;
    Ok(rows)
}

fn query_active_invitations(
    conn: &rusqlite::Connection,
    now_dt: DateTime<Utc>,
) -> Result<Vec<InvitationSummary>, DatabaseError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, target_kind, target_account_id, target_label, target_permissions_json, expires_at, created_by_account_id, created_at
             FROM pairing_invitations WHERE consumed_at IS NULL ORDER BY created_at DESC, id ASC",
        )
        .map_err(DatabaseError::Sqlite)?;
    let rows = stmt
        .query_map([], |r| {
            let perms_json: Option<String> = r.get(4)?;
            let target_permissions =
                perms_json.and_then(|s| serde_json::from_str::<Vec<DaemonPermission>>(&s).ok());
            Ok(InvitationSummary {
                id: r.get(0)?,
                target_kind: r.get(1)?,
                target_account_id: r.get(2)?,
                target_label: r.get(3)?,
                target_permissions,
                expires_at: r.get(5)?,
                created_by_account_id: r.get(6)?,
                created_at: r.get(7)?,
            })
        })
        .map_err(DatabaseError::Sqlite)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(DatabaseError::Sqlite)?;
    Ok(rows
        .into_iter()
        .filter(|inv| {
            DateTime::parse_from_rfc3339(&inv.expires_at)
                .map(|dt| dt.with_timezone(&Utc) > now_dt)
                .unwrap_or(false)
        })
        .collect())
}
