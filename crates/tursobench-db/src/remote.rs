//! A blocking, per-call lane into a session for callers off the UI thread:
//! the command-line tool, and the app's control server answering it.
//!
//! A remote call's events go to that call's own channel, never the session's
//! event stream, so the UI cannot mistake them for its own results. Committed
//! invalidations still reach the stream (they carry request zero), so the
//! app's other views refresh after a remote write.
use crate::{DeliveryControl, Operation, Request};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant},
};
use tursobench_core::{Access, ErrorKind, EventKind, Failure, Ticket};

/// Remote request IDs never collide with the UI's (from 1) or the
/// assistant's (from 2^62).
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1 << 61);
/// Events one call may have in flight before the worker waits for the caller.
const IN_FLIGHT: usize = 64;

/// A cloneable handle; each call blocks its thread until the request's last
/// event, a timeout, or the session closing.
#[derive(Clone)]
pub struct Remote {
    pub(crate) id: u64,
    pub(crate) access: Access,
    pub(crate) commands: SyncSender<Request>,
    pub(crate) discard: Arc<DeliveryControl>,
    pub(crate) closing: Arc<AtomicBool>,
}
impl Remote {
    pub fn access(&self) -> Access {
        self.access
    }
    pub fn closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }
    /// Runs `operation` and returns every event it produced, the last one
    /// last. A timeout stops a stoppable read and reports [`ErrorKind::Interrupted`].
    pub fn call(&self, operation: Operation, timeout: Duration) -> Result<Vec<EventKind>, Failure> {
        if matches!(operation, Operation::Assistant { .. } | Operation::Close) {
            return Err(Failure::input("This request cannot be made remotely"));
        }
        if self.closing() {
            return Err(closed());
        }
        let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        let ticket = Ticket {
            database: self.id,
            session: self.id,
            request,
            generation: 0,
        };
        let (route, events) = mpsc::sync_channel(IN_FLIGHT);
        let bytes = operation.bytes();
        {
            let mut pending = self.discard.requests.lock().unwrap();
            let total = pending.values().map(|(_, b)| b).sum::<usize>();
            if bytes > crate::COMMAND_BYTES || total.saturating_add(bytes) > crate::COMMAND_BYTES {
                return Err(Failure {
                    kind: ErrorKind::Busy,
                    message: "The database queue is full; try again".into(),
                });
            }
            pending.insert(request, (false, bytes));
            self.discard.routes.lock().unwrap().insert(request, route);
        }
        if let Err(error) = self.commands.try_send(Request { ticket, operation }) {
            self.forget(request);
            return Err(Failure {
                kind: ErrorKind::Busy,
                message: format!("The database is busy: {error}"),
            });
        }
        let deadline = Instant::now() + timeout;
        let mut received = Vec::new();
        loop {
            let wait = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(wait.min(Duration::from_millis(250))) {
                Ok((event, last)) => {
                    received.push(event.kind);
                    if last {
                        return Ok(received);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return Err(closed()),
                Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                    // Stop the read if it is still running; late events are dropped.
                    self.discard.discard(request);
                    self.discard.routes.lock().unwrap().remove(&request);
                    return Err(Failure {
                        kind: ErrorKind::Interrupted,
                        message: format!(
                            "The database did not answer within {} s",
                            timeout.as_secs()
                        ),
                    });
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
    /// Closes the session from any thread: queued work is skipped, a running
    /// read is interrupted, and waiting calls report that it closed.
    pub fn close(&self) {
        if !self.closing.swap(true, Ordering::AcqRel) {
            let _ = self.commands.try_send(Request {
                ticket: Ticket {
                    database: self.id,
                    session: self.id,
                    request: 0,
                    generation: 0,
                },
                operation: Operation::Close,
            });
        }
        if let Some(active) = &*self.discard.active_read.lock().unwrap() {
            (active.interrupt)();
        }
    }
    fn forget(&self, request: u64) {
        self.discard.finished(request);
        self.discard.routes.lock().unwrap().remove(&request);
    }
}

fn closed() -> Failure {
    Failure {
        kind: ErrorKind::Interrupted,
        message: "The database session closed before answering".into(),
    }
}
