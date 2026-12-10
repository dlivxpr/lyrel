//! Unmodified upstream `tern-sdk` (v0.2.0, MIT) integration fixture binary.
//!
//! Run inside a real `lyrel-holder` PTY under `lyrel-runtime` to verify:
//! - `hello` + `DA1` single-buffer ordering and exact pre-APC `flow` anchor
//! - Windows ConPTY `OSC 877` + C1 escaping reverse framing
//! - Non-TSP ANSI fallback when `DA1` arrives without `tsp;r`
//! - `inline`, `screen`, `flow` modes and `main`, `dock`, `layer` regions
//! - Large surface (>64 KiB) and Blob transfers
//! - `ev: ack` flow control (pause while detached/hidden, resume on re-attach)
//! - Controller-only interactive event delivery
//! - Settled `flow` surface eviction tombstone

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::json;
use tern_sdk::input::{Item, Parser};
use tern_sdk::wire::{Mode, Reply, feature};
use tern_sdk::{Input, Options, Session, SurfaceOptions, ui};

#[derive(Clone, Debug)]
enum Msg {
    Go,
}

fn write_result(path: &PathBuf, value: &serde_json::Value) {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    fs::rename(&tmp, path).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("handshake");
    let out_path = PathBuf::from(args.get(2).expect("output json path"));

    match mode {
        "handshake" => run_handshake(&out_path),
        "single-buffer" => run_single_buffer(&out_path),
        "large-snapshot" => run_large_snapshot(&out_path),
        "tombstone" => run_tombstone(&out_path),
        "ack-and-events" => run_ack_and_events(&out_path),
        "ack-pause" => run_ack_pause(&out_path),
        "patch-events" => run_patch_events(&out_path),
        "unknown-surface-recovery" => run_unknown_surface_recovery(&out_path),
        "env-events" => run_env_events(&out_path, args.get(3)),
        "burst-resync" => run_burst_resync(&out_path, args.get(3), args.get(4)),
        "burst-close-first" => {
            run_burst_close_first(&out_path, args.get(3), args.get(4), args.get(5))
        }
        other => panic!("unknown demo mode: {other}"),
    }
}

/// Waits until `trigger` appears (test-controlled), then runs `emit`.
fn wait_for_trigger(trigger: Option<&String>) {
    let Some(trigger) = trigger else {
        return;
    };
    let path = PathBuf::from(trigger);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !path.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for {trigger}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// H1 (#650) journal wrap-around fixture: phase 1 opens two flow surfaces;
/// phase 2 (after the second trigger) emits 1200 frames with a mid-burst
/// close, far beyond the runtime's 256-entry `surface_journal`.
fn run_burst_resync(out_path: &PathBuf, start: Option<&String>, burst: Option<&String>) {
    let frame = |i: usize, surface: &str, node: &str, text: &str| {
        format!(
            "\x1b_tsp;f;{{\"sf\":\"{surface}\",\"s\":{i},\"ops\":[[\"add\",\"{node}\",\"main\",null,{{\"id\":\"{node}\",\"k\":\"text\",\"p\":{{\"text\":\"{text}\"}}}}]]}}\x1b\\"
        )
    };

    wait_for_trigger(start);
    let mut phase1 = String::new();
    phase1.push_str(
        "\x1b_tsp;o;{\"id\":\"burst-b\",\"mode\":\"flow\",\"title\":\"Transient\"}\x1b\\",
    );
    phase1.push_str("\x1b_tsp;o;{\"id\":\"burst-a\",\"mode\":\"flow\",\"title\":\"Burst\"}\x1b\\");
    phase1.push_str(&frame(1, "burst-a", "a-1", "phase1-a"));
    phase1.push_str(&frame(1, "burst-b", "b-1", "phase1-b"));
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(phase1.as_bytes()).unwrap();
    stdout.flush().unwrap();

    wait_for_trigger(burst);
    let frames = 1200usize;
    let close_at = 600usize;
    let mut phase2 = String::new();
    for i in 2..=frames {
        if i == close_at {
            phase2.push_str("\x1b_tsp;x;{\"id\":\"burst-b\",\"keep\":false}\x1b\\");
        }
        phase2.push_str(&frame(
            i,
            "burst-a",
            &format!("a-{i}"),
            &format!("frame-{i:05}"),
        ));
    }
    stdout.write_all(phase2.as_bytes()).unwrap();
    stdout.flush().unwrap();
    write_result(
        out_path,
        &json!({ "emitted": true, "frames": frames, "closed": "burst-b" }),
    );
    std::thread::sleep(Duration::from_secs(3));
}

/// Review regression fixture: a surface closed by a *normal* close frame long
/// before the journal wrap-around must not be re-closed by the gap resync.
/// Phase 1 opens two flow surfaces; phase 2 closes one normally; phase 3
/// bursts the survivor far beyond the runtime's 256-entry `surface_journal`.
fn run_burst_close_first(
    out_path: &PathBuf,
    start: Option<&String>,
    close: Option<&String>,
    burst: Option<&String>,
) {
    let frame = |i: usize, surface: &str, node: &str, text: &str| {
        format!(
            "\x1b_tsp;f;{{\"sf\":\"{surface}\",\"s\":{i},\"ops\":[[\"add\",\"{node}\",\"main\",null,{{\"id\":\"{node}\",\"k\":\"text\",\"p\":{{\"text\":\"{text}\"}}}}]]}}\x1b\\"
        )
    };

    wait_for_trigger(start);
    let mut phase1 = String::new();
    phase1.push_str(
        "\x1b_tsp;o;{\"id\":\"burst-b\",\"mode\":\"flow\",\"title\":\"Transient\"}\x1b\\",
    );
    phase1.push_str("\x1b_tsp;o;{\"id\":\"burst-a\",\"mode\":\"flow\",\"title\":\"Burst\"}\x1b\\");
    phase1.push_str(&frame(1, "burst-a", "a-1", "phase1-a"));
    phase1.push_str(&frame(1, "burst-b", "b-1", "phase1-b"));
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(phase1.as_bytes()).unwrap();
    stdout.flush().unwrap();

    // Normal close, observed by the client well before the burst window.
    wait_for_trigger(close);
    stdout
        .write_all(b"\x1b_tsp;x;{\"id\":\"burst-b\",\"keep\":false}\x1b\\")
        .unwrap();
    stdout.flush().unwrap();

    wait_for_trigger(burst);
    let frames = 1200usize;
    let mut phase3 = String::new();
    for i in 2..=frames {
        phase3.push_str(&frame(
            i,
            "burst-a",
            &format!("a-{i}"),
            &format!("frame-{i:05}"),
        ));
    }
    stdout.write_all(phase3.as_bytes()).unwrap();
    stdout.flush().unwrap();
    write_result(
        out_path,
        &json!({ "emitted": true, "frames": frames, "closed_before_burst": "burst-b" }),
    );
    std::thread::sleep(Duration::from_secs(3));
}

fn run_handshake(out_path: &PathBuf) {
    let opts = Options::new()
        .app("tern-sdk-demo")
        .version("0.2.0")
        .feature(feature::SEND)
        .timeout(Duration::from_secs(3));
    match Session::<Msg>::connect(opts) {
        Ok(Some(mut session)) => {
            let caps = session.caps().clone();
            let sf = session
                .open(
                    SurfaceOptions::new(Mode::Inline)
                        .id("demo-inline")
                        .title("Demo"),
                )
                .expect("open inline");
            let doc = ui::col()
                .child(ui::text("Hello from unmodified tern-sdk"))
                .child(ui::html::button("Go").on_click(Msg::Go));
            session.render(sf, doc).expect("render inline");

            // Also upload a blob and verify `blobs` query round-trip.
            let blob_bytes = b"lyrel-tsp-blob-payload".to_vec();
            let blob_id = session
                .blob(blob_bytes, Some("text/plain"))
                .expect("send blob");
            let have = session.blobs(vec![blob_id.clone()]).unwrap_or_default();

            write_result(
                out_path,
                &json!({
                    "connected": true,
                    "term": caps.term,
                    "version": caps.version,
                    "kinds": caps.kinds,
                    "features": caps.features,
                    "has_web": caps.has_kind("web"),
                    "has_media": caps.has_kind("media"),
                    "has_ast_diff": caps.has_kind("lyrel.ast_diff"),
                    "has_markdown": caps.has_kind("lyrel.markdown"),
                    "blob_id": blob_id,
                    "blobs_have": have,
                }),
            );
            let _ = session.close();
        }
        Ok(None) => {
            println!("FALLBACK_ANSI_OK");
            write_result(
                out_path,
                &json!({
                    "connected": false,
                    "fallback": "ansi",
                }),
            );
        }
        Err(err) => {
            write_result(
                out_path,
                &json!({
                    "connected": false,
                    "error": err.to_string(),
                }),
            );
        }
    }
}

fn run_single_buffer(out_path: &PathBuf) {
    use tern_sdk::term::{Terminal as _, Tty};
    let mut tty = Tty::open().expect("open raw tty");
    // Emit preceding lines + TSP hello + anchored flow open + DA1 + trailing newlines in ONE single write.
    let payload = concat!(
        "PRE_LINE_0\r\n",
        "PRE_LINE_1\r\n",
        "PRE_LINE_2",
        "\x1b_tsp;q;{\"q\":\"hello\",\"v\":[1]}\x1b\\",
        "\x1b_tsp;o;{\"id\":\"anchored-flow\",\"mode\":\"flow\",\"title\":\"Anchored\"}\x1b\\",
        "\x1b[c",
        "\r\nPOST_LINE_1\r\nPOST_LINE_2\r\n"
    );
    tty.write(payload.as_bytes()).unwrap();

    // Parse replies from tty using tern-sdk's unmodified input parser.
    let mut parser = Parser::new();
    let mut buf = [0u8; 4096];
    let mut order: Vec<&'static str> = Vec::new();
    let mut hello_term = None::<String>;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && order.len() < 2 {
        let left = deadline.saturating_duration_since(Instant::now());
        match tty.read(&mut buf, Some(left.min(Duration::from_millis(100)))) {
            Ok(Some(n)) if n > 0 => {
                for item in parser.feed(&buf[..n]) {
                    match item {
                        Item::Reply(Reply::Hello(h)) => {
                            hello_term = Some(h.term);
                            order.push("hello");
                        }
                        Item::Da1 => {
                            order.push("da1");
                        }
                        _ => {}
                    }
                }
            }
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    write_result(
        out_path,
        &json!({
            "order": order,
            "hello_term": hello_term,
        }),
    );
}

fn run_large_snapshot(out_path: &PathBuf) {
    let opts = Options::new()
        .app("tern-large")
        .timeout(Duration::from_secs(3));
    let Some(mut session) = Session::<Msg>::connect(opts).expect("connect") else {
        write_result(out_path, &json!({ "connected": false }));
        return;
    };
    let sf = session
        .open(
            SurfaceOptions::new(Mode::Screen)
                .id("big-screen")
                .title("Big"),
        )
        .expect("open screen");
    // Build a >96 KiB surface tree (exceeds SURFACE_MAX_BYTES = 64 KiB)
    let chunk = "X".repeat(2048);
    let mut col = ui::col();
    for i in 0..50 {
        col = col.child(ui::text(format!("row-{i:02}:{chunk}")));
    }
    session.render(sf, col).expect("render large");

    // Also upload a 96 KiB Blob
    let blob_data: Vec<u8> = (0..(96 * 1024)).map(|i| (i % 251) as u8).collect();
    let blob_id = session
        .blob(blob_data, Some("application/octet-stream"))
        .expect("send large blob");

    write_result(
        out_path,
        &json!({
            "connected": true,
            "surface_id": "big-screen",
            "blob_id": blob_id,
        }),
    );
    // Keep process alive briefly so client can fetch snapshot/blob
    std::thread::sleep(Duration::from_secs(4));
    let _ = session.close();
}

fn run_tombstone(out_path: &PathBuf) {
    let mut stdout = std::io::stdout().lock();
    let big = "T".repeat(450);
    let seq = format!(
        concat!(
            "BEFORE_FLOW_1\r\n",
            "\x1b_tsp;o;{{\"id\":\"flow-1\",\"mode\":\"flow\",\"title\":\"FirstFlow\"}}\x1b\\",
            "\x1b_tsp;f;{{\"sf\":\"flow-1\",\"s\":1,\"ops\":[[\"add\",\"n1\",\"main\",null,{{\"id\":\"n1\",\"k\":\"text\",\"p\":{{\"text\":\"{big}\"}}}}]]}}\x1b\\",
            "\x1b_tsp;x;{{\"id\":\"flow-1\",\"keep\":true}}\x1b\\",
            "BETWEEN_FLOWS\r\n",
            "\x1b_tsp;o;{{\"id\":\"flow-2\",\"mode\":\"flow\",\"title\":\"SecondFlow\"}}\x1b\\",
            "\x1b_tsp;f;{{\"sf\":\"flow-2\",\"s\":1,\"ops\":[[\"add\",\"n2\",\"main\",null,{{\"id\":\"n2\",\"k\":\"text\",\"p\":{{\"text\":\"{big}\"}}}}]]}}\x1b\\",
            "\x1b_tsp;x;{{\"id\":\"flow-2\",\"keep\":true}}\x1b\\",
            "AFTER_FLOW_2\r\n"
        ),
        big = big
    );
    stdout.write_all(seq.as_bytes()).unwrap();
    stdout.flush().unwrap();
    write_result(out_path, &json!({ "emitted": true }));
    std::thread::sleep(Duration::from_secs(3));
}

fn run_ack_and_events(out_path: &PathBuf) {
    let opts = Options::new()
        .app("tern-ack")
        .timeout(Duration::from_secs(3));
    let Some(mut session) = Session::<Msg>::connect(opts).expect("connect") else {
        write_result(out_path, &json!({ "connected": false }));
        return;
    };
    let sf = session
        .open(
            SurfaceOptions::new(Mode::Inline)
                .id("ack-inline")
                .title("AckTest"),
        )
        .expect("open");
    session
        .render(sf, ui::html::button("Trigger").on_click(Msg::Go))
        .expect("render frame 1");

    let mut clicked = false;
    let mut received_c1_text = None::<String>;
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        match session.next(Some(Duration::from_millis(100))) {
            Ok(Some(Input::Msg(Msg::Go, ev))) => {
                clicked = true;
                if let Some(val) = ev.raw().get("note").and_then(|v| v.as_str()) {
                    received_c1_text = Some(val.to_owned());
                }
                break;
            }
            Ok(Some(Input::Event(tern_sdk::wire::Event::Action(a)))) if a.act == "click" => {
                clicked = true;
                if let Some(val) = a.raw.get("note").and_then(|v| v.as_str()) {
                    received_c1_text = Some(val.to_owned());
                }
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    write_result(
        out_path,
        &json!({
            "connected": true,
            "clicked": clicked,
            "received_c1_text": received_c1_text,
        }),
    );
    let _ = session.close();
}

fn run_ack_pause(out_path: &PathBuf) {
    let opts = Options::new()
        .app("tern-ack-pause")
        .timeout(Duration::from_secs(3));
    let Some(mut session) = Session::<Msg>::connect(opts).expect("connect") else {
        write_result(out_path, &json!({ "connected": false }));
        return;
    };
    let sf = session
        .open(
            SurfaceOptions::new(Mode::Inline)
                .id("pause-sf")
                .title("PauseTest"),
        )
        .expect("open");
    // Credits = 2: frames 1 and 2 send immediately; frame 3 waits for ack of frame 1/2!
    session.render(sf, ui::text("frame-1")).expect("f1");
    session.render(sf, ui::text("frame-2")).expect("f2");
    session.render(sf, ui::text("frame-3")).expect("f3");

    // Pump session.next() so incoming acks release credits and flush frame 3.
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut ack_pulled = false;
    while Instant::now() < deadline {
        let _ = session.next(Some(Duration::from_millis(50)));
        if out_path.with_extension("done").exists() {
            ack_pulled = true;
            break;
        }
    }
    write_result(
        out_path,
        &json!({
            "connected": true,
            "ack_pulled": ack_pulled,
        }),
    );
    let _ = session.close();
}

/// #661 unknown-surface recovery fixture: sends a frame to a surface the
/// terminal does not know, expects `error` with `msg == "unknown surface <sf>"`,
/// then reopens the surface and renders a recovery frame.
fn run_unknown_surface_recovery(out_path: &PathBuf) {
    use tern_sdk::term::{Terminal as _, Tty};
    let mut tty = Tty::open().expect("open raw tty");
    let payload = concat!(
        "\x1b_tsp;q;{\"q\":\"hello\",\"v\":[1]}\x1b\\",
        "\x1b_tsp;f;{\"sf\":\"lost-sf\",\"s\":1,\"ops\":[[\"add\",\"n1\",\"main\",null,{\"id\":\"n1\",\"k\":\"text\",\"p\":{\"text\":\"orphan\"}}]]}\x1b\\"
    );
    tty.write(payload.as_bytes()).unwrap();

    let mut parser = Parser::new();
    let mut buf = [0u8; 4096];
    let mut error_msg = None::<String>;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && error_msg.is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        let n = match tty.read(&mut buf, Some(left.min(Duration::from_millis(100)))) {
            Ok(Some(n)) if n > 0 => n,
            Ok(_) => continue,
            Err(_) => break,
        };
        for item in parser.feed(&buf[..n]) {
            if let Item::Event(tern_sdk::wire::Event::Error(err)) = item
                && err.sf.as_deref() == Some("lost-sf")
            {
                error_msg = Some(err.msg);
            }
        }
    }

    let mut reopened = false;
    if error_msg.as_deref() == Some("unknown surface lost-sf") {
        let reopen = concat!(
            "\x1b_tsp;o;{\"id\":\"lost-sf\",\"mode\":\"inline\",\"title\":\"Recovered\"}\x1b\\",
            "\x1b_tsp;f;{\"sf\":\"lost-sf\",\"s\":1,\"ops\":[[\"add\",\"n1\",\"main\",null,{\"id\":\"n1\",\"k\":\"text\",\"p\":{\"text\":\"recovered-after-unknown-surface\"}}]]}\x1b\\"
        );
        tty.write(reopen.as_bytes()).unwrap();
        reopened = true;
    }

    write_result(
        out_path,
        &json!({
            "error_msg": error_msg,
            "reopened": reopened,
        }),
    );
    std::thread::sleep(Duration::from_millis(500));
}

/// Controller environment fixture (#662): connects after `start` appears so the
/// test controls whether `hello` runs before or after controller environment
/// sync, then streams every `resize` / `theme` / `visible` / `ack` event as a
/// JSON line alongside the SDK's live `Capabilities`.
fn run_env_events(out_path: &PathBuf, start: Option<&String>) {
    wait_for_trigger(start);
    let opts = Options::new()
        .app("tern-env")
        .timeout(Duration::from_secs(3));
    let Some(mut session) = Session::<Msg>::connect(opts).expect("connect") else {
        write_result(out_path, &json!({ "connected": false }));
        return;
    };
    let caps = session.caps();
    let initial_cell = caps.cell.map(|c| (c.w, c.h));
    write_result(
        out_path,
        &json!({
            "connected": true,
            "initial_cell_w": initial_cell.map(|c| c.0),
            "initial_cell_h": initial_cell.map(|c| c.1),
            "initial_dark": caps.dark,
            "initial_hour12": caps.hour12,
        }),
    );

    let sf = session
        .open(
            SurfaceOptions::new(Mode::Inline)
                .id("env-sf")
                .title("Env")
                .listen(true),
        )
        .expect("open env-sf");
    // Credits = 2: frames 1 and 2 flush immediately; frame 3 waits for `ev: ack`.
    session
        .render(sf, ui::text("env-frame-1"))
        .expect("render frame 1");
    session
        .render(sf, ui::text("env-frame-2"))
        .expect("render frame 2");
    session
        .render(sf, ui::text("env-frame-3"))
        .expect("render frame 3");

    let events_path = out_path.with_extension("events.jsonl");
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&events_path)
        .expect("open events log");
    let mut sent_frame4 = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !out_path.with_extension("stop").exists() {
        if !sent_frame4 && out_path.with_extension("more").exists() {
            session
                .render(sf, ui::text("env-frame-4"))
                .expect("render frame 4");
            sent_frame4 = true;
        }
        match session.next(Some(Duration::from_millis(50))) {
            Ok(Some(Input::Event(ev))) => {
                let caps = session.caps();
                let cell = caps.cell.map(|c| (c.w, c.h));
                let line = json!({
                    "event": ev.raw(),
                    "caps_cell_w": cell.map(|c| c.0),
                    "caps_cell_h": cell.map(|c| c.1),
                    "caps_dark": caps.dark,
                    "caps_hour12": caps.hour12,
                });
                writeln!(log, "{line}").expect("write event line");
                log.flush().expect("flush event line");
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = session.close();
}

fn run_patch_events(out_path: &PathBuf) {
    use tern_sdk::term::{Terminal as _, Tty};
    let mut tty = Tty::open().expect("open raw tty");
    // Open a listening flow surface for patch approval & security tests.
    let payload = concat!(
        "\x1b_tsp;q;{\"q\":\"hello\",\"v\":[1]}\x1b\\",
        "\x1b_tsp;o;{\"id\":\"patch-sf\",\"mode\":\"flow\",\"title\":\"PatchCard\",\"listen\":true}\x1b\\",
        "\x1b_tsp;f;{\"sf\":\"patch-sf\",\"s\":1,\"ops\":[[\"add\",\"patch-1\",\"main\",null,{\"id\":\"patch-1\",\"k\":\"lyrel.ast_diff\",\"p\":{\"path\":\"demo.rs\"}}]]}\x1b\\"
    );
    tty.write(payload.as_bytes()).unwrap();

    let mut parser = Parser::new();
    let mut buf = [0u8; 4096];
    let mut events: Vec<serde_json::Value> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        let n = match tty.read(&mut buf, Some(left.min(Duration::from_millis(100)))) {
            Ok(Some(n)) if n > 0 => n,
            Ok(_) => continue,
            Err(_) => break,
        };
        let mut done = false;
        for item in parser.feed(&buf[..n]) {
            if let Item::Event(ev) = item {
                let raw = ev.raw().clone();
                let is_finish = raw.get("ev").and_then(|v| v.as_str()) == Some("action")
                    && raw.get("act").and_then(|v| v.as_str()) == Some("finish");
                events.push(serde_json::Value::Object(raw));
                if is_finish {
                    done = true;
                    break;
                }
            }
        }
        if done {
            break;
        }
    }
    write_result(
        out_path,
        &json!({
            "events": events,
        }),
    );
}
