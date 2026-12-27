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
use tursobench_core::{Access, ErrorKind, EventKind, Failure, Ticket, TransactionState};

/// Remote request IDs never collide with the UI's (from 1) or the
/// assistant's (from 2^62).
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1 << 61);
/// Events one call may have in flight before the worker waits for the caller.
const IN_FLIGHT: usize = 64;
/// How long a request stopped at its timeout has to say how it ended.
const STOPPING: Duration = Duration::from_secs(5);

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
    /// last. At the timeout the request is stopped: a read ends, a running write
    /// is undone, and either reports [`ErrorKind::Interrupted`]. A request that
    /// finished first still returns its events.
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
        if self.discard.admit(request, bytes).is_err() {
            return Err(Failure {
                kind: ErrorKind::Busy,
                message: "The database queue is full; try again".into(),
            });
        }
        self.discard.routes.lock().unwrap().insert(request, route);
        if let Err(error) = self.commands.try_send(Request { ticket, operation }) {
            self.forget(request);
            return Err(Failure {
                kind: ErrorKind::Busy,
                message: format!("The database is busy: {error}"),
            });
        }
        let mut deadline = Instant::now() + timeout;
        let mut stopping = false;
        let mut received = Vec::new();
        loop {
            let wait = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(wait.min(Duration::from_millis(250))) {
                Ok((event, last)) => {
                    received.push(event.kind);
                    if last && stopping {
                        return finished_late(received, timeout);
                    }
                    if last {
                        return Ok(received);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return Err(closed()),
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(RecvTimeoutError::Timeout) if !stopping => {
                    // Wait on for the answer, which says what became of a write.
                    self.discard.cancel(request);
                    stopping = true;
                    deadline = Instant::now() + STOPPING;
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.discard.routes.lock().unwrap().remove(&request);
                    return Err(Failure {
                        kind: ErrorKind::Unknown,
                        message: format!(
                            "{} and has not stopped yet. Inspect the database before retrying a write",
                            unanswered(timeout)
                        ),
                    });
                }
            }
        }
    }
    /// Closes the session from any thread: queued work is skipped, a running
    /// statement is stopped as at a timeout, and waiting calls report that it
    /// closed.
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
        self.discard.interrupt(|_| true);
    }
    fn forget(&self, request: u64) {
        self.discard.finished(request);
        self.discard.routes.lock().unwrap().remove(&request);
    }
}

fn unanswered(timeout: Duration) -> String {
    let seconds = timeout.as_secs_f64();
    format!("The database did not answer within {seconds} s")
}
/// The answer of a request that was asked to stop: its events if it finished
/// or failed by itself, or else what the stop left behind.
fn finished_late(events: Vec<EventKind>, timeout: Duration) -> Result<Vec<EventKind>, Failure> {
    let Some(EventKind::Finished(c)) = events.last() else {
        return Ok(events);
    };
    let stopped = c
        .error
        .as_ref()
        .is_some_and(|e| e.kind == ErrorKind::Interrupted);
    if !stopped || c.transaction == TransactionState::Unknown {
        return Ok(events);
    }
    let kept = if c.changed > 0 {
        format!("; {} changes made before then are kept", c.changed)
    } else {
        String::new()
    };
    Err(Failure {
        kind: ErrorKind::Interrupted,
        message: format!("{} and was stopped{kept}", unanswered(timeout)),
    })
}
fn closed() -> Failure {
    Failure {
        kind: ErrorKind::Interrupted,
        message: "The database session closed before answering".into(),
    }
}
