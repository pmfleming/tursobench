//! Where a command's requests go: a session this process opens itself, or
//! (when the app already has the database open) the app's own session.
use std::{
    path::Path,
    sync::mpsc::{self, Receiver},
    time::Duration,
};
use tursobench_core::{Access, ConnectionSettings, Coordination, EventKind, Failure};
use tursobench_db::{Operation, Session, remote::Remote};

/// A session commands can call; each call returns its events, last last.
pub trait Target {
    fn call(&self, operation: Operation) -> Result<Vec<EventKind>, Failure>;
    fn access(&self) -> Access;
    /// How the session shares the file, when known.
    fn coordination(&self) -> Option<Coordination> {
        None
    }
    /// Whether the running app holds this session.
    fn attached(&self) -> bool {
        false
    }
}

/// What went wrong when a call's last event is not the answer it should be.
pub(crate) fn unexpected(answer: Option<EventKind>) -> Failure {
    match answer {
        Some(EventKind::Failed(failure)) => failure,
        other => Failure::input(format!("Unexpected answer {other:?}")),
    }
}

/// A session this process opened, closed (and its locks released) on drop.
pub struct Standalone {
    session: Session,
    remote: Remote,
    coordination: Coordination,
    closed: Receiver<Result<(), Failure>>,
    timeout: Duration,
}
/// How long an open retries a file another session holds for a moment.
const BUSY_RETRY: Duration = Duration::from_secs(2);

impl Standalone {
    /// Opens `path`, retrying briefly while another session holds it: two
    /// read-only sessions cannot share a file, so parallel commands take turns.
    pub fn open(
        path: &Path,
        access: Access,
        settings: ConnectionSettings,
        timeout: Duration,
    ) -> Result<Self, Failure> {
        let started = std::time::Instant::now();
        loop {
            match Self::open_once(path, access, settings, timeout) {
                Err(f)
                    if f.kind == tursobench_core::ErrorKind::Busy
                        && started.elapsed() < BUSY_RETRY =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                result => return result,
            }
        }
    }
    fn open_once(
        path: &Path,
        access: Access,
        settings: ConnectionSettings,
        timeout: Duration,
    ) -> Result<Self, Failure> {
        let mut session = Session::open_with_settings(path.into(), access, settings, || {})?;
        // Take the event stream so a thread can keep draining it: the worker
        // waits on a full stream, and invalidations go there.
        let (_, empty) = mpsc::sync_channel(0);
        let events = std::mem::replace(&mut session.events, empty);
        let coordination = match events.recv_timeout(timeout) {
            Ok(event) => match event.kind {
                EventKind::Opened(coordination) => coordination,
                EventKind::Failed(failure) => return Err(failure),
                other => return Err(Failure::input(format!("Unexpected open event {other:?}"))),
            },
            Err(_) => {
                return Err(Failure {
                    kind: tursobench_core::ErrorKind::Busy,
                    message: "The database did not open in time".into(),
                });
            }
        };
        let (closed_tx, closed) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("cli-session-events".into())
            .spawn(move || {
                for event in events {
                    if let EventKind::Closed { rollback } = event.kind {
                        let _ = closed_tx.send(rollback);
                        return;
                    }
                }
            })
            .map_err(|e| Failure::input(e.to_string()))?;
        let remote = session.remote();
        Ok(Self {
            session,
            remote,
            coordination,
            closed,
            timeout,
        })
    }
    /// Closes the session and waits until its locks are released.
    pub fn close(self) -> Result<(), Failure> {
        self.session.close();
        match self.closed.recv_timeout(Duration::from_secs(30)) {
            Ok(result) => result,
            Err(_) => Err(Failure {
                kind: tursobench_core::ErrorKind::Unknown,
                message: "The database did not confirm it closed".into(),
            }),
        }
    }
    /// Stops whatever runs now; used when the process is interrupted.
    pub fn interrupter(&self) -> Remote {
        self.remote.clone()
    }
    pub fn session(&self) -> &Session {
        &self.session
    }
}
impl Target for Standalone {
    fn call(&self, operation: Operation) -> Result<Vec<EventKind>, Failure> {
        self.remote.call(operation, self.timeout)
    }
    fn access(&self) -> Access {
        self.remote.access()
    }
    fn coordination(&self) -> Option<Coordination> {
        Some(self.coordination)
    }
}
