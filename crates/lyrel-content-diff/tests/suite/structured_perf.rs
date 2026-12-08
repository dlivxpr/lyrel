use std::{
    fmt::Write,
    hint::black_box,
    time::{Duration, Instant},
};

use lyrel_content_diff::{ChangeMagnitude, PaintingPreset, structured_diff};

#[test]
fn structured_diff_latency_budget() {
    // A reproducible mix of sparse numeric edits, relocations, and rewrites.
    // Build all inputs outside the timed loop and measure the public entry point.
    let samples: Vec<_> = (0..10).map(workload).collect();
    for (old, new, expected) in &samples {
        assert_eq!(
            structured_diff("rust", old, new, PaintingPreset::Minimal)
                .unwrap()
                .magnitude,
            *expected
        );
    }
    let mut times = Vec::with_capacity(100);
    for _ in 0..10 {
        for (old, new, _) in &samples {
            let start = Instant::now();
            let result = structured_diff(
                "rust",
                black_box(old),
                black_box(new),
                PaintingPreset::Minimal,
            )
            .unwrap();
            times.push(start.elapsed());
            black_box(result);
        }
    }
    times.sort_unstable();
    let p50 = times[49];
    let p99 = times[98];
    eprintln!(
        "structured diff (n=100, 48–120 Rust functions) p50={p50:?}, p99={p99:?}, max={:?}",
        times[99]
    );
    assert!(
        p50 <= Duration::from_millis(50),
        "p50 {p50:?} exceeds 50 ms"
    );
    assert!(
        p99 <= Duration::from_millis(500),
        "p99 {p99:?} exceeds 500 ms"
    );
}

fn workload(seed: usize) -> (String, String, ChangeMagnitude) {
    let count = 48 + seed * 8;
    let mut old = String::new();
    let mut new = String::new();
    for i in 0..count {
        emit_function(&mut old, i, i * 2);
        match seed % 3 {
            0 => emit_function(&mut new, i, i * 2 + usize::from(i % 15 == 0)),
            1 => {
                let moved = (i + count - count / 4) % count;
                emit_function(&mut new, moved, moved * 2);
            }
            _ => emit_function(&mut new, i, i * 2 + 1),
        }
    }
    let expected = if seed % 3 == 1 {
        ChangeMagnitude::MoveOnly
    } else {
        ChangeMagnitude::Edited
    };
    (old, new, expected)
}

fn emit_function(text: &mut String, name: usize, value: usize) {
    writeln!(text, "fn config_{name}(input: u32) -> u32 {{\n    let path = \"config/services/{name}.toml\";\n    validate(path);\n    input + {value}\n}}\n").unwrap();
}
