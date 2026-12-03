//! Priority-isolated outbound frame sink for control vs bulk traffic (#550).
//!
//! Control replies and events enter a high-priority queue that always drains
//! ahead of bulk payload frames (`ReadChunk`, `ReadFile`, `GitBlob`,
//! `GitChunk`). The bulk queue is bounded by bytes and frame count so slow
//! links apply backpressure to bulk workers without delaying control queries.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use crate::daemon::control::ControlServerMsg;

/// Maximum queued outbound bulk bytes before bulk senders block on backpressure.
pub(super) const MAX_BULK_OUTBOUND_BYTES: usize = 8 * 1024 * 1024;

/// Maximum queued outbound bulk frames before bulk senders block on backpressure.
pub(super) const MAX_BULK_OUTBOUND_FRAMES: usize = 32;

/// Observed queue peaks and latency statistics for diagnostics and regression
/// measurements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SinkMetrics {
    pub control_queue_peak: usize,
    pub bulk_queue_peak: usize,
    pub control_frames_sent: u64,
    pub bulk_frames_sent: u64,
    pub max_control_wait_us: u64,
}

struct SyncWaiter {
    result: Mutex<Option<io::Result<()>>>,
    done: Condvar,
}

impl SyncWaiter {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(None),
            done: Condvar::new(),
        })
    }

    fn complete(&self, res: io::Result<()>) {
        let mut slot = self.result.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(res);
        self.done.notify_all();
    }

    fn wait(&self) -> io::Result<()> {
        let mut slot = self.result.lock().unwrap_or_else(|e| e.into_inner());
        while slot.is_none() {
            slot = self.done.wait(slot).unwrap_or_else(|e| e.into_inner());
        }
        slot.take().unwrap()
    }
}

struct QueuedFrame {
    kind: u8,
    payload: Vec<u8>,
    enqueued_at: Instant,
    waiter: Option<Arc<SyncWaiter>>,
}

struct SinkState {
    control_queue: VecDeque<QueuedFrame>,
    bulk_queue: VecDeque<QueuedFrame>,
    bulk_queued_bytes: usize,
    closed: bool,
    metrics: SinkMetrics,
}

struct SinkInner {
    state: Mutex<SinkState>,
    wake: Condvar,
    bulk_space: Condvar,
}

pub(super) struct Sink {
    inner: Arc<SinkInner>,
}

impl Sink {
    pub(super) fn new<W: Write + Send + 'static>(w: W) -> Sink {
        let inner = Arc::new(SinkInner {
            state: Mutex::new(SinkState {
                control_queue: VecDeque::new(),
                bulk_queue: VecDeque::new(),
                bulk_queued_bytes: 0,
                closed: false,
                metrics: SinkMetrics::default(),
            }),
            wake: Condvar::new(),
            bulk_space: Condvar::new(),
        });
        let writer_inner = Arc::clone(&inner);
        let spawned = std::thread::Builder::new()
            .name("lyrel-control-sink".into())
            .spawn(move || writer_loop(Box::new(w), writer_inner));
        if let Err(e) = spawned {
            log::warn!("could not start control sink writer thread: {e}");
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.closed = true;
        }
        Sink { inner }
    }

    pub(super) fn send(&self, msg: &ControlServerMsg) -> io::Result<()> {
        let (k, payload) = msg.to_frame()?;
        self.send_frame(k, &payload)
    }

    /// Send a control message and block until the writer thread has flushed it
    /// to the underlying stream. Used before immediate connection shutdowns
    /// (handshake mismatch, workspace preemption) so the peer never misses the
    /// final frame.
    pub(super) fn send_sync(&self, msg: &ControlServerMsg) -> io::Result<()> {
        let (k, payload) = msg.to_frame()?;
        let waiter = SyncWaiter::new();
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed {
                return Err(closed_error());
            }
            st.control_queue.push_back(QueuedFrame {
                kind: k,
                payload,
                enqueued_at: Instant::now(),
                waiter: Some(Arc::clone(&waiter)),
            });
            st.metrics.control_queue_peak =
                st.metrics.control_queue_peak.max(st.control_queue.len());
        }
        self.inner.wake.notify_one();
        waiter.wait()
    }

    pub(super) fn send_frame(&self, k: u8, payload: &[u8]) -> io::Result<()> {
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed {
                return Err(closed_error());
            }
            st.control_queue.push_back(QueuedFrame {
                kind: k,
                payload: payload.to_vec(),
                enqueued_at: Instant::now(),
                waiter: None,
            });
            st.metrics.control_queue_peak =
                st.metrics.control_queue_peak.max(st.control_queue.len());
        }
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Enqueue a bulk payload frame into the isolated bounded bulk queue,
    /// blocking the caller when the bulk queue is full (backpressure).
    pub(super) fn send_bulk_frame(&self, k: u8, payload: &[u8]) -> io::Result<()> {
        let len = payload.len();
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            while !st.closed
                && (st.bulk_queue.len() >= MAX_BULK_OUTBOUND_FRAMES
                    || (!st.bulk_queue.is_empty()
                        && st.bulk_queued_bytes.saturating_add(len) > MAX_BULK_OUTBOUND_BYTES))
            {
                st = self
                    .inner
                    .bulk_space
                    .wait(st)
                    .unwrap_or_else(|e| e.into_inner());
            }
            if st.closed {
                return Err(closed_error());
            }
            st.bulk_queued_bytes = st.bulk_queued_bytes.saturating_add(len);
            st.bulk_queue.push_back(QueuedFrame {
                kind: k,
                payload: payload.to_vec(),
                enqueued_at: Instant::now(),
                waiter: None,
            });
            st.metrics.bulk_queue_peak = st.metrics.bulk_queue_peak.max(st.bulk_queue.len());
        }
        self.inner.wake.notify_one();
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn metrics(&self) -> SinkMetrics {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .metrics
    }

    pub(super) fn retire(&self) {
        let dropped: Vec<Arc<SyncWaiter>> = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.closed = true;
            let mut waiters = Vec::new();
            for frame in st.control_queue.drain(..) {
                if let Some(w) = frame.waiter {
                    waiters.push(w);
                }
            }
            for frame in st.bulk_queue.drain(..) {
                if let Some(w) = frame.waiter {
                    waiters.push(w);
                }
            }
            st.bulk_queued_bytes = 0;
            waiters
        };
        for waiter in dropped {
            waiter.complete(Err(closed_error()));
        }
        self.inner.wake.notify_all();
        self.inner.bulk_space.notify_all();
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.retire();
    }
}

fn closed_error() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "control connection is closed")
}

fn writer_loop(mut w: Box<dyn Write + Send>, inner: Arc<SinkInner>) {
    loop {
        let (frame, is_control) = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(frame) = st.control_queue.pop_front() {
                    let wait_us = frame.enqueued_at.elapsed().as_micros() as u64;
                    st.metrics.max_control_wait_us = st.metrics.max_control_wait_us.max(wait_us);
                    st.metrics.control_frames_sent += 1;
                    break (frame, true);
                }
                if let Some(frame) = st.bulk_queue.pop_front() {
                    st.bulk_queued_bytes = st.bulk_queued_bytes.saturating_sub(frame.payload.len());
                    st.metrics.bulk_frames_sent += 1;
                    inner.bulk_space.notify_one();
                    break (frame, false);
                }
                if st.closed {
                    return;
                }
                st = inner.wake.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };

        let write_result = crate::daemon::protocol::write_frame(&mut w, frame.kind, &frame.payload)
            .and_then(|()| w.flush());

        match write_result {
            Ok(()) => {
                if let Some(waiter) = frame.waiter {
                    waiter.complete(Ok(()));
                }
            }
            Err(err) => {
                let kind = err.kind();
                let msg = err.to_string();
                if let Some(waiter) = frame.waiter {
                    waiter.complete(Err(err));
                }
                let _ = is_control;
                let dropped: Vec<Arc<SyncWaiter>> = {
                    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.closed = true;
                    let mut waiters = Vec::new();
                    for f in st.control_queue.drain(..) {
                        if let Some(w) = f.waiter {
                            waiters.push(w);
                        }
                    }
                    for f in st.bulk_queue.drain(..) {
                        if let Some(w) = f.waiter {
                            waiters.push(w);
                        }
                    }
                    st.bulk_queued_bytes = 0;
                    waiters
                };
                for waiter in dropped {
                    waiter.complete(Err(io::Error::new(kind, msg.clone())));
                }
                inner.bulk_space.notify_all();
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::protocol::read_frame;
    use std::io::Cursor;
    use std::sync::mpsc;

    struct RecordingWriter {
        gate: Option<mpsc::Receiver<()>>,
        out: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for RecordingWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if let Some(gate) = self.gate.take() {
                let _ = gate.recv();
            }
            self.out.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn control_frames_preempt_queued_bulk_frames() {
        let (release_tx, release_rx) = mpsc::channel();
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = Sink::new(RecordingWriter {
            gate: Some(release_rx),
            out: Arc::clone(&bytes),
        });

        // First bulk frame enters the writer and blocks on `gate`.
        sink.send_bulk_frame(1, b"bulk-0").unwrap();
        // Give the writer thread a moment to pop `bulk-0` and block on `gate`.
        std::thread::sleep(std::time::Duration::from_millis(20));

        // Queue more bulk frames, then a control frame.
        sink.send_bulk_frame(2, b"bulk-1").unwrap();
        sink.send_bulk_frame(3, b"bulk-2").unwrap();
        sink.send_frame(99, b"control-urgent").unwrap();

        // Release the writer and wait until all 4 frames are flushed.
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        while sink.metrics().control_frames_sent < 1 || sink.metrics().bulk_frames_sent < 3 {
            assert!(Instant::now() < deadline, "timed out waiting for sink");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        sink.retire();

        let buf = bytes.lock().unwrap().clone();
        let mut cursor = Cursor::new(buf);
        let f0 = read_frame(&mut cursor).unwrap();
        let f1 = read_frame(&mut cursor).unwrap();
        let f2 = read_frame(&mut cursor).unwrap();
        let f3 = read_frame(&mut cursor).unwrap();
        assert_eq!(f0, (1, b"bulk-0".to_vec()));
        assert_eq!(f1, (99, b"control-urgent".to_vec()));
        assert_eq!(f2, (2, b"bulk-1".to_vec()));
        assert_eq!(f3, (3, b"bulk-2".to_vec()));
    }
}
