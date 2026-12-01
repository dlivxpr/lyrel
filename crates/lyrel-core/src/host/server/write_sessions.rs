//! Per-connection open streaming write sessions: staged temp file, bounded handles.
//!
//! Mirrors [`super::read_sessions::ReadSessions`]: a write session lives at most
//! until committed, cancelled, idle for [`transfer::WRITE_SESSION_IDLE`], or the
//! connection ends. Dropping an uncommitted session removes its staging file so
//! disconnects or cancellations leave no partial garbage behind.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::host::transfer::{MAX_WRITE_SESSIONS, SEGMENT_BYTES_MAX, WRITE_SESSION_IDLE};
use crate::host::{HostWrite, Meta};

struct Slot {
    writer: Mutex<Option<Box<dyn HostWrite>>>,
    last_used: Mutex<Instant>,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<u64, Arc<Slot>>,
}

#[derive(Default)]
pub(super) struct WriteSessions {
    inner: Mutex<Inner>,
    next: AtomicU64,
}

impl WriteSessions {
    pub(super) fn open(&self, writer: Box<dyn HostWrite>) -> io::Result<u64> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::reclaim_idle(&mut inner);
        if inner.slots.len() >= MAX_WRITE_SESSIONS {
            return Err(io::Error::other(format!(
                "the control server already holds {MAX_WRITE_SESSIONS} write sessions"
            )));
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        inner.slots.insert(
            id,
            Arc::new(Slot {
                writer: Mutex::new(Some(writer)),
                last_used: Mutex::new(Instant::now()),
            }),
        );
        Ok(id)
    }

    pub(super) fn write(&self, session: u64, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() as u64 > SEGMENT_BYTES_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "a write segment must be at most {SEGMENT_BYTES_MAX} bytes, not {}",
                    bytes.len()
                ),
            ));
        }
        let slot = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.slots.get(&session).cloned()
        };
        let Some(slot) = slot else {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the write session closed or expired before the next segment",
            ));
        };
        let mut guard = slot.writer.lock().unwrap_or_else(|e| e.into_inner());
        let Some(writer) = guard.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the write session already ended",
            ));
        };
        if let Err(error) = writer.write_segment(bytes) {
            if let Some(w) = guard.take() {
                w.cancel();
            }
            drop(guard);
            self.cancel(session);
            return Err(error);
        }
        *slot.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        Ok(())
    }

    pub(super) fn commit(&self, session: u64) -> io::Result<Meta> {
        let slot = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slots
            .remove(&session);
        let Some(slot) = slot else {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the write session closed or expired before commit",
            ));
        };
        let writer = slot.writer.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(writer) = writer else {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the write session already ended",
            ));
        };
        writer.commit()
    }

    pub(super) fn cancel(&self, session: u64) -> bool {
        let removed = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slots
            .remove(&session);
        if let Some(slot) = removed {
            if let Some(writer) = slot.writer.lock().unwrap_or_else(|e| e.into_inner()).take() {
                writer.cancel();
            }
            true
        } else {
            false
        }
    }

    /// Abort and drop every open write session. Called when the connection ends.
    pub(super) fn clear(&self) {
        let slots: Vec<Arc<Slot>> = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slots
            .drain()
            .map(|(_, slot)| slot)
            .collect();
        for slot in slots {
            if let Some(writer) = slot.writer.lock().unwrap_or_else(|e| e.into_inner()).take() {
                writer.cancel();
            }
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slots
            .len()
    }

    fn reclaim_idle(inner: &mut Inner) {
        let now = Instant::now();
        inner.slots.retain(|_, slot| {
            let idle = now
                .duration_since(*slot.last_used.lock().unwrap_or_else(|e| e.into_inner()))
                >= WRITE_SESSION_IDLE;
            !(idle && slot.writer.try_lock().is_ok())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    struct FakeWrite {
        written: Vec<u8>,
        cancelled: Arc<AtomicBool>,
    }

    impl HostWrite for FakeWrite {
        fn write_segment(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.written.extend_from_slice(bytes);
            Ok(())
        }

        fn commit(self: Box<Self>) -> io::Result<Meta> {
            Ok(Meta {
                is_dir: false,
                is_symlink: false,
                len: self.written.len() as u64,
                mtime: None,
                readonly: false,
            })
        }

        fn cancel(self: Box<Self>) {
            self.cancelled.store(true, Ordering::Release);
        }
    }

    #[test]
    fn cancelling_a_write_session_invokes_cancel_and_releases_slot() {
        let sessions = WriteSessions::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let id = sessions
            .open(Box::new(FakeWrite {
                written: Vec::new(),
                cancelled: Arc::clone(&cancelled),
            }))
            .unwrap();
        sessions.write(id, b"hello").unwrap();
        assert!(sessions.cancel(id));
        assert!(cancelled.load(Ordering::Acquire));
        assert_eq!(sessions.len(), 0);
        assert_eq!(
            sessions.write(id, b"more").unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn oversized_write_segment_is_refused_without_dropping_session() {
        let sessions = WriteSessions::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let id = sessions
            .open(Box::new(FakeWrite {
                written: Vec::new(),
                cancelled,
            }))
            .unwrap();
        let oversized = vec![0u8; SEGMENT_BYTES_MAX as usize + 1];
        assert_eq!(
            sessions.write(id, &oversized).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(sessions.len(), 1);
    }

    #[test]
    fn idle_write_sessions_are_reclaimed_before_ceiling() {
        let sessions = WriteSessions::default();
        let first = sessions
            .open(Box::new(FakeWrite {
                written: Vec::new(),
                cancelled: Arc::new(AtomicBool::new(false)),
            }))
            .unwrap();
        {
            let inner = sessions.inner.lock().unwrap();
            let slot = inner.slots.get(&first).unwrap();
            *slot.last_used.lock().unwrap() =
                Instant::now() - (WRITE_SESSION_IDLE + Duration::from_secs(1));
        }
        for _ in 0..MAX_WRITE_SESSIONS {
            sessions
                .open(Box::new(FakeWrite {
                    written: Vec::new(),
                    cancelled: Arc::new(AtomicBool::new(false)),
                }))
                .unwrap();
        }
        assert_eq!(sessions.len(), MAX_WRITE_SESSIONS);
        assert_eq!(
            sessions.commit(first).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }
}
