use lyrel_content_diff::{
    ByteRange, ContentError, DiffOperation, DiffSide, MAX_LINES, PaintingPreset, language_for_path,
    structured_diff,
};

#[test]
fn supported_extensions_and_unknown_languages() {
    assert_eq!(language_for_path("x.rs"), Some("rust"));
    assert_eq!(language_for_path("x.TSX"), Some("tsx"));
    assert_eq!(language_for_path("noext"), None);
    let diff = structured_diff(
        "cobol",
        "héllo old/path",
        "héllo new/path",
        PaintingPreset::Minimal,
    )
    .unwrap();
    assert_eq!(diff.language, "text");
    assert!(!diff.large_residual);
    let word = DiffSide {
        range: ByteRange { start: 7, end: 10 },
        declaration: None,
    };
    assert_eq!(
        diff.operations,
        [DiffOperation::Update {
            old: word,
            new: word
        }]
    );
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
