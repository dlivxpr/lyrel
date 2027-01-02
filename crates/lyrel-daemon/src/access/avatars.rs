//! Magic-byte-sniffed account avatar storage outside SQLite.

use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use crate::atomic_fs::{read_file_with_retry, write_file_atomic};
use crate::database::DatabaseError;

use super::{AccessError, AccessService, AvatarPayload, AvatarSnapshot, sha256_hex};

const AVATARS_DIR: &str = "accounts/avatars";
const MAX_AVATAR_BYTES: usize = 512 * 1024;
const MAX_AVATAR_BASE64_LEN: usize = 720_000;
const MAX_AVATAR_DIMENSION: u32 = 1024;

impl AccessService {
    /// Validates and persists (or clears) an account's avatar outside SQLite.
    ///
    /// Supports `{ "type": "default" }` or `{ "type": "upload", "data": "<canonical base64>" }`.
    /// Enforces <= 512 KiB, square dimensions <= 1024×1024, and magic-byte PNG/JPEG/GIF/WebP (no SVG).
    pub fn set_account_avatar(
        &self,
        account_id: &str,
        source: &Value,
    ) -> Result<Option<String>, AccessError> {
        let id = account_id.to_owned();
        let exists = self.database.read(|conn| {
            let row: Option<Option<String>> = conn
                .query_row(
                    "SELECT revoked_at FROM accounts WHERE id = ?1",
                    [&id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(DatabaseError::Sqlite)?;
            Ok(row)
        })?;
        match exists {
            None => return Err(AccessError::NotFound(format!("account {account_id}"))),
            Some(Some(_)) => {
                return Err(AccessError::coded("account_revoked", "Account is revoked"));
            }
            Some(None) => {}
        }

        let source_type = source.get("type").and_then(Value::as_str).unwrap_or("");
        let avatar_path = self.avatar_file_path(account_id);
        let new_revision = match source_type {
            "default" => {
                let _ = std::fs::remove_file(&avatar_path);
                None
            }
            "upload" => {
                let data = source.get("data").and_then(Value::as_str).ok_or_else(|| {
                    AccessError::coded("invalid_avatar", "Avatar data is required")
                })?;
                let validated = validate_avatar_upload(data)?;
                write_file_atomic(&avatar_path, &validated.bytes)?;
                Some(compute_avatar_revision(
                    &validated.mime_type,
                    &validated.b64,
                ))
            }
            _ => {
                return Err(AccessError::coded(
                    "invalid_avatar",
                    "Avatar source type must be 'default' or 'upload'",
                ));
            }
        };

        let rev_db = new_revision.clone();
        let id_db = account_id.to_owned();
        self.database.write(move |tx| {
            tx.execute(
                "UPDATE accounts SET avatar_revision = ?1 WHERE id = ?2",
                params![rev_db, id_db],
            )?;
            Ok(())
        })?;
        self.emit_accounts_changed();
        Ok(new_revision)
    }

    /// Reads an account's stored avatar revision and image payload (if any).
    pub fn get_account_avatar(&self, account_id: &str) -> Result<AvatarSnapshot, AccessError> {
        let id = account_id.to_owned();
        let rev: Option<Option<String>> = self.database.read(|conn| {
            conn.query_row(
                "SELECT avatar_revision FROM accounts WHERE id = ?1",
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(DatabaseError::Sqlite)
        })?;
        let Some(avatar_revision) = rev else {
            return Err(AccessError::NotFound(format!("account {account_id}")));
        };
        let avatar_path = self.avatar_file_path(account_id);
        let avatar = if avatar_path.exists() {
            match read_file_with_retry(&avatar_path) {
                Ok(bytes) => validate_avatar_bytes(&bytes).ok().map(|v| AvatarPayload {
                    data: v.b64,
                    mime_type: v.mime_type,
                }),
                Err(_) => None,
            }
        } else {
            None
        };
        Ok(AvatarSnapshot {
            account_id: account_id.to_owned(),
            avatar_revision,
            avatar,
        })
    }

    fn avatar_file_path(&self, account_id: &str) -> PathBuf {
        self.home
            .join(AVATARS_DIR)
            .join(format!("{}.bin", sha256_hex(account_id)))
    }
}

struct ValidatedAvatar {
    bytes: Vec<u8>,
    b64: String,
    mime_type: String,
}

fn compute_avatar_revision(mime_type: &str, canonical_b64: &str) -> String {
    format!(
        "custom:{}",
        sha256_hex(&format!("{mime_type}\0{canonical_b64}"))
    )
}

fn validate_avatar_upload(raw_b64: &str) -> Result<ValidatedAvatar, AccessError> {
    if raw_b64.is_empty()
        || raw_b64.len() > MAX_AVATAR_BASE64_LEN
        || !raw_b64.len().is_multiple_of(4)
        || !raw_b64
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
    {
        return Err(AccessError::coded(
            "invalid_avatar",
            "Avatar data must be canonical base64 within 512 KiB",
        ));
    }
    let bytes = STANDARD
        .decode(raw_b64)
        .map_err(|_| AccessError::coded("invalid_avatar", "Avatar data is not valid base64"))?;
    validate_avatar_bytes(&bytes)
}

fn validate_avatar_bytes(bytes: &[u8]) -> Result<ValidatedAvatar, AccessError> {
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return Err(AccessError::coded(
            "invalid_avatar",
            "Avatar must be 512 KB or smaller",
        ));
    }
    let (mime_type, width, height) = sniff_raster_image(bytes).ok_or_else(|| {
        AccessError::coded(
            "invalid_avatar",
            "Unsupported or invalid avatar image format (PNG, JPEG, GIF, or WebP required)",
        )
    })?;
    if width == 0 || width != height || width > MAX_AVATAR_DIMENSION {
        return Err(AccessError::coded(
            "invalid_avatar",
            "Avatar must be a square image up to 1024x1024",
        ));
    }
    Ok(ValidatedAvatar {
        b64: STANDARD.encode(bytes),
        bytes: bytes.to_vec(),
        mime_type: mime_type.to_owned(),
    })
}

/// Sniffs magic bytes and parses dimensions for PNG, GIF, WebP, and JPEG (rejects SVG/HTML/text).
fn sniff_raster_image(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    // PNG: 8-byte signature + IHDR chunk (width u32 BE @ 16, height u32 BE @ 20).
    if bytes.len() >= 24 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some(("image/png", w, h));
    }
    // GIF: GIF87a / GIF89a (width u16 LE @ 6, height u16 LE @ 8).
    if bytes.len() >= 10 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return Some(("image/gif", w, h));
    }
    // WebP: RIFF....WEBP (VP8X / VP8L / VP8).
    if bytes.len() >= 30 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let chunk = &bytes[12..16];
        if chunk == b"VP8X" && bytes.len() >= 30 {
            let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
            let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
            return Some(("image/webp", w, h));
        }
        if chunk == b"VP8L" && bytes.len() >= 25 && bytes[20] == 0x2F {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            return Some(("image/webp", w, h));
        }
        if chunk == b"VP8 " && bytes.len() >= 30 && bytes[23..26] == [0x9D, 0x01, 0x2A] {
            let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
            return Some(("image/webp", w, h));
        }
        return None;
    }
    // JPEG: SOI (FF D8) scan for SOF0..SOF3/SOF5..SOF7/SOF9..SOF11/SOF13..SOF15.
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2;
        while i + 1 < bytes.len() {
            if bytes[i] != 0xFF {
                return None;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker)
            {
                continue;
            }
            if i + 1 >= bytes.len() {
                return None;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                return None;
            }
            let is_sof = matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            );
            if is_sof && seg_len >= 7 {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return Some(("image/jpeg", w, h));
            }
            i += seg_len;
        }
    }
    None
}
