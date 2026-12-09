use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use lyrel_client::PushClient;
use lyrel_host::{DocumentVersion, DocumentWrite, HostId, WriteBaseline, local::LocalHost};
use lyrel_wire::file::{Baseline, Host, Reply, Target, Version};
use lyrel_wire::push::{BULK_WINDOW, FRAGMENT_BYTES, RUNTIME_STAGING_BYTES};
use lyrel_wire::terminal::{ClientRequest, Launch, ManagedSsh, Row, Terminal};
use serde::Deserialize;
use uuid::Uuid;

use super::document::{Save, SaveOutcome, document_writer, register_document_route};
use super::{Command, INITIAL_SIZE, Route, TerminalView};

#[derive(Deserialize)]
struct Fixture {
    local_runtime: PathBuf,
    managed: ManagedSsh,
    job: String,
    draft: PathBuf,
    target_dir: String,
}

#[derive(Default)]
pub(super) struct PaintLog {
    pending: BTreeMap<u32, Instant>,
    echo_ms: Vec<f64>,
    versions: BTreeSet<u64>,
    last_rows: Vec<String>,
}

impl PaintLog {
    pub(super) fn paint(&mut self, rows: &[Row]) {
        let now = Instant::now();
        self.last_rows.clear();
        for row in rows.iter().take(3) {
            let text: String = row
                .runs
                .iter()
                .flat_map(|run| run.cells.iter())
                .map(String::as_str)
                .collect();
            if let Some(tick) = text
                .strip_prefix("FRAME:")
                .and_then(|v| v.trim_end_matches([' ', '\0']).parse().ok())
            {
                self.versions.insert(tick);
            }
            if let Some(echo) = text
                .strip_prefix("ECHO:")
                .and_then(|v| v.trim_end_matches([' ', '\0']).parse::<u32>().ok())
                && let Some(sent) = self.pending.remove(&echo)
            {
                self.echo_ms
                    .push(now.duration_since(sent).as_secs_f64() * 1000.0);
            }
            self.last_rows.push(text);
        }
    }
}

pub(crate) fn run() -> Result<()> {
    let manifest = std::env::args_os()
        .nth(1)
        .context("pass the isolated SSH gate fixture manifest")?;
    let fixture: Fixture = serde_json::from_reader(File::open(manifest)?)?;
    ensure!(
        ["127.0.0.1", "localhost"].contains(&fixture.managed.host.host.as_str()),
        "use a loopback SSH fixture"
    );
    ensure!(
        fixture.target_dir.starts_with("/home/fixture/"),
        "use a dedicated fixture directory"
    );
    let candidate = Version::of(&std::fs::read(&fixture.draft)?);
    ensure!(
        candidate.len == 4 * 1024 * 1024,
        "workload needs one 4 MiB binary file"
    );
    println!(
        "fragment={FRAGMENT_BYTES} connection_bulk_window={BULK_WINDOW} runtime_staging_budget={RUNTIME_STAGING_BYTES}"
    );
    let result = Arc::new(Mutex::new(None));
    let report = result.clone();
    gpui_kit::platform::application()
        .with_assets(crate::ui::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(lyrel_ui_base::config::Config::default());
            crate::register_bundled_fonts(cx);
            lyrel_ui_base::presets::load_registry(cx);
            crate::ui::theme::apply_theme(None, cx);
            let open = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(760.), px(400.)),
                    ))),
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_window_title("Lyrel #610 transport gate");
                    let config = Route::Fixture {
                        runtime: fixture.local_runtime.clone(),
                        managed: fixture.managed.clone(),
                    };
                    let launch = Launch {
                        argv: vec!["/usr/bin/python3".into(), fixture.job.clone()],
                        cwd: None,
                        size: INITIAL_SIZE,
                    };
                    let log = Arc::new(Mutex::new(PaintLog::default()));
                    let view = cx.new(|cx| {
                        let mut view = TerminalView::new(config, Ok(launch), None, 14., window, cx);
                        view.gate = Some(log.clone());
                        view
                    });
                    register_document_route(fixture_host(), &view, window, cx);
                    view.update(cx, |_, cx| {
                        cx.spawn_in(window, async move |view, cx| {
                            let outcome = measure(view, cx, fixture, candidate, log).await;
                            *report.lock().unwrap() = Some(outcome);
                            let _ = cx.update(|_, cx| cx.quit());
                        })
                        .detach();
                    });
                    cx.new(|cx| gpui_kit::component::Root::new(view, window, cx))
                },
            );
            cx.spawn(async move |cx| {
                if let Err(error) = open.await {
                    eprintln!("{error:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
    result
        .lock()
        .unwrap()
        .take()
        .context("native window closed before gate completed")?
}

async fn measure(
    view: gpui_kit::WeakEntity<TerminalView>,
    cx: &mut gpui_kit::AsyncWindowContext,
    fixture: Fixture,
    candidate: Version,
    log: Arc<Mutex<PaintLog>>,
) -> Result<()> {
    let timer = cx.background_executor().clone();
    let deadline = Instant::now() + Duration::from_secs(8);
    let terminal = loop {
        if let Some(terminal) = view.update_in(cx, |view, _, _| {
            view.identity().filter(|_| view.controller())
        })? {
            break terminal;
        }
        ensure!(Instant::now() < deadline, "controller did not attach");
        timer.timer(Duration::from_millis(20)).await;
    };
    let observer = observer(
        fixture.local_runtime.clone(),
        fixture.managed.clone(),
        terminal,
    );
    observer.ready.recv().await??;
    timer.timer(Duration::from_millis(400)).await;
    let mut peaks = 0;
    let mut sequence = 0u32;
    let mut summary = Vec::new();
    for loaded in [false, true] {
        *log.lock().unwrap() = PaintLog::default();
        let mut active = Duration::ZERO;
        let mut paints = 0;
        for cycle in 0..6 {
            let id = Uuid::new_v4();
            let path = format!("{}/save-{id}.bin", fixture.target_dir);
            let begin = Instant::now();
            let first = log.lock().unwrap().versions.len();
            let saving = if loaded {
                let target = Target {
                    host: Host::Runtime,
                    path: path.clone(),
                };
                let source = File::open(&fixture.draft)?;
                Some(view.update_in(cx, |view, _, _| {
                    Save::submit(
                        &view.commands,
                        id,
                        target,
                        Baseline::Missing,
                        candidate,
                        source,
                    )
                })??)
            } else {
                None
            };
            let mut next = begin;
            loop {
                let now = Instant::now();
                if let Some(saving) = &saving
                    && let Ok(outcome) = saving.try_recv()
                {
                    let receipt = match outcome {
                        SaveOutcome::Finished(receipt) => receipt,
                        SaveOutcome::Rejected(error) => anyhow::bail!("{error}"),
                        SaveOutcome::Unconfirmed(error) => return Err(error),
                    };
                    ensure!(
                        receipt.reply == Reply::Saved(candidate),
                        "save receipt did not match candidate"
                    );
                    peaks = peaks.max(receipt.peak_in_flight);
                    break;
                }
                if !loaded && now.duration_since(begin) >= Duration::from_millis(1500) {
                    break;
                }
                ensure!(
                    now.duration_since(begin) < Duration::from_secs(6),
                    "save did not complete"
                );
                if now >= next {
                    sequence += 1;
                    log.lock().unwrap().pending.insert(sequence, now);
                    ensure!(
                        view.update_in(cx, |view, _, cx| view
                            .send(Command::Input(format!("{sequence}\n").into_bytes()), cx))?,
                        "input rejected"
                    );
                    next += Duration::from_millis(100);
                }
                timer.timer(Duration::from_millis(8)).await;
            }
            active += begin.elapsed();
            paints += log.lock().unwrap().versions.len() - first;
            if loaded {
                println!(
                    "save_cycle={cycle} path={path} bytes={} sha256={}",
                    candidate.len,
                    candidate
                        .sha256
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                );
            }
            timer.timer(Duration::from_millis(180)).await;
        }
        let log = log.lock().unwrap();
        ensure!(
            log.pending.is_empty(),
            "{} echoes were not painted; counted {paints} foreground versions; last painted rows: {:?}",
            log.pending.len(),
            log.last_rows
        );
        let mut samples = log.echo_ms.clone();
        ensure!(samples.len() >= 40, "too few painted echoes");
        samples.sort_by(f64::total_cmp);
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
        let fps = paints as f64 / active.as_secs_f64();
        println!(
            "loaded={loaded} echo_samples={} p95_ms={p95:.3} active_s={:.3} painted_versions={paints} fps={fps:.3}",
            samples.len(),
            active.as_secs_f64()
        );
        summary.push((p95, fps));
    }
    let increase = summary[1].0 - summary[0].0;
    println!("p95_increase_ms={increase:.3} connection_bulk_peak={peaks}");
    ensure!(
        observer.active.load(std::sync::atomic::Ordering::Acquire),
        "observer disconnected"
    );
    ensure!(
        peaks > 0 && peaks <= BULK_WINDOW,
        "bulk queue exceeded its budget"
    );
    ensure!(
        increase <= 10.0 && summary[1].1 >= 40.0,
        "network release thresholds were not met"
    );
    let writer = cx
        .update(|window, cx| document_writer(fixture_host(), window, cx))?
        .context("No managed editor write route for the attached terminal")?;
    let path = PathBuf::from(format!("{}/editor.bin", fixture.target_dir));
    let draft = fixture.draft;
    timer
        .spawn(smol::unblock(move || -> Result<()> {
            let host = LocalHost::new();
            let bytes = std::fs::read(&draft)?;
            let expected = DocumentVersion::from_digest(candidate.len, candidate.sha256);
            let saved = writer(host.as_ref(), &path, bytes, WriteBaseline::Missing)?;
            ensure!(matches!(saved, DocumentWrite::Saved { version, .. } if version == expected));
            let conflict = writer(
                host.as_ref(),
                &path,
                b"would overwrite".to_vec(),
                WriteBaseline::Missing,
            )?;
            ensure!(matches!(conflict, DocumentWrite::Conflict { .. }));
            println!("managed_editor_route=conditional-save-and-conflict");
            Ok(())
        }))
        .await?;
    Ok(())
}

fn fixture_host() -> HostId {
    HostId::from_connection_key("next-transport-gate:loopback-fixture")
}

struct Observer {
    ready: smol::channel::Receiver<Result<()>>,
    active: Arc<std::sync::atomic::AtomicBool>,
    _stop: smol::channel::Sender<()>,
}

fn observer(runtime: PathBuf, fixture: ManagedSsh, terminal: Terminal) -> Observer {
    let (ready_tx, ready) = smol::channel::bounded(1);
    let (stop, closed) = smol::channel::bounded::<()>(1);
    let active = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let live = active.clone();
    std::thread::spawn(move || {
        let result = (|| -> Result<()> {
            let mut connection =
                PushClient::prefer_managed(&runtime, &fixture)?.context("fixture lacks v2")?;
            connection.attach(terminal, INITIAL_SIZE, None)?;
            live.store(true, std::sync::atomic::Ordering::Release);
            let _ = ready_tx.send_blocking(Ok(()));
            while !closed.is_closed() {
                if let Some(lyrel_client::PushNotice::Event(event)) =
                    connection.next(Duration::from_millis(40))?
                {
                    connection.acknowledge_event(event.cursor)?;
                }
            }
            let _ = connection.request(ClientRequest::List);
            Ok(())
        })();
        live.store(false, std::sync::atomic::Ordering::Release);
        if let Err(error) = result {
            let _ = ready_tx.try_send(Err(error));
        }
    });
    Observer {
        ready,
        active,
        _stop: stop,
    }
}
