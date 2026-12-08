//! Whole-window GPUI tests running directly on real `lyrel-runtime + lyrel-holder`
//! endpoints with `terminal_view::enabled()` removed (#629).
#[cfg(test)]
mod whole_window;

#[cfg(test)]
mod whole_window_runtime {
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use gpui_kit::{Bounds, TestAppContext, point, px, size};
    use lyrel_client::PushClient;
    use lyrel_wire::terminal::{ClientRequest, Launch, Size};
    use lyrel_wire::workspace::{
        Axis, Block, CodeBlock, DiffBlock, PluginBlock, ReceiptOutcome, WorkspaceMutation,
        WorkspaceOp,
    };
    use serde_json::json;
    use uuid::Uuid;

    use crate::ui::block_view::{BlockView, RoamingWorkspace};
    use crate::ui::terminal_view::Route;

    pub(crate) struct LiveRuntime {
        child: Child,
    }

    impl LiveRuntime {
        pub(crate) fn start(state: &Path, host_id: &str) -> Self {
            let bin = Self::runtime_binary();
            let mut cmd = Command::new(&bin);
            cmd.arg(state)
                .env(
                    lyrel_foundation::runtime_helpers::ENV_RUNTIME_HOST_ID,
                    host_id,
                )
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let child = cmd
                .spawn()
                .unwrap_or_else(|e| panic!("failed to spawn {}: {e}", bin.display()));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !state.join(lyrel_client::PUSH_ENDPOINT).exists() {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for lyrel-runtime endpoint in {}",
                    state.display()
                );
                std::thread::sleep(Duration::from_millis(25));
            }
            Self { child }
        }

        fn runtime_binary() -> std::path::PathBuf {
            let name = if cfg!(windows) {
                "lyrel-runtime.exe"
            } else {
                "lyrel-runtime"
            };
            let manifest_target = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join("debug")
                .join(name);
            if manifest_target.is_file() {
                return manifest_target;
            }
            let exe = std::env::current_exe().expect("current_exe");
            for dir in exe.ancestors().skip(1).take(6) {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return candidate;
                }
            }
            let status = Command::new("cargo")
                .args(["build", "-p", "lyrel-runtime", "-p", "lyrel-holder"])
                .status()
                .expect("cargo build lyrel-runtime");
            assert!(status.success(), "cargo build lyrel-runtime failed");
            if manifest_target.is_file() {
                return manifest_target;
            }
            for dir in exe.ancestors().skip(1).take(6) {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return candidate;
                }
            }
            panic!("could not locate {name} near {}", exe.display());
        }

        pub(crate) fn shutdown(mut self, state: &Path) {
            if let Ok(mut client) = PushClient::connect(state) {
                let _ = client.request(ClientRequest::Shutdown);
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    impl Drop for LiveRuntime {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[gpui_kit::test]
    fn real_runtime_multimodal_roaming_plugin_and_terminal_ergonomics(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        cx.update(|cx| {
            if !cx.has_global::<lyrel_ui_base::config::Config>() {
                cx.set_global(lyrel_ui_base::config::Config::default());
            }
        });

        let state_sandbox = tempfile::tempdir().unwrap();
        let state_dir = state_sandbox.path().join("state");
        let runtime = LiveRuntime::start(&state_dir, "whole-window-host");

        // Open a real Terminal on live lyrel-runtime + lyrel-holder.
        let mut client = PushClient::connect(&state_dir).unwrap();
        let term = match client
            .request(ClientRequest::Open(Launch {
                argv: if cfg!(windows) {
                    vec![
                        "cmd.exe".into(),
                        "/c".into(),
                        "echo lyrel-runtime-ok".into(),
                    ]
                } else {
                    vec![
                        "/bin/sh".into(),
                        "-c".into(),
                        "echo lyrel-runtime-ok".into(),
                    ]
                },
                cwd: None,
                size: Size { cols: 80, rows: 24 },
            }))
            .unwrap()
        {
            lyrel_wire::terminal::ClientResponse::Opened(t) => t,
            other => panic!("expected Opened, got {other:?}"),
        };

        let workspace_id = Uuid::new_v4();
        let term_block_id = Uuid::new_v4();
        let code_block_id = Uuid::new_v4();
        let diff_block_id = Uuid::new_v4();
        let plugin_block_id = Uuid::new_v4();

        let win_a = cx.add_window(|_window, _cx| {
            RoamingWorkspace::new(
                workspace_id,
                "whole-window-host".into(),
                Some(state_dir.clone()),
                Route::Local,
                14.0,
            )
        });
        let win_b = cx.add_window(|_window, _cx| {
            RoamingWorkspace::new(
                workspace_id,
                "whole-window-host".into(),
                Some(state_dir.clone()),
                Route::Local,
                14.0,
            )
        });

        // Window A mounts Terminal + Code + staged Diff + Plugin on the real runtime.
        let mut code = CodeBlock::new(Some("/repo/src/main.rs".into()));
        code.host_id = Some("whole-window-host".into());
        let mut diff = DiffBlock::new("/repo/src/main.rs");
        diff.host_id = Some("whole-window-host".into());
        diff.staged = true;
        let plugin = PluginBlock::new(
            "ci-plugin",
            "status",
            "Build",
            vec![json!({
                "id": "btn-go",
                "k": "button",
                "p": { "label": "Run", "ev": "run" }
            })],
            json!({ "runs": 0 }),
        );

        win_a
            .update(cx, |this, window, cx| {
                let r1 = this
                    .submit_mutation(
                        WorkspaceMutation {
                            workspace_id,
                            op_id: Uuid::new_v4(),
                            expected_layout_rev: 0,
                            operation: WorkspaceOp::SplitBlock {
                                anchor: None,
                                new_block_id: term_block_id,
                                block: Block::Terminal { terminal: term },
                                axis: Axis::Horizontal,
                                first: false,
                            },
                        },
                        window,
                        cx,
                    )
                    .unwrap();
                assert_eq!(r1.outcome, ReceiptOutcome::Applied);

                for (rev, id, blk) in [
                    (1, code_block_id, Block::Code(code.clone())),
                    (2, diff_block_id, Block::Diff(diff.clone())),
                    (3, plugin_block_id, Block::Plugin(plugin.clone())),
                ] {
                    let r = this
                        .submit_mutation(
                            WorkspaceMutation {
                                workspace_id,
                                op_id: Uuid::new_v4(),
                                expected_layout_rev: rev,
                                operation: WorkspaceOp::SplitBlock {
                                    anchor: Some(term_block_id),
                                    new_block_id: id,
                                    block: blk,
                                    axis: Axis::Horizontal,
                                    first: false,
                                },
                            },
                            window,
                            cx,
                        )
                        .unwrap();
                    assert_eq!(r.outcome, ReceiptOutcome::Applied);
                }
            })
            .unwrap();

        // Window B reconciles authoritative snapshot and holds a local draft + focus on Code.
        let snap = client.workspace_snapshot(workspace_id).unwrap();
        assert_eq!(snap.layout_rev, 4);
        win_b
            .update(cx, |this, window, cx| {
                this.apply_remote_layout(snap, window, cx);
                this.local_mut().focused_block = Some(code_block_id);
                this.local_mut().set_draft(
                    Some("whole-window-host".into()),
                    "/repo/src/main.rs",
                    "fn main() { /* unsaved */ }",
                    true,
                );
            })
            .unwrap();

        // Window A triggers a Plugin button event with op_id idempotency on real runtime.
        let button_op = Uuid::new_v4();
        win_a
            .update(cx, |this, window, cx| {
                let receipt = this
                    .handle_plugin_button_event(
                        plugin_block_id,
                        json!({ "ev": "run", "id": "btn-go" }),
                        button_op,
                        window,
                        cx,
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(receipt.outcome, ReceiptOutcome::Applied);
            })
            .unwrap();

        // Window A closes the staged Diff block; Window B reconciles and retains Code + draft!
        win_a
            .update(cx, |this, window, cx| {
                let rev = this.layout().layout_rev;
                let r = this
                    .submit_mutation(
                        WorkspaceMutation {
                            workspace_id,
                            op_id: Uuid::new_v4(),
                            expected_layout_rev: rev,
                            operation: WorkspaceOp::CloseBlockLeaf {
                                block_id: diff_block_id,
                            },
                        },
                        window,
                        cx,
                    )
                    .unwrap();
                assert_eq!(r.outcome, ReceiptOutcome::Applied);
            })
            .unwrap();

        let final_snap = client.workspace_snapshot(workspace_id).unwrap();
        win_b
            .update(cx, |this, window, cx| {
                this.apply_remote_layout(final_snap, window, cx);
            })
            .unwrap();

        win_b
            .read_with(cx, |this, _| {
                assert!(!this.views().contains_key(&diff_block_id));
                assert!(matches!(
                    this.views().get(&code_block_id),
                    Some(BlockView::Code { .. })
                ));
                assert!(matches!(
                    this.views().get(&plugin_block_id),
                    Some(BlockView::Plugin { block }) if block.payload["last_event"]["ev"] == "run"
                ));
                assert_eq!(this.local().focused_block, Some(code_block_id));
                assert!(
                    this.local()
                        .has_dirty_draft(Some("whole-window-host"), "/repo/src/main.rs")
                );
            })
            .unwrap();

        // Verify pure lyrel-terminal UI ergonomics (boxdraw, CJK smart_select, prompt_completion).
        let inks = lyrel_terminal::boxdraw::glyph(
            '─',
            Bounds::new(point(px(0.), px(0.)), size(px(10.), px(20.))),
            2.0,
        );
        assert!(inks.is_some());
        let line = "测试智能分词功能";
        let (s, e) = lyrel_terminal::smart_select::smart_word_range(line, 0).unwrap();
        assert!(!line[s..e].is_empty());
        assert_eq!(
            lyrel_terminal::prompt_completion::ghost_completion("git st", &["git status"]),
            Some("atus".into())
        );

        drop(client);
        runtime.shutdown(&state_dir);
    }
}
