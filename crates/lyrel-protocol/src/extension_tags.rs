//! Extension wire-tag naming guard for Lyrel-owned Session RPC extensions.

/// Validates a future Lyrel-owned Session RPC extension tag.
///
/// New extension tags must use lowercase dotted naming under the `lyrel.` namespace
/// with at least 4 non-empty segments (e.g. `lyrel.<domain>.<action>.request`),
/// forbidding legacy flat `snake_case` and slash (`a/b`) naming styles.
pub fn validate_lyrel_extension_tag(tag: &str) -> Result<(), &'static str> {
    if tag.contains('/') {
        return Err("extension tags must use dotted naming, not slash separators");
    }
    if !tag.starts_with("lyrel.") {
        return Err("extension tags must start with 'lyrel.' namespace prefix");
    }
    let segments: Vec<&str> = tag.split('.').collect();
    if segments.len() < 4 {
        return Err("extension tags must have at least 4 dot-separated segments");
    }
    for segment in segments {
        if segment.is_empty() {
            return Err("extension tag segments must be non-empty");
        }
        let valid_chars = segment
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !valid_chars {
            return Err("extension tag segments must use lowercase ASCII, digits, or '_'");
        }
    }
    Ok(())
}
