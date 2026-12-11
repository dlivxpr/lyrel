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
        "blob-images" => run_blob_images(&out_path),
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

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

/// Encodes an uncompressed zlib/deflate RGBA PNG without external crates so
/// multi-fragment (>64 KiB) BULK image transfers are exercised end-to-end.
fn encode_stored_png(width: u32, height: u32) -> Vec<u8> {
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);

    let mut raw = Vec::with_capacity((width * 4 + 1) as usize * height as usize);
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            raw.extend_from_slice(&[
                (x * 255 / width.max(1)) as u8,
                (y * 255 / height.max(1)) as u8,
                128,
                255,
            ]);
        }
    }
    let mut zlib = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65_535).peekable();
    while let Some(chunk) = chunks.next() {
        let last = chunks.peek().is_none();
        zlib.push(u8::from(last));
        zlib.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in &raw {
        a = (a + byte as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(png_chunk(b"IHDR", &ihdr));
    png.extend(png_chunk(b"IDAT", &zlib));
    png.extend(png_chunk(b"IEND", &[]));
    png
}

/// #665 fixture: uploads PNG, JPEG, WebP, SVG, large (>64 KiB) PNG, and corrupt
/// PNG blobs, then renders `image` nodes referencing them via `blob` and
/// `src: "blob:<sha256>"` until the test triggers a `keep: false` close.
fn run_blob_images(out_path: &PathBuf) {
    const PNG_2X2: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x06, 0x00, 0x00, 0x00, 0x72,
        0xb6, 0x0d, 0x24, 0x00, 0x00, 0x00, 0x1d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x01, 0x01, 0x12,
        0x00, 0xed, 0xff, 0x00, 0xff, 0x00, 0x00, 0xff, 0x00, 0xff, 0x00, 0xff, 0x00, 0x00, 0x00,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x49, 0xc8, 0x09, 0xf7, 0xad, 0xab, 0x56, 0x1b, 0x00,
        0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    const JPEG_2X2: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x02, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x02, 0x00, 0x02, 0x03,
        0x01, 0x11, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x08,
        0x06, 0x06, 0x07, 0x06, 0x05, 0x08, 0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0a, 0x0c, 0x14,
        0x0d, 0x0c, 0x0b, 0x0b, 0x0c, 0x19, 0x12, 0x13, 0x0f, 0x14, 0x1d, 0x1a, 0x1f, 0x1e, 0x1d,
        0x1a, 0x1c, 0x1c, 0x20, 0x24, 0x2e, 0x27, 0x20, 0x22, 0x2c, 0x23, 0x1c, 0x1c, 0x28, 0x37,
        0x29, 0x2c, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1f, 0x27, 0x39, 0x3d, 0x38, 0x32, 0x3c, 0x2e,
        0x33, 0x34, 0x32, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x09, 0x09, 0x09, 0x0c, 0x0b, 0x0c, 0x18,
        0x0d, 0x0d, 0x18, 0x32, 0x21, 0x1c, 0x21, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
        0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
        0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
        0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0xff, 0xc4, 0x00,
        0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b,
        0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05,
        0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
        0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08,
        0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a,
        0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37,
        0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56,
        0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75,
        0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93,
        0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9,
        0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6,
        0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
        0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7,
        0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
        0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00, 0x02, 0x01, 0x02,
        0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00, 0x01, 0x02,
        0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22,
        0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15,
        0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
        0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47,
        0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66,
        0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84,
        0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a,
        0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
        0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4,
        0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea,
        0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01,
        0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xf5, 0x8f, 0x07, 0xe9, 0x7a, 0x7c, 0xde,
        0x09, 0xd0, 0x65, 0x96, 0xc6, 0xd5, 0xe4, 0x7d, 0x3a, 0xdd, 0x99, 0xda, 0x15, 0x25, 0x89,
        0x8d, 0x72, 0x49, 0xc7, 0x26, 0xb4, 0xcc, 0xb0, 0x18, 0x58, 0xe3, 0x6b, 0x25, 0x4a, 0x29,
        0x29, 0x4b, 0xa2, 0xee, 0xfc, 0x8e, 0x49, 0x60, 0xf0, 0xf5, 0x9b, 0xa9, 0x52, 0x9c, 0x65,
        0x29, 0x6a, 0xdb, 0x49, 0xb6, 0xde, 0xed, 0xbe, 0xad, 0xf5, 0x67, 0xff, 0xd9,
    ];
    const WEBP_2X2: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x98, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x4c, 0x8c, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x40, 0x00, 0x10, 0xcd, 0x55, 0x20, 0x22, 0x02,
        0x1e, 0x48, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x0f, 0x44,
        0x02, 0x00, 0x00, 0x00, 0x00, 0xe0, 0xfc, 0x3d, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xe4, 0x81, 0x48, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x9c, 0xff, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x80, 0x22, 0xe9, 0x0b, 0x00,
    ];
    const SVG_ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="16" viewBox="0 0 24 16"><rect width="24" height="16" rx="3" fill="#3366ff"/></svg>"##;
    const CORRUPT_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRtruncated";

    let opts = Options::new()
        .app("tern-blob-images")
        .timeout(Duration::from_secs(3));
    let Some(mut session) = Session::<Msg>::connect(opts).expect("connect") else {
        write_result(out_path, &json!({ "connected": false }));
        return;
    };

    let png_id = session
        .blob(PNG_2X2.to_vec(), Some("image/png"))
        .expect("send png");
    let jpeg_id = session
        .blob(JPEG_2X2.to_vec(), Some("image/jpeg"))
        .expect("send jpeg");
    let webp_id = session
        .blob(WEBP_2X2.to_vec(), Some("image/webp"))
        .expect("send webp");
    let svg_id = session
        .blob(SVG_ICON.to_vec(), Some("image/svg+xml"))
        .expect("send svg");
    let large_png_id = session
        .blob(encode_stored_png(160, 160), Some("image/png"))
        .expect("send large png");
    let corrupt_id = session
        .blob(CORRUPT_PNG.to_vec(), Some("image/png"))
        .expect("send corrupt png");

    let sf = session
        .open(
            SurfaceOptions::new(Mode::Flow)
                .id("blob-gallery")
                .title("Blob Gallery"),
        )
        .expect("open blob-gallery");
    let doc = ui::col()
        .child(ui::image().blob(png_id.clone()).alt("PNG pixel"))
        .child(
            ui::image()
                .prop("src", format!("blob:{jpeg_id}"))
                .alt("JPEG pixel"),
        )
        .child(ui::image().blob(webp_id.clone()).alt("WebP pixel"))
        .child(
            ui::image()
                .prop("src", format!("blob:{svg_id}"))
                .alt("SVG icon"),
        )
        .child(ui::image().blob(large_png_id.clone()).alt("Large PNG"))
        .child(ui::image().blob(corrupt_id.clone()).alt("Corrupt image"))
        .child(ui::image().blob("f".repeat(64)).alt("Missing image"))
        .child(ui::image().builtin("omp").alt("omp logo"));
    session.render(sf, doc).expect("render blob-gallery");

    write_result(
        out_path,
        &json!({
            "connected": true,
            "png_id": png_id,
            "jpeg_id": jpeg_id,
            "webp_id": webp_id,
            "svg_id": svg_id,
            "large_png_id": large_png_id,
            "corrupt_id": corrupt_id,
        }),
    );

    let close_trigger = out_path
        .with_extension("close")
        .to_string_lossy()
        .into_owned();
    wait_for_trigger(Some(&close_trigger));
    let _ = session.close_surface(sf, false);
    std::thread::sleep(Duration::from_millis(300));
}
