use lyrel_content_diff::{
    ByteRange, ChangeMagnitude, DiffOperation, DiffSide, PaintingPreset, structured_diff,
};

fn range(text: &str, needle: &str) -> ByteRange {
    let start = text
        .find(needle)
        .unwrap_or_else(|| panic!("missing {needle:?}"));
    assert!(
        !text[start + needle.len()..].contains(needle),
        "ambiguous {needle:?}"
    );
    ByteRange {
        start,
        end: start + needle.len(),
    }
}

fn side(text: &str, needle: &str, header: &str) -> DiffSide {
    DiffSide {
        range: range(text, needle),
        declaration: Some(range(text, header)),
    }
}

#[test]
fn nested_rust_method_updates_whole_tokens_and_uses_the_nearest_signature() {
    let old = "impl Store {\n    fn read(&self) {\n        let café_total = 120;\n    }\n}\n";
    let new = "impl Store {\n    fn read(&self) {\n        let café_count = 130;\n    }\n}\n";
    let header = "fn read(&self)";
    let diff = structured_diff("rust", old, new, PaintingPreset::default()).unwrap();
    assert_eq!(diff.magnitude, ChangeMagnitude::Edited);
    assert!(!diff.large_residual);
    assert_eq!(
        diff.operations,
        vec![
            DiffOperation::Update {
                old: side(old, "café_total", header),
                new: side(new, "café_count", header)
            },
            DiffOperation::Update {
                old: side(old, "120", header),
                new: side(new, "130", header)
            },
        ]
    );
    let json = serde_json::to_value(&diff).unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(json["preset"], "minimal");
    assert_eq!(json["operations"][0]["kind"], "update");
    assert_eq!(
        serde_json::from_value::<lyrel_content_diff::StructuredDiff>(json).unwrap(),
        diff
    );
}

#[test]
fn updates_keep_nested_context_across_all_other_wired_grammars() {
    let examples = [
        (
            "javascript",
            "class Catalog { find() { return 'lib/old-name.js'; } }\n",
            "class Catalog { find() { return 'lib/new-name.js'; } }\n",
            "old",
            "new",
            "find()",
        ),
        (
            "typescript",
            "class Counter { read(): number { return 423; } }\n",
            "class Counter { read(): number { return 523; } }\n",
            "423",
            "523",
            "read(): number",
        ),
        (
            "tsx",
            "function Banner() { return <strong>Welcome home</strong>; }\n",
            "function Banner() { return <strong>Welcome back</strong>; }\n",
            "home",
            "back",
            "function Banner()",
        ),
        (
            "python",
            "class Greeter:\n    def greet(self):\n        return \"héllo-world\"\n",
            "class Greeter:\n    def greet(self):\n        return \"héllo-there\"\n",
            "world",
            "there",
            "def greet(self):",
        ),
        (
            "go",
            "package main\nfunc count() int { return 234 }\n",
            "package main\nfunc count() int { return 345 }\n",
            "234",
            "345",
            "func count() int",
        ),
        (
            "json",
            "{\"build\":{\"retries\":12,\"safe\":true}}\n",
            "{\"build\":{\"retries\":23,\"safe\":true}}\n",
            "12",
            "23",
            "\"retries\":",
        ),
        (
            "toml",
            "[package]\nversion = \"1.29.0\"\n",
            "[package]\nversion = \"1.30.0\"\n",
            "29",
            "30",
            "version =",
        ),
        (
            "yaml",
            "build:\n  jobs:\n    attempts: 19\n    enabled: true\n",
            "build:\n  jobs:\n    attempts: 28\n    enabled: true\n",
            "19",
            "28",
            "attempts:",
        ),
    ];
    for (language, old, new, from, to, header) in examples {
        for preset in [PaintingPreset::Minimal, PaintingPreset::Full] {
            let diff = structured_diff(language, old, new, preset).unwrap();
            assert_eq!(diff.magnitude, ChangeMagnitude::Edited, "{language}");
            assert!(!diff.large_residual, "{language}");
            assert_eq!(
                diff.operations,
                [DiffOperation::Update {
                    old: side(old, from, header),
                    new: side(new, to, header),
                }],
                "{language} {preset:?}"
            );
        }
    }
}

#[test]
fn wrapping_and_reindenting_keep_existing_statements_unpainted() {
    let old = "fn sync() {\n    fetch();\n    save();\n}\n";
    let new = "fn sync() {\n    if enabled() {\n        fetch();\n        save();\n    }\n}\n";
    let minimal = structured_diff("rust", old, new, PaintingPreset::Minimal).unwrap();
    let full = structured_diff("rust", old, new, PaintingPreset::Full).unwrap();
    assert_eq!(minimal.magnitude, ChangeMagnitude::Edited);
    assert_eq!(minimal.magnitude, full.magnitude);
    assert!(minimal.operations.contains(&DiffOperation::Insert {
        new: side(new, "enabled", "fn sync()")
    }));
    assert!(
        !minimal
            .operations
            .iter()
            .any(|op| matches!(op, DiffOperation::Move { .. }))
    );
    for operation in &full.operations {
        let (a, b) = sides(operation);
        for statement in ["fetch();", "save();"] {
            assert!(
                a.is_none_or(|span| !overlap(span.range, range(old, statement))),
                "{operation:?}"
            );
            assert!(
                b.is_none_or(|span| !overlap(span.range, range(new, statement))),
                "{operation:?}"
            );
        }
    }
    assert!(full.operations.len() > minimal.operations.len());
}

#[test]
fn wrapping_edited_statements_keeps_token_precision() {
    let old = r#"fn check(enabled: bool) {
    let limit = 40;
    let path = "releases/v1.7/manifest.toml";
    use_values(limit, path);
}
"#;
    let new = r#"fn check(enabled: bool) {
    if enabled {
        let limit = 42;
        let path = "releases/v1.8/manifest.toml";
        use_values(limit, path);
    }
}
"#;
    let diff = structured_diff("rust", old, new, PaintingPreset::Minimal).unwrap();
    let header = "fn check(enabled: bool)";
    let expected = [
        DiffOperation::Update {
            old: side(old, "40", header),
            new: side(new, "42", header),
        },
        DiffOperation::Update {
            old: side(old, "7", header),
            new: side(new, "8", header),
        },
    ];
    for operation in expected {
        assert!(
            diff.operations.contains(&operation),
            "{:#?}",
            diff.operations
        );
    }
    for operation in &diff.operations {
        let (a, b) = sides(operation);
        assert!(!matches!(operation, DiffOperation::Move { .. }));
        assert!(a.is_none_or(|s| {
            expected.contains(operation) || old[s.range.start..s.range.end].trim().is_empty()
        }));
        assert!(b.is_none_or(|s| { !overlap(s.range, range(new, "use_values(limit, path);")) }));
    }
}

#[test]
fn relocated_statement_navigates_between_its_two_enclosing_functions() {
    let old = "fn first() {\n    audit(\"moved\");\n    keep_first();\n}\nfn second() {\n    keep_second();\n}\n";
    let new = "fn first() {\n    keep_first();\n}\nfn second() {\n    keep_second();\n    audit(\"moved\");\n}\n";
    let diff = structured_diff("rust", old, new, PaintingPreset::Minimal).unwrap();
    assert_eq!(diff.magnitude, ChangeMagnitude::MoveOnly);
    assert_eq!(
        diff.operations
            .iter()
            .filter(|op| matches!(op, DiffOperation::Move { .. }))
            .copied()
            .collect::<Vec<_>>(),
        [DiffOperation::Move {
            old: side(old, "audit(\"moved\");", "fn first()"),
            new: side(new, "audit(\"moved\");", "fn second()")
        },]
    );
}

#[test]
fn reordered_functions_report_one_bidirectional_move_with_stable_order() {
    let first = "fn first() { alpha(); }";
    let second = "fn second() { beta(); }";
    let third = "fn third() { gamma(); }";
    let old = format!("{first}\n{second}\n{third}\n");
    let new = format!("{second}\n{third}\n{first}\n");
    for preset in [PaintingPreset::Minimal, PaintingPreset::Full] {
        let diff = structured_diff("rust", &old, &new, preset).unwrap();
        assert_eq!(diff.magnitude, ChangeMagnitude::MoveOnly);
        assert_eq!(
            diff.operations,
            [DiffOperation::Move {
                old: side(&old, first, "fn first()"),
                new: side(&new, first, "fn first()"),
            }]
        );
        assert_eq!(structured_diff("rust", &old, &new, preset).unwrap(), diff);
    }
}

#[test]
fn change_magnitude_tracks_syntax_and_literal_whitespace() {
    use ChangeMagnitude::*;
    let cases = [
        ("rust", "fn f() {}\n", "fn f() {}\n", Unchanged),
        (
            "rust",
            "fn f() {\r\n    run();\r\n}\r\n",
            "fn f() {\n    run();\n}\n",
            LineEndingOnly,
        ),
        (
            "rust",
            "fn f() {\n    run();\n}\n",
            "fn f() {\n        run();\n}\n",
            WhitespaceOnly,
        ),
        (
            "rust",
            "fn f() {\n    // cache old entry\n}\n",
            "fn f() {\n    // cache new entry\n}\n",
            CommentOnly,
        ),
        (
            "rust",
            "fn f() { let x = [1, 2]; }\n",
            "fn f() { let x = [1, 2,]; }\n",
            FormattingOnly,
        ),
        (
            "rust",
            "fn f() { let x = \"a b\"; }\n",
            "fn f() { let x = \"a  b\"; }\n",
            Edited,
        ),
        (
            "rust",
            "fn f() { let x = (1); }\n",
            "fn f() { let x = (1,); }\n",
            Edited,
        ),
        (
            "python",
            "def f():\n    if ready:\n        run()\n",
            "def f():\n    if ready:\n        pass\n    run()\n",
            Edited,
        ),
    ];
    for (language, old, new, magnitude) in cases {
        for preset in [PaintingPreset::Minimal, PaintingPreset::Full] {
            assert_eq!(
                structured_diff(language, old, new, preset)
                    .unwrap()
                    .magnitude,
                magnitude,
                "{old:?} → {new:?}"
            );
        }
    }
}

#[test]
fn presets_preserve_semantic_paint_and_full_paints_exact_trivia() {
    let old = "fn f() {\r\n    run([41]);\r\n}\r\n";
    let new = "fn f() {\r\n\t\trun([42,]);\r\n}\r\n";
    let update = DiffOperation::Update {
        old: side(old, "41", "fn f()"),
        new: side(new, "42", "fn f()"),
    };
    let minimal = structured_diff("rust", old, new, PaintingPreset::Minimal).unwrap();
    let full = structured_diff("rust", old, new, PaintingPreset::Full).unwrap();
    assert_eq!(minimal.operations, [update]);
    assert_eq!(
        full.operations,
        [
            DiffOperation::Update {
                old: side(old, "    ", "fn f()"),
                new: side(new, "\t\t", "fn f()")
            },
            update,
            DiffOperation::Insert {
                new: side(new, ",", "fn f()")
            },
        ]
    );
}

#[test]
fn a_comment_update_paints_the_word_between_unchanged_segments() {
    let old = "fn f() {\n    // download café-old/archive\n}\n";
    let new = "fn f() {\n    // download café-new/archive\n}\n";
    let diff = structured_diff("rust", old, new, PaintingPreset::Minimal).unwrap();
    assert_eq!(diff.magnitude, ChangeMagnitude::CommentOnly);
    assert_eq!(
        diff.operations,
        [DiffOperation::Update {
            old: side(old, "old", "fn f()"),
            new: side(new, "new", "fn f()"),
        }]
    );
}

#[test]
fn a_large_residual_keeps_byte_ranges_and_common_syntax_anchors() {
    let mut old = String::from("fn retained() { keep(); }\n");
    let mut new = old.clone();
    for i in 0..650 {
        use std::fmt::Write;
        writeln!(old, "fn old_{i}() {{ before({}); }}", i * 2 + 1000).unwrap();
        writeln!(new, "fn new_{i}() {{ after({}); }}", i * 2 + 1001).unwrap();
    }
    let diff = structured_diff("rust", &old, &new, PaintingPreset::Full).unwrap();
    assert!(diff.large_residual);
    assert_eq!(diff.magnitude, ChangeMagnitude::Edited);
    assert_eq!(
        diff,
        structured_diff("rust", &old, &new, PaintingPreset::Full).unwrap()
    );
    assert!(!diff.operations.is_empty());
    for operation in &diff.operations {
        let (a, b) = sides(operation);
        for (text, side) in [(&old, a), (&new, b)] {
            if let Some(side) = side {
                assert!(side.range.start >= "fn retained() { keep(); }\n".len());
                assert!(
                    text.get(side.range.start..side.range.end)
                        .is_some_and(|span| !span.is_empty())
                );
                if let Some(header) = side.declaration {
                    assert!(
                        text.get(header.start..header.end)
                            .is_some_and(|signature| signature.starts_with("fn "))
                    );
                }
            }
        }
    }
}

#[test]
fn moving_and_editing_a_declaration_retains_its_inner_update() {
    let old = "fn first() { keep_unique(); audit(301); }\nfn second() { do_second(); }\nfn third() { do_third(); }\n";
    let new = "fn second() { do_second(); }\nfn third() { do_third(); }\nfn first() { keep_unique(); audit(402); }\n";
    let diff = structured_diff("rust", old, new, PaintingPreset::Minimal).unwrap();
    assert_eq!(diff.magnitude, ChangeMagnitude::Edited);
    assert!(
        diff.operations.contains(&DiffOperation::Move {
            old: side(
                old,
                "fn first() { keep_unique(); audit(301); }",
                "fn first()"
            ),
            new: side(
                new,
                "fn first() { keep_unique(); audit(402); }",
                "fn first()"
            ),
        }),
        "{:?}",
        diff.operations
    );
    assert!(
        diff.operations.contains(&DiffOperation::Update {
            old: side(old, "301", "fn first()"),
            new: side(new, "402", "fn first()"),
        }),
        "{:?}",
        diff.operations
    );
}

#[test]
fn semantic_indent_inside_a_raw_string_is_visible_in_both_presets() {
    let old = "fn f() {\n    let message = r\"\n  hello\n\";\n}\n";
    let new = "fn f() {\n    let message = r\"\n \thello\n\";\n}\n";
    let a = old.find("  hello").unwrap() + 1;
    let b = new.find("\thello").unwrap();
    for preset in [PaintingPreset::Minimal, PaintingPreset::Full] {
        let diff = structured_diff("rust", old, new, preset).unwrap();
        assert_eq!(diff.magnitude, ChangeMagnitude::Edited);
        assert_eq!(
            diff.operations,
            [DiffOperation::Update {
                old: DiffSide {
                    range: ByteRange {
                        start: a,
                        end: a + 1
                    },
                    declaration: Some(range(old, "fn f()"))
                },
                new: DiffSide {
                    range: ByteRange {
                        start: b,
                        end: b + 1
                    },
                    declaration: Some(range(new, "fn f()"))
                },
            }]
        );
    }
}

#[test]
fn errors_in_one_declaration_do_not_hide_edits_in_another() {
    let old = "fn unfinished() { let x = ; }\nfn intact() { emit(209); }\n";
    let new = "fn unfinished() { let x = ; }\nfn intact() { emit(310); }\n";
    let diff = structured_diff("rust", old, new, PaintingPreset::Full).unwrap();
    assert!(!diff.large_residual);
    assert_eq!(
        diff.operations,
        [DiffOperation::Update {
            old: side(old, "209", "fn intact()"),
            new: side(new, "310", "fn intact()"),
        }]
    );
}

#[test]
fn nested_json_and_yaml_mapping_reorders_are_moves() {
    let fixtures = [
        (
            "json",
            "{\"nested\":{\"alpha\":1,\"beta\":2,\"gamma\":3}}\n",
            "{\"nested\":{\"beta\":2,\"gamma\":3,\"alpha\":1}}\n",
            "\"alpha\":1",
            "\"alpha\":",
        ),
        (
            "yaml",
            "nested:\n  alpha: 1\n  beta: 2\n  gamma: 3\n",
            "nested:\n  beta: 2\n  gamma: 3\n  alpha: 1\n",
            "alpha: 1",
            "alpha:",
        ),
    ];
    for (language, old, new, moved, header) in fixtures {
        let diff = structured_diff(language, old, new, PaintingPreset::Minimal).unwrap();
        assert_eq!(
            diff.magnitude,
            ChangeMagnitude::MoveOnly,
            "{language} {:?}",
            diff.operations
        );
        assert!(
            diff.operations.contains(&DiffOperation::Move {
                old: side(old, moved, header),
                new: side(new, moved, header),
            }),
            "{language} {:?}",
            diff.operations
        );
    }
}

fn sides(op: &DiffOperation) -> (Option<DiffSide>, Option<DiffSide>) {
    match *op {
        DiffOperation::Insert { new } => (None, Some(new)),
        DiffOperation::Delete { old } => (Some(old), None),
        DiffOperation::Update { old, new } | DiffOperation::Move { old, new } => {
            (Some(old), Some(new))
        }
    }
}

fn overlap(a: ByteRange, b: ByteRange) -> bool {
    a.start < b.end && b.start < a.end
}
