//! Ghost-text prompt completion helper for `NextTerminal`.

use crate::fuzzy::match_line;

/// Returns the inline ghost-text suffix for `prefix` given candidate history
/// entries (most recent first). Prefers exact prefix matches, falling back to
/// fuzzy matching.
pub fn ghost_completion(prefix: &str, candidates: &[&str]) -> Option<String> {
    if prefix.is_empty() {
        return None;
    }
    for candidate in candidates {
        if let Some(rest) = candidate.strip_prefix(prefix) {
            if !rest.is_empty() {
                return Some(rest.to_owned());
            }
        }
    }
    None
}

/// Ranks completion candidates matching `query` via fuzzy subsequence scoring.
pub fn rank_completions<'a>(query: &str, candidates: &[&'a str]) -> Vec<&'a str> {
    if query.is_empty() {
        return candidates.to_vec();
    }
    let mut scored: Vec<(i32, &'a str)> = candidates
        .iter()
        .filter_map(|&cand| match_line(cand, query).map(|m| (m.score, cand)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().map(|(_, c)| c).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_inline_ghost_suffix_and_ranks_fuzzy_candidates() {
        let history = ["cargo test -p lyrel-wire", "git status", "cargo check"];
        assert_eq!(
            ghost_completion("cargo t", &history),
            Some("est -p lyrel-wire".into())
        );
        let ranked = rank_completions("cchk", &history);
        assert_eq!(ranked.first().copied(), Some("cargo check"));
    }
}
