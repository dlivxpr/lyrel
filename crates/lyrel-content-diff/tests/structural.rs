use lyrel_content_diff::{
    ContentError, MAX_LINES, PaintingPreset, language_for_path, structured_diff,
};

#[test]
fn supported_extensions_and_unknown_languages() {
    assert_eq!(language_for_path("x.rs"), Some("rust"));
    assert_eq!(language_for_path("x.TSX"), None);
    assert_eq!(language_for_path("noext"), None);
    let err = structured_diff("cobol", "a", "b", PaintingPreset::Minimal).unwrap_err();
    assert_eq!(err, ContentError::Unsupported);
}

#[test]
fn language_selection_reads_git_paths_not_native_ones() {
    assert_eq!(language_for_path(r"dir\name.rs"), Some("rust"));
    assert_eq!(language_for_path("c:.rs"), Some("rust"));
    assert_eq!(language_for_path("src/.gitignore"), None);
    assert_eq!(language_for_path("dir.rs/"), None);
}

#[test]
fn oversized_inputs_decline_named_budgets() {
    for (input, limit) in [
        ("x".repeat((2 << 20) + 1), "2 MiB"),
        ("x\n".repeat(MAX_LINES as usize + 1), "20,000 lines"),
    ] {
        let err =
            structured_diff("rust", &input, "fn a() {}\n", PaintingPreset::Minimal).unwrap_err();
        assert_eq!(err, ContentError::OverBudget(limit));
    }
}
