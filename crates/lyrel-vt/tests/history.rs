use std::fmt::Write as _;

use lyrel_vt::{Grid, Position};
use lyrel_wire::terminal::{Color, Size};

#[test]
fn a_long_log_compresses_without_losing_logical_positions() {
    let size = Size { cols: 120, rows: 8 };
    let mut grid = Grid::new(size, 1000);
    let marker = "e\u{301}中 docs ";
    let logical = format!("{marker}{} diagnostic 606", "x".repeat(239));
    let mut log = format!(
        "\x1b[34me\u{301}中\x1b[0m \x1b]8;id=issue;https://example.test/606\x1b\\docs\x1b]8;;\x1b\\ {} diagnostic 606\r\n",
        "x".repeat(239)
    );
    for i in 0..800 {
        write!(log, "compile {i:04} src/terminal.rs: no new warnings\r\n").unwrap();
    }
    grid.advance(log.as_bytes());

    let memory = grid.history_memory();
    eprintln!(
        "#606 retained display rows={} dense page bytes={} resident compressed page bytes={}",
        grid.history().end - grid.history().first,
        memory.plain_bytes,
        memory.resident_bytes
    );
    assert!(memory.resident_bytes * 2 < memory.plain_bytes, "{memory:?}");
    let origin = grid.earliest_history_position().unwrap();
    assert_eq!(grid.history_text(origin).as_deref(), Some(logical.as_str()));
    let head = grid.page(1, 1);
    let run = &head[0].runs[0];
    assert_eq!(run.style.fg, Color::Named(4));
    assert_eq!(run.cells, ["e\u{301}", "中", ""]);
    let linked = head[0]
        .runs
        .iter()
        .find(|run| run.hyperlink.is_some())
        .unwrap();
    assert_eq!(
        linked.hyperlink.as_ref().unwrap().uri,
        "https://example.test/606"
    );
    assert_eq!(linked.cells.concat(), "docs");

    let original_wrap = grid.history_position(grid.history().first + 1).unwrap();
    assert_eq!(
        original_wrap,
        Position {
            grapheme: 119,
            ..origin
        }
    );
    grid.resize(Size { cols: 79, rows: 8 });
    let reflowed_wrap = grid.history_position(grid.history().first + 1).unwrap();
    assert_eq!(
        reflowed_wrap,
        Position {
            grapheme: 78,
            ..origin
        }
    );
    let suffix = Position {
        grapheme: 247,
        ..origin
    };
    assert_eq!(
        grid.history_text(suffix).as_deref(),
        Some(" diagnostic 606")
    );

    for _ in 0..400 {
        grid.advance(b"replacement log\r\n");
    }
    assert!(grid.history().first > 0);
    assert_eq!(grid.history_text(origin), None);
    let earliest = grid.earliest_history_position().unwrap();
    assert!(earliest > origin);
    let first = grid.page(grid.history().first + 1, 1).pop().unwrap();
    let text = first
        .runs
        .into_iter()
        .flat_map(|run| run.cells)
        .collect::<String>();
    assert_eq!(grid.history_text(earliest).unwrap(), text.trim_end());
}

#[test]
fn image_follows_its_text_through_primary_reflow() {
    let wide = Size { cols: 12, rows: 8 };
    let narrow = Size { cols: 6, rows: 8 };
    let mut grid = Grid::new(wide, 1000);
    grid.advance(
        b"abcdefghij\r\nab\x1b_Ga=T,f=32,s=1,v=1,i=31,c=1,r=1,C=1,q=2;EQAA/w==\x1b\\marker",
    );
    let placement = |grid: &Grid, size| {
        let rows = grid.rows(size);
        let resources = grid.resources(size, &rows);
        let point = &resources.placements[0];
        let image = grid.image(resources.images[0]).unwrap();
        assert_eq!(image.pixels(), [17, 0, 0, 255]);
        (point.row, point.column)
    };
    assert_eq!(placement(&grid, wide), (1, 2));
    grid.resize(narrow);
    assert_eq!(placement(&grid, narrow), (2, 2));
    let mut restored = Grid::restore(&grid.checkpoint().unwrap()).unwrap();
    assert_eq!(placement(&restored, narrow), (2, 2));
    restored.resize(wide);
    assert_eq!(placement(&restored, wide), (1, 2));
}
