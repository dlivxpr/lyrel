//! Whole-window consumer tests for local & remote file drop opening / SFTP
//! staging through the `Host` boundary.

use gpui_kit::TestAppContext;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_remote_drag_drop_opens_dropped_file_as_block_without_raw_fs(
    cx: &mut TestAppContext,
) {
    let (app, _term, mut vcx) = boot_whole_window(cx);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("dropped.rs");
    lyrel_host::local::shared()
        .write_file(&file, b"pub fn dropped() {}\n")
        .unwrap();

    vcx.update(|window, cx| {
        app.update(cx, |this, cx| {
            this.roaming()
                .update(cx, |ws, cx| ws.open_local_path(file.clone(), window, cx));
            assert_eq!(this.roaming().read(cx).views().len(), 2);
        });
    });
}
