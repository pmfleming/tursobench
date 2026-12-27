//! Turso-only session worker. No engine handles cross the service boundary.
use tursobench_core::{
    Access, Bindings, Browse, Budget, ConnectionSettings, DraftBatch, ErrorKind, Event, Failure,
    Ticket, Value,
};
pub mod access;
pub mod activity;
pub mod admin;
pub mod advice;
pub mod assistant;
mod browse;
pub mod completion;
mod connection;
mod edits;
/// Retained-result writers shared by the app and the command-line tool.
pub mod export;
mod imports;
mod inspection;
mod observe;
pub mod preferences;
pub mod profile;
pub mod remote;
pub mod schema_compare;
pub mod sql;
mod transfers;
mod types;
mod values;
mod worker;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::Duration,
};
use worker::{Output, worker};

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
const COMMAND_CAPACITY: usize = 32;
pub(crate) const COMMAND_BYTES: usize = 16 * 1024 * 1024;
const EVENT_CAPACITY: usize = 8;

/// Only submitted, unfinished requests occupy this map. Cancellation targets one
/// request; a newer view must never suppress an older view's unrelated results.
#[derive(Default)]
struct DeliveryControl {
    requests: Mutex<std::collections::BTreeMap<u64, Pending>>,
    active: Mutex<Option<ActiveStatement>>,
    /// Requests whose events go to one caller's channel instead of the
    /// session's event stream; `true` marks a request's last event.
    routes: Mutex<std::collections::HashMap<u64, SyncSender<(Event, bool)>>>,
}
#[derive(Default)]
struct Pending {
    /// Its results are no longer wanted.
    discarded: bool,
    /// Its work is no longer wanted either.
    cancelled: bool,
    bytes: usize,
}
/// Which requests end a running statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Discarding is enough: nobody is waiting for the read.
    OnDiscard,
    /// Only cancelling, or a limit; the engine then undoes the statement.
    OnCancel,
    /// Nothing: interrupting it could leave its outcome in doubt.
    Never,
}
struct ActiveStatement {
    request: u64,
    stop: Stop,
    interrupt: Box<dyn Fn() + Send + Sync>,
}
impl DeliveryControl {
    fn discarded(&self, request: u64) -> bool {
        let requests = self.requests.lock().unwrap();
        requests.get(&request).is_some_and(|r| r.discarded)
    }
    fn cancelled(&self, request: u64) -> bool {
        let requests = self.requests.lock().unwrap();
        requests.get(&request).is_some_and(|r| r.cancelled)
    }
    /// Drops a request's results. A read ends; a write runs to completion.
    fn discard(self: &Arc<Self>, request: u64) {
        if let Some(pending) = self.requests.lock().unwrap().get_mut(&request) {
            pending.discarded = true;
        }
        self.interrupt(move |active| active.request == request && active.stop == Stop::OnDiscard);
    }
    /// Stops a request, writes included.
    fn cancel(self: &Arc<Self>, request: u64) {
        if let Some(pending) = self.requests.lock().unwrap().get_mut(&request) {
            pending.discarded = true;
            pending.cancelled = true;
        }
        self.interrupt(move |active| active.request == request);
    }
    /// Interrupts the running statement if it is one `wanted` picks. The engine
    /// ignores an interrupt that arrives before the statement's first step, so
    /// it is repeated until the statement ends.
    fn interrupt(self: &Arc<Self>, wanted: impl Fn(&ActiveStatement) -> bool + Send + 'static) {
        const AGAIN: Duration = Duration::from_millis(20);
        if !self.signal(&wanted) {
            return;
        }
        let control = self.clone();
        // Without the thread, the first signal still stops all but that rare case.
        let _ = std::thread::Builder::new()
            .name("stop-statement".into())
            .spawn(move || {
                std::thread::sleep(AGAIN);
                while control.signal(&wanted) {
                    std::thread::sleep(AGAIN);
                }
            });
    }
    /// Whether a statement `wanted` picks was running to be interrupted.
    fn signal(&self, wanted: impl Fn(&ActiveStatement) -> bool) -> bool {
        match &*self.active.lock().unwrap() {
            Some(active) if wanted(active) => {
                (active.interrupt)();
                true
            }
            _ => false,
        }
    }
    /// Records a request before it is queued, unless its ID is still pending or
    /// the queue's byte budget is spent.
    fn admit(&self, request: u64, bytes: usize) -> Result<(), Failure> {
        let mut requests = self.requests.lock().unwrap();
        if requests.contains_key(&request) {
            return Err(Failure::input("Request is already pending"));
        }
        let queued = requests.values().map(|r| r.bytes).sum::<usize>();
        if queued.saturating_add(bytes) > COMMAND_BYTES {
            return Err(Failure::input(
                "Pending requests exceed the 16 MiB queue budget",
            ));
        }
        let pending = Pending {
            bytes,
            ..Default::default()
        };
        requests.insert(request, pending);
        Ok(())
    }
    fn finished(&self, request: u64) {
        self.requests.lock().unwrap().remove(&request);
    }
    /// Lets `request` be stopped while it runs on `connection`, until the
    /// guard drops. Check `cancelled` after this: a request stopped before it
    /// was registered here gets no interrupt.
    fn interruptible(
        &self,
        request: u64,
        connection: &turso::Connection,
        stop: Stop,
    ) -> Option<Interruptible<'_>> {
        if stop == Stop::Never {
            return None;
        }
        let connection = connection.clone();
        *self.active.lock().unwrap() = Some(ActiveStatement {
            request,
            stop,
            interrupt: Box::new(move || {
                let _ = connection.interrupt();
            }),
        });
        Some(Interruptible(self))
    }
}
/// One request's work on a connection of its own, for code that starts and
/// ends several statements.
#[derive(Clone, Copy)]
pub(crate) struct Cancel<'a> {
    control: &'a DeliveryControl,
    request: u64,
}
impl<'a> Cancel<'a> {
    fn requested(&self) -> bool {
        self.control.cancelled(self.request)
    }
    /// Lets writes on `c` be interrupted until the guard drops. A commit or
    /// rollback must run outside it, so that its outcome is known.
    fn interruptible(&self, c: &turso::Connection) -> Option<Interruptible<'a>> {
        self.control.interruptible(self.request, c, Stop::OnCancel)
    }
    /// `failure`, or the stop that caused it. The engine reports an interrupt
    /// that lands inside a trigger as a locked database.
    fn explained(&self, failure: Failure, stopped: &str) -> Failure {
        match failure.kind {
            ErrorKind::Interrupted | ErrorKind::Busy if self.requested() => Failure {
                kind: ErrorKind::Interrupted,
                message: stopped.into(),
            },
            _ => failure,
        }
    }
}
struct Interruptible<'a>(&'a DeliveryControl);
impl Drop for Interruptible<'_> {
    fn drop(&mut self) {
        *self.0.active.lock().unwrap() = None;
    }
}

pub enum Operation {
    /// Answered on `reply`, never on the session event stream.
    Assistant {
        tool: assistant::Tool,
        reply: SyncSender<assistant::Reply>,
    },
    /// One read on a dedicated `query_only` connection that sees committed
    /// data only: SELECT, EXPLAIN, or a PRAGMA that only reads. See
    /// [`sql::validate_read`].
    Read {
        sql: String,
        parameters: Bindings,
        budget: Budget,
    },
    CaptureSchema,
    Migration {
        sql: String,
        expected: std::sync::Arc<tursobench_core::SchemaSnapshot>,
    },
    Admin(Option<admin::Change>),
    Profile(profile::Request),
    ExportQuery {
        path: PathBuf,
        sql: String,
        parameters: Bindings,
    },
    ExportTable {
        path: PathBuf,
        spec: Browse,
    },
    PreviewImport {
        path: PathBuf,
        format: tursobench_core::ImportFormat,
        kinds: Vec<tursobench_core::InputKind>,
        null_marker: String,
    },
    Import(tursobench_core::ImportSpec),
    Checkpoint,
    BackupAndClose(PathBuf),
    Script {
        sql: String,
        parameters: Bindings,
        atomic: bool,
        budget: Budget,
    },
    ReadValue {
        handle: u64,
        offset: u64,
        bytes: usize,
    },
    SaveValue {
        handle: u64,
        path: PathBuf,
    },
    /// The whole of a deferred value, up to 16 MiB.
    LoadValue {
        handle: u64,
    },
    /// The first occurrence of `needle` in a deferred value at or after `from`.
    FindValue {
        handle: u64,
        needle: Vec<u8>,
        from: u64,
    },
    Definition(String),
    Execute {
        sql: String,
        parameters: Vec<Value>,
        budget: Budget,
    },
    ExecuteBound {
        sql: String,
        parameters: Bindings,
        budget: Budget,
    },
    Explain {
        sql: String,
        parameters: Bindings,
        bytecode: bool,
    },
    Inspect(String),
    Diagram,
    Lookup {
        table: String,
        keys: Vec<(String, Value)>,
    },
    References {
        table: String,
        key: tursobench_core::ForeignKey,
        values: Vec<Value>,
    },
    Peek {
        table: String,
        key: tursobench_core::ForeignKey,
        values: Vec<Value>,
    },
    ReferenceCount {
        table: String,
        key: tursobench_core::ForeignKey,
        values: Vec<Value>,
    },
    Count(String),
    CountFiltered(Browse),
    Diagnostic(Diagnostic),
    Schema,
    Browse(Browse),
    CommitEdits(DraftBatch),
    Close,
}
fn values(v: &[Value]) -> usize {
    v.iter().map(Value::bytes).sum()
}
fn browse_bytes(b: &Browse) -> usize {
    b.table.len()
        + b.filters.iter().map(|f| f.value.bytes()).sum::<usize>()
        + b.options
            .predicate
            .as_ref()
            .map_or(0, |e| e.bytes().min(COMMAND_BYTES))
        + b.options.cursor.as_deref().map_or(0, values)
        + b.options
            .relation
            .as_deref()
            .map_or(0, |(key, v)| key.bytes() + values(v))
}
impl Operation {
    /// Estimated retained bytes, charged against the pending-request budget.
    fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + match self {
                Self::Migration { sql, expected } => sql.len() + expected.bytes(),
                Self::Profile(r) => r.table.len() + r.column.as_ref().map_or(0, String::len),
                Self::Execute {
                    sql, parameters, ..
                } => sql.len() + values(parameters),
                Self::ExportQuery {
                    path,
                    sql,
                    parameters,
                } => path.as_os_str().len() + sql.len() + parameters.bytes(),
                Self::ExportTable { path, spec } => path.as_os_str().len() + browse_bytes(spec),
                Self::Import(spec) => {
                    spec.path.as_os_str().len()
                        + spec.table.len()
                        + spec
                            .mapping
                            .iter()
                            .chain(&spec.source_columns)
                            .map(String::len)
                            .sum::<usize>()
                }
                Self::Script {
                    sql, parameters, ..
                }
                | Self::Read {
                    sql, parameters, ..
                }
                | Self::ExecuteBound {
                    sql, parameters, ..
                }
                | Self::Explain {
                    sql, parameters, ..
                } => sql.len() + parameters.bytes(),
                Self::Browse(b) | Self::CountFiltered(b) => browse_bytes(b),
                Self::CommitEdits(batch) => batch.bytes(),
                Self::Lookup { table, keys } => {
                    table.len() + keys.iter().map(|(k, v)| k.len() + v.bytes()).sum::<usize>()
                }
                Self::References {
                    table,
                    key,
                    values: v,
                }
                | Self::ReferenceCount {
                    table,
                    key,
                    values: v,
                }
                | Self::Peek {
                    table,
                    key,
                    values: v,
                } => table.len() + values(v) + key.bytes(),
                Self::PreviewImport {
                    path,
                    kinds,
                    null_marker,
                    ..
                } => path.as_os_str().len() + kinds.len() + null_marker.len(),
                Self::SaveValue { path, .. } | Self::BackupAndClose(path) => path.as_os_str().len(),
                Self::FindValue { needle, .. } => needle.len(),
                Self::Inspect(s) | Self::Count(s) | Self::Definition(s) => s.len(),
                Self::Assistant { tool, .. } => tool.bytes(),
                _ => 0,
            }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Diagnostic {
    DatabaseList,
    JournalMode,
    PageCount,
    FreelistCount,
    Integrity,
    ForeignKeys,
}
impl Diagnostic {
    pub const ALL: [Self; 6] = [
        Self::DatabaseList,
        Self::JournalMode,
        Self::PageCount,
        Self::FreelistCount,
        Self::Integrity,
        Self::ForeignKeys,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::DatabaseList => "Database files",
            Self::JournalMode => "Journal mode",
            Self::PageCount => "Page count",
            Self::FreelistCount => "Free pages",
            Self::Integrity => "Integrity check (may be slow)",
            Self::ForeignKeys => "Foreign-key check (may be slow)",
        }
    }
    pub fn sql(self) -> &'static str {
        match self {
            Self::DatabaseList => "PRAGMA database_list",
            Self::JournalMode => "PRAGMA journal_mode",
            Self::PageCount => "PRAGMA page_count",
            Self::FreelistCount => "PRAGMA freelist_count",
            Self::Integrity => "PRAGMA integrity_check",
            Self::ForeignKeys => "PRAGMA foreign_key_check",
        }
    }
}
pub struct Request {
    pub ticket: Ticket,
    pub operation: Operation,
}
pub struct Session {
    pub id: u64,
    access: Access,
    commands: SyncSender<Request>,
    pub events: Receiver<Event>,
    discard: Arc<DeliveryControl>,
    closing: Arc<AtomicBool>,
}
impl Session {
    pub fn open(
        path: PathBuf,
        access: Access,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, Failure> {
        Self::open_with_settings(path, access, ConnectionSettings::default(), wake)
    }
    pub fn open_with_settings(
        path: PathBuf,
        access: Access,
        settings: ConnectionSettings,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, Failure> {
        if settings.query_timeout_ms.max(settings.write_timeout_ms) > 3_600_000 {
            return Err(Failure::input("Statement timeout must be 0–3600000 ms"));
        }
        if settings.busy_timeout_ms > 5000 {
            return Err(Failure::input("Busy timeout must be 0–5000 ms"));
        }
        let id = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
        let (commands, rx) = mpsc::sync_channel(COMMAND_CAPACITY);
        let (tx, events) = mpsc::sync_channel(EVENT_CAPACITY);
        let discard = Arc::new(DeliveryControl::default());
        let closing = Arc::new(AtomicBool::new(false));
        let output = Output {
            capture: None,
            tx,
            wake: Arc::new(wake),
            discard: discard.clone(),
            closing: closing.clone(),
            skipped: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(|error| Failure {
                kind: ErrorKind::Io,
                message: error.to_string(),
            })?;
        std::thread::Builder::new()
            .name(format!("turso-session-{id}"))
            .spawn(move || {
                runtime.block_on(worker(id, path, access, settings, rx, output));
            })
            .map_err(|e| Failure {
                kind: ErrorKind::Io,
                message: e.to_string(),
            })?;
        Ok(Self {
            id,
            access,
            commands,
            events,
            discard,
            closing,
        })
    }
    pub fn access(&self) -> Access {
        self.access
    }
    pub fn ticket(&self, request: u64, generation: u64) -> Ticket {
        Ticket {
            database: self.id,
            session: self.id,
            request,
            generation,
        }
    }
    pub fn submit(&self, request: Request) -> Result<(), Failure> {
        if self.closing.load(Ordering::Acquire) {
            return Err(Failure::input("Session is closing"));
        }
        if request.ticket.session != self.id || request.ticket.database != self.id {
            return Err(Failure::input("Wrong session identity"));
        }
        let id = request.ticket.request;
        self.discard.admit(id, request.operation.bytes())?;
        if let Err(error) = self.commands.try_send(request) {
            self.discard.finished(id);
            return Err(Failure::input(format!("Worker queue unavailable: {error}")));
        }
        Ok(())
    }
    /// A handle the assistant tool server can use from its own threads.
    pub fn assistant(&self) -> assistant::Handle {
        assistant::Handle {
            id: self.id,
            commands: self.commands.clone(),
            discard: self.discard.clone(),
            closing: self.closing.clone(),
        }
    }
    /// A handle for blocking calls from other threads, whose events return to
    /// the caller rather than the session's event stream.
    pub fn remote(&self) -> remote::Remote {
        remote::Remote {
            id: self.id,
            access: self.access,
            commands: self.commands.clone(),
            discard: self.discard.clone(),
            closing: self.closing.clone(),
        }
    }
    /// Drops a request's results. A read ends; a write runs to completion.
    pub fn discard_results(&self, request: u64) {
        self.discard.discard(request);
    }
    /// Stops a request. A running write is undone, leaving an open transaction
    /// as it was before the statement; a commit already under way finishes.
    /// The request still answers, saying which happened.
    pub fn cancel(&self, request: u64) {
        self.discard.cancel(request);
    }
    pub fn close(&self) {
        if !self.closing.swap(true, Ordering::AcqRel) {
            // Wake a worker blocked on commands. A full queue already wakes it;
            // the closing flag makes it skip queued work in either case.
            let _ = self.commands.try_send(Request {
                ticket: self.ticket(0, 0),
                operation: Operation::Close,
            });
        }
        // A running write finishes first; `cancel` ends it sooner.
        self.discard
            .interrupt(|active| active.stop == Stop::OnDiscard);
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::{Operation, Request, Session};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };

    #[test]
    fn close_wakes_an_idle_receiver_once_and_never_blocks_on_a_full_queue() {
        for full in [false, true] {
            let (commands, received) = mpsc::sync_channel(1);
            let (_events, events) = mpsc::channel();
            let session = Session {
                id: 1,
                access: tursobench_core::Access::ReadOnly,
                commands,
                events,
                discard: Arc::default(),
                closing: Arc::new(AtomicBool::new(false)),
            };
            if full {
                session
                    .submit(Request {
                        ticket: session.ticket(1, 0),
                        operation: Operation::Schema,
                    })
                    .unwrap();
            }
            session.close();
            session.close();
            assert!(session.closing.load(Ordering::Acquire));
            let request = received
                .try_recv()
                .expect("close must wake an empty command receiver");
            assert!(if full {
                matches!(request.operation, Operation::Schema)
            } else {
                matches!(request.operation, Operation::Close)
            });
            assert!(matches!(
                received.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));
        }
    }
}
#[cfg(test)]
#[path = "../tests/common/fixture.rs"]
#[allow(dead_code)]
mod test_support;
