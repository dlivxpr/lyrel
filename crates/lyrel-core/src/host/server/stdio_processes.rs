//! Per-connection controlled stdio child processes with credit-based output
//! backpressure and deterministic teardown on close or link drop (ADR-0003).

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex};

use crate::daemon::control::{
    ControlEvent, ControlServerMsg, MAX_CONCURRENT_STDIO_PROCESSES, STDIO_CHUNK_BYTES,
    STDIO_INITIAL_WINDOW_BYTES,
};
use crate::host::{Host, StdioProcessEvent, StdioProcessHandle, StdioProcessSpec, StdioStream};

use super::output::Sink;

struct WindowState {
    available: u32,
    closed: bool,
}

struct ProcessSlot {
    handle: StdioProcessHandle,
    window: (Mutex<WindowState>, Condvar),
}

impl ProcessSlot {
    fn shutdown(&self) {
        {
            let (lock, cv) = &self.window;
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            cv.notify_all();
        }
        let _ = self.handle.kill();
    }
}

#[derive(Default)]
pub(super) struct StdioProcesses {
    slots: Arc<Mutex<HashMap<u64, Arc<ProcessSlot>>>>,
}

impl StdioProcesses {
    pub(super) fn spawn(
        &self,
        host: &dyn Host,
        sink: &Arc<Sink>,
        id: u64,
        spec: StdioProcessSpec,
    ) -> io::Result<(u64, Option<u32>)> {
        {
            let slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            if slots.contains_key(&id) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("stdio process id {id} is already active"),
                ));
            }
            if slots.len() >= MAX_CONCURRENT_STDIO_PROCESSES {
                return Err(io::Error::other(format!(
                    "the control server already holds {MAX_CONCURRENT_STDIO_PROCESSES} stdio processes"
                )));
            }
        }

        let handle = host.spawn_stdio(spec)?;
        let pid = handle.pid();

        let slot = Arc::new(ProcessSlot {
            handle,
            window: (
                Mutex::new(WindowState {
                    available: STDIO_INITIAL_WINDOW_BYTES,
                    closed: false,
                }),
                Condvar::new(),
            ),
        });

        {
            let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            if slots.contains_key(&id) {
                drop(slots);
                slot.shutdown();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("stdio process id {id} is already active"),
                ));
            }
            if slots.len() >= MAX_CONCURRENT_STDIO_PROCESSES {
                drop(slots);
                slot.shutdown();
                return Err(io::Error::other(format!(
                    "the control server already holds {MAX_CONCURRENT_STDIO_PROCESSES} stdio processes"
                )));
            }
            slots.insert(id, Arc::clone(&slot));
        }

        let pump_slot = Arc::clone(&slot);
        let pump_sink = Arc::clone(sink);
        let pump_table = Arc::clone(&self.slots);
        let spawned = std::thread::Builder::new()
            .name(format!("lyrel-control-stdio-{id}"))
            .spawn(move || pump_output(id, pump_slot, pump_sink, pump_table));

        if let Err(err) = spawned {
            self.slots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            slot.shutdown();
            return Err(err);
        }

        Ok((id, pid))
    }

    pub(super) fn write_stdin(&self, id: u64, bytes: &[u8]) -> io::Result<()> {
        let slot = self
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("stdio process {id} is not running"),
                )
            })?;
        slot.handle.write_stdin(bytes)
    }

    pub(super) fn close_stdin(&self, id: u64) -> io::Result<()> {
        let slot = self
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned();
        if let Some(slot) = slot {
            slot.handle.close_stdin()?;
        }
        Ok(())
    }

    pub(super) fn credit(&self, id: u64, bytes: u32) {
        if bytes == 0 {
            return;
        }
        let slot = self
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned();
        if let Some(slot) = slot {
            let (lock, cv) = &slot.window;
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            if !state.closed {
                state.available = state
                    .available
                    .saturating_add(bytes)
                    .min(STDIO_INITIAL_WINDOW_BYTES);
                cv.notify_all();
            }
        }
    }

    pub(super) fn close(&self, id: u64) -> bool {
        let slot = self
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        if let Some(slot) = slot {
            slot.shutdown();
            true
        } else {
            false
        }
    }

    /// Terminate and reap every stdio child process owned by this connection.
    /// Called on every connection exit path.
    pub(super) fn clear(&self) {
        let drained: Vec<Arc<ProcessSlot>> = {
            let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            slots.drain().map(|(_, slot)| slot).collect()
        };
        for slot in drained {
            slot.shutdown();
        }
    }
}

fn pump_output(
    id: u64,
    slot: Arc<ProcessSlot>,
    sink: Arc<Sink>,
    table: Arc<Mutex<HashMap<u64, Arc<ProcessSlot>>>>,
) {
    while let Some(event) = slot.handle.recv() {
        match event {
            StdioProcessEvent::Stdout(bytes) => {
                if !send_chunked(id, StdioStream::Stdout, &bytes, &slot, &sink) {
                    break;
                }
            }
            StdioProcessEvent::Stderr(bytes) => {
                if !send_chunked(id, StdioStream::Stderr, &bytes, &slot, &sink) {
                    break;
                }
            }
            StdioProcessEvent::Exited { code } => {
                let closed = slot
                    .window
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .closed;
                if !closed {
                    let _ = sink.send(&ControlServerMsg::Event(ControlEvent::StdioExited {
                        id,
                        code,
                    }));
                }
                break;
            }
        }
    }
    table.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    let _ = slot.handle.kill();
}

fn send_chunked(
    id: u64,
    stream: StdioStream,
    mut bytes: &[u8],
    slot: &ProcessSlot,
    sink: &Sink,
) -> bool {
    while !bytes.is_empty() {
        let allowed = {
            let (lock, cv) = &slot.window;
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            while state.available == 0 && !state.closed {
                state = cv.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            if state.closed {
                return false;
            }
            let take = bytes
                .len()
                .min(STDIO_CHUNK_BYTES)
                .min(state.available as usize);
            state.available -= take as u32;
            take
        };
        let (piece, rest) = bytes.split_at(allowed);
        bytes = rest;
        if sink
            .send(&ControlServerMsg::Event(ControlEvent::StdioOutput {
                id,
                stream,
                bytes: piece.to_vec(),
            }))
            .is_err()
        {
            return false;
        }
        // Yield between chunks so concurrent file/Git RPC replies sharing the
        // Sink mutex are never starved by a high-volume stdio child process.
        if !bytes.is_empty() {
            std::thread::yield_now();
        }
    }
    true
}
