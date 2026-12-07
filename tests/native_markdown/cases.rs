//! Native main-thread Markdown consumers backed by `lyrel-markdown-editor` and
//! `lyrel-workbench-editor` under the real OS font system (DirectWrite / CoreText).

#[allow(dead_code)]
#[path = "../../scripts/bench/document_history_441.rs"]
mod fixture_441;

use fixture_441::{Fixture, IME_COMMIT, INPUT};
use gpui_kit::component::input::{Redo, Undo};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, EntityInputHandler as _, Focusable as _, TestAppContext};
use lyrel::NativeCase;
use lyrel_document::text::{TextFormat, decode_source};
use lyrel_markdown_editor::{Document, EditorState};
use lyrel_workbench_editor::code_editor::markdown::{
    bind_keys, configure, new_readonly_markdown_view,
};

fn init_native_markdown_app(cx: &mut App) {
    lyrel::init_native_terminal_test(cx);
    lyrel_workbench_editor::init(cx);
    bind_keys(cx);
}

fn workbench_markdown_live_render_and_configure(cx: &mut TestAppContext) {
    cx.update(init_native_markdown_app);

    let sample = "\
# Lyrel Next Native Markdown\n\
\n\
## Mixed Script & Inline Styling\n\
\n\
**Bold**, *italic*, `inline_code`, and 中文🎉emoji.\n\
\n\
| Column A | Column B |\n\
| --- | --- |\n\
| alpha | beta |\n\
\n\
```rust\n\
fn main() { println!(\"hello\"); }\n\
```\n\
\n\
$$\n\
E = mc^2\n\
$$\n";

    let document =
        cx.update(|cx| cx.new(|_| Document::new(sample.to_owned(), TextFormat::default())));
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                let mut view = EditorState::for_document(document.clone(), cx);
                configure(&mut view, cx);
                view
            })
        })
        .unwrap()
    });

    window
        .update(cx, |view, window, cx| {
            assert!(
                view.is_live(),
                "configured workbench markdown view must be live"
            );
            view.focus_handle(cx).focus(window, cx);
        })
        .unwrap();

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update(|cx| {
        assert_eq!(document.read(cx).source(), sample);
    });
}

fn readonly_tsp_markdown_surface_renders_with_native_fonts(cx: &mut TestAppContext) {
    cx.update(init_native_markdown_app);

    let content = "# Inline TSP Surface\n\n- **Status**: ready\n- 中文与 `code` 渲染\n";
    let view = cx.update(|cx| new_readonly_markdown_view(content, cx));
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |_, _| view.clone())
            .unwrap()
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update(|cx| {
        let state = view.read(cx);
        assert!(state.is_live());
        assert_eq!(state.text(), content);
    });
}

fn shared_document_edit_ime_and_undo_redo_fidelity(cx: &mut TestAppContext) {
    cx.update(init_native_markdown_app);

    let original = b"\xef\xbb\xbfone\r\n\xe4\xb8\xad\xf0\x9f\x8e\x89two\nlast";
    let decoded = decode_source(original).unwrap().unwrap();
    let (document, first, second) = cx.update(|cx| {
        let document = cx.new(|_| Document::new(decoded.text, decoded.format));
        let first = cx.new(|cx| {
            let mut view = EditorState::for_document(document.clone(), cx);
            configure(&mut view, cx);
            view
        });
        let second = cx.new(|cx| {
            let mut view = EditorState::for_document(document.clone(), cx);
            configure(&mut view, cx);
            view
        });
        first.update(cx, |view, cx| view.select_range(0..3, cx));
        second.update(cx, |view, cx| view.select_range(4..4, cx));
        (document, first, second)
    });

    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |_, _| second.clone())
            .unwrap()
    });

    // Edit through EntityInputHandler (IME commit path) after rendering a real frame.
    window
        .update(cx, |view, window, cx| {
            view.focus_handle(cx).focus(window, cx);
        })
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    window
        .update(cx, |view, window, cx| {
            view.replace_text_in_range(None, "新", window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    let expected_after_ime =
        b"\xef\xbb\xbfone\r\n\xe6\x96\xb0\xe4\xb8\xad\xf0\x9f\x8e\x89two\nlast";
    cx.update(|cx| {
        assert_eq!(document.read(cx).encode().unwrap(), expected_after_ime);
        assert_eq!(first.read(cx).text(), second.read(cx).text());
        assert_eq!(first.read(cx).selected_range(), 0..3);
    });

    // Undo restores exact original bytes (including BOM and mixed CRLF/LF).
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(Undo), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(document.read(cx).encode().unwrap(), original);
    });

    // Redo re-applies exact IME commit bytes.
    cx.update_window(window.into(), |_, window, cx| {
        window.dispatch_action(Box::new(Redo), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(document.read(cx).encode().unwrap(), expected_after_ime);
    });
}

fn document_history_441(cx: &mut TestAppContext) {
    cx.update(init_native_markdown_app);

    let fixture = Fixture::with_params(64 * 1024, 20);
    let decoded = decode_source(&fixture.original).unwrap().unwrap();
    let document = cx.update(|cx| cx.new(|_| Document::new(decoded.text, decoded.format)));
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                let mut view = EditorState::for_document(document.clone(), cx);
                configure(&mut view, cx);
                view
            })
        })
        .unwrap()
    });

    window
        .update(cx, |view, window, cx| {
            assert!(view.is_live());
            view.focus_handle(cx).focus(window, cx);
        })
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();

    // Apply sequential single-byte replacements matching the #441 fixture sites.
    for site in &fixture.sites {
        window
            .update(cx, |view, _, cx| {
                view.replace_range(site.source..site.source + 1, INPUT, cx);
            })
            .unwrap();
    }
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            document.read(cx).encode().unwrap(),
            fixture.replacements(fixture.sites.len())
        );
    });

    // Replace the emoji on line 1 via IME commit (`A🎉Z` -> `A你好Z`), UTF-16 range 1..3.
    window
        .update(cx, |view, window, cx| {
            view.replace_text_in_range(Some(1..3), IME_COMMIT, window, cx);
        })
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(document.read(cx).encode().unwrap(), fixture.ime());
    });

    // Undo the IME commit and verify exact pre-IME replacement bytes.
    cx.update_window(window.into(), |_, window, cx| {
        window.dispatch_action(Box::new(Undo), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            document.read(cx).encode().unwrap(),
            fixture.replacements(fixture.sites.len())
        );
    });
}

pub(super) fn native_cases() -> Vec<NativeCase> {
    vec![
        NativeCase::new(
            "native_markdown::workbench_markdown_live_render_and_configure",
            workbench_markdown_live_render_and_configure,
        ),
        NativeCase::new(
            "native_markdown::readonly_tsp_markdown_surface_renders_with_native_fonts",
            readonly_tsp_markdown_surface_renders_with_native_fonts,
        ),
        NativeCase::new(
            "native_markdown::shared_document_edit_ime_and_undo_redo_fidelity",
            shared_document_edit_ime_and_undo_redo_fidelity,
        ),
        NativeCase::new(
            "native_markdown::document_history_441",
            document_history_441,
        ),
    ]
}
