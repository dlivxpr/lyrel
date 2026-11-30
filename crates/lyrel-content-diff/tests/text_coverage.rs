use lyrel_content_diff::{
    ChangeMagnitude, ContentError, DiffOperation, PaintingPreset, decode_code_text,
    language_for_path, structured_diff, structured_diff_bytes,
};

#[test]
fn every_new_locked_grammar_routes_and_matches_its_own_syntax() {
    let corpus = [
        ("page.ASTRO", "astro", "<div count={120}>keep</div>\n"),
        ("script.BASH", "bash", "show() { echo 120; }\n"),
        ("main.C", "c", "int count(void) { return 120; }\n"),
        (
            "counter.CS",
            "c_sharp",
            "class Counter { int Count() { return 120; } }\n",
        ),
        ("CMAKELISTS.TXT", "cmake", "set(VALUE 120)\n"),
        (
            "main.CPP",
            "cpp",
            "namespace example { int count() { return 120; } }\n",
        ),
        (
            "style.CSS",
            "css",
            ".example { z-index: 120; display: block; }\n",
        ),
        (
            "example.DIFF",
            "diff",
            "--- old\n+++ new\n@@ -1 +1 @@\n-count 99\n+count 120\n",
        ),
        (
            "counter.EX",
            "elixir",
            "defmodule Counter do\n  def count(), do: 120\nend\n",
        ),
        ("view.ERB", "embedded_template", "<p><%= 120 %></p>\n"),
        (
            "schema.GRAPHQL",
            "graphql",
            "query Find { node(id: 120) { name } }\n",
        ),
        ("page.HTML", "html", "<div data-count=\"120\">keep</div>\n"),
        (
            "Counter.JAVA",
            "java",
            "class Counter { int count() { return 120; } }\n",
        ),
        ("method.JSDOC", "jsdoc", "/** @param {Item120} item */\n"),
        ("counter.KT", "kotlin", "fun count(): Int = 120\n"),
        (
            "counter.LUA",
            "lua",
            "local function count()\n  return 120\nend\n",
        ),
        ("MAKEFILE", "make", "VALUE := 120\nall:\n\techo $(VALUE)\n"),
        ("notes.MD", "markdown", "# Count 120\n\nOther text\n"),
        (
            "counter.PHP",
            "php",
            "<?php function count_items() { return 120; }\n",
        ),
        (
            "message.PROTO",
            "proto",
            "syntax = \"proto3\";\nmessage Counter { int32 count = 120; }\n",
        ),
        ("counter.RB", "ruby", "def count\n  120\nend\n"),
        (
            "counter.SCALA",
            "scala",
            "object Count { def value: Int = 120 }\n",
        ),
        ("query.SQL", "sql", "SELECT 120 FROM counter;\n"),
        (
            "view.SVELTE",
            "svelte",
            "<div data-count=\"120\">keep</div>\n",
        ),
        (
            "counter.SWIFT",
            "swift",
            "func count() -> Int { return 120 }\n",
        ),
        ("counter.ZIG", "zig", "fn count() u32 { return 120; }\n"),
    ];
    for (path, grammar, old) in corpus {
        assert_eq!(language_for_path(path), Some(grammar), "{path}");
        assert_structural_change(grammar, old);
    }
    assert_structural_change("php_only", "function count_items() { return 120; }\n");
    assert_structural_change("markdown_inline", "Keep **120** after\n");
}

fn assert_structural_change(grammar: &str, old: &str) {
    let new = old.replace("120", "135");
    let diff = structured_diff(grammar, old, &new, PaintingPreset::Full).unwrap();
    assert_eq!(diff.language, grammar);
    assert_eq!(diff.magnitude, ChangeMagnitude::Edited, "{grammar}");
    assert!(!diff.large_residual, "{grammar}");
    let [DiffOperation::Update { old: a, new: b }] = diff.operations.as_slice() else {
        panic!("{grammar}: {:?}", diff.operations)
    };
    let field = old.find("120").unwrap();
    assert!(
        a.range.start < field + 3 && a.range.end > field,
        "{grammar}"
    );
    let mut reconstructed = old.to_owned();
    reconstructed.replace_range(a.range.start..a.range.end, &new[b.range.start..b.range.end]);
    assert_eq!(reconstructed, new, "{grammar}");
}

#[test]
fn extensionless_shebang_follows_the_interpreter() {
    for (header, path, language) in [
        ("#!/usr/bin/env -S python3.12 -u", "bin/report", "python"),
        ("#!/bin/bash", "bin/build", "bash"),
        ("#!/usr/bin/env DEBUG=1 node", "bin/serve", "javascript"),
        ("#!/usr/bin/ruby3.2", "bin/render", "ruby"),
        ("#!/usr/bin/env python3", "README.notes", "text"),
        ("#!/usr/lib/python-loader", "bin/other", "text"),
    ] {
        let old = format!("{header}\nprint(1)\n");
        let new = format!("{header}\nprint(2)\n");
        let (_, [diff, _]) = structured_diff_bytes(path, path, old.into_bytes(), new.into_bytes())
            .unwrap()
            .into_parts();
        assert_eq!(diff.language, language, "{header} in {path}");
    }
}

#[test]
fn bom_decoding_reports_both_encodings_and_preserves_exact_terminators() {
    let old = "// café 🌱\r\nfn count() -> i32 { 120 }\n";
    let new = "// café 🌱\r\nfn count() -> i32 { 135 }\n";
    let labels = ["UTF-16 LE", "UTF-16 BE", "UTF-32 LE", "UTF-32 BE"];
    for i in 0..labels.len() {
        let j = (i + 1) % labels.len();
        let (texts, presets) =
            structured_diff_bytes("main.RS", "main.RS", encoded(old, i), encoded(new, j))
                .unwrap()
                .into_parts();
        assert_eq!(texts, [old, new]);
        for diff in presets {
            assert_eq!(diff.encoding.as_ref().unwrap(), &[labels[i], labels[j]]);
            assert_eq!(diff.language, "rust");
            let [DiffOperation::Update { old: a, new: b }] = diff.operations.as_slice() else {
                panic!("{:?}", diff.operations)
            };
            assert_eq!(&old[a.range.start..a.range.end], "120");
            assert_eq!(&new[b.range.start..b.range.end], "135");
            let json = serde_json::to_value(&diff).unwrap();
            assert_eq!(json["encoding"], serde_json::json!([labels[i], labels[j]]));
        }
    }
    let (texts, [minimal, _]) = structured_diff_bytes(
        "code.rs",
        "code.rs",
        encoded(old, 0),
        encoded(&old.replace("\r\n", "\n"), 3),
    )
    .unwrap()
    .into_parts();
    assert_ne!(texts[0], texts[1]);
    assert_eq!(minimal.magnitude, ChangeMagnitude::LineEndingOnly);
}

fn encoded(text: &str, index: usize) -> Vec<u8> {
    match index {
        0 => [0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect(),
        1 => [0xfe, 0xff]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_be_bytes))
            .collect(),
        2 => [0xff, 0xfe, 0, 0]
            .into_iter()
            .chain(text.chars().flat_map(|ch| (ch as u32).to_le_bytes()))
            .collect(),
        3 => [0, 0, 0xfe, 0xff]
            .into_iter()
            .chain(text.chars().flat_map(|ch| (ch as u32).to_be_bytes()))
            .collect(),
        _ => unreachable!(),
    }
}

#[test]
fn invalid_boms_and_binary_input_decline_text() {
    for bytes in [
        &[0, 0, 1, 2][..],
        &[0xff, 0xfe, 0, 0, b'a', 0],
        &[0, 0, 0xfe, 0xff, 0, 0, 0xd8, 0],
        &[0xfe, 0xff, 0xd8, 0],
        &[0xef, 0xbb, 0xbf, 0xff],
    ] {
        assert_eq!(
            decode_code_text(bytes.to_vec()).unwrap_err(),
            ContentError::Binary
        );
    }
    let decoded = decode_code_text(b"\xef\xbb\xbfkeep\r\n".to_vec()).unwrap();
    assert_eq!(decoded.text(), "keep\r\n");
    assert_eq!(decoded.encoding(), "UTF-8 BOM");
}

#[test]
fn a_localized_error_keeps_valid_declaration_matches_and_byte_ranges() {
    let valid = "fn broken() { let _ = 0; }\nfn healthy() -> i64 { 120 }\n";
    let invalid = "fn broken() { let _ = §; }\nfn healthy() -> i64 { 135 }\n";
    for (old, new, a, b) in [
        (valid, invalid, "120", "135"),
        (invalid, valid, "135", "120"),
    ] {
        let diff = structured_diff("rust", old, new, PaintingPreset::Minimal).unwrap();
        assert!(!diff.large_residual);
        assert!(
            diff.operations.iter().any(|op| match *op {
                DiffOperation::Update { old: x, new: y } => {
                    let header = x.declaration.map(|r| &old[r.start..r.end]);
                    header == Some("fn healthy() -> i64")
                        && &old[x.range.start..x.range.end] == a
                        && &new[y.range.start..y.range.end] == b
                }
                _ => false,
            }),
            "{:?}",
            diff.operations
        );
    }
}
