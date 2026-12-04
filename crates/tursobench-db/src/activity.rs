//! What the command-line tool did to each database, and the approvals its
//! writes wait for.
//!
//! The CLI and the app hold this store open at the same time, so it uses
//! Turso's multiprocess WAL, and every change is one short IMMEDIATE
//! transaction. Each database is *sensitive* unless the user says otherwise:
//! a sensitive database's records keep the command and its outcome but no
//! SQL, parameters, arguments or error text. A pending approval keeps its
//! request until it is decided or expires, because the approver must see it.
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use turso::{Connection, Database, Value};

const APPLICATION_ID: i64 = 0x54424143;
const VERSION: i64 = 1;
/// The most any one SQL text, parameter set or argument list keeps.
pub const MAX_TEXT: usize = 64 * 1024;
/// Sessions kept per database; older ones and their actions are removed.
const MAX_SESSIONS: i64 = 200;
/// Actions listed for one session.
pub const MAX_ACTIONS: i64 = 400;

/// `$XDG_STATE_HOME/tursobench/activity.db`, or under `~/.local/state`.
pub fn default_path() -> Result<PathBuf, String> {
    let root = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|home| home.join(".local/state"))
        })
        .ok_or("Neither XDG_STATE_HOME nor HOME is an absolute path")?;
    Ok(root.join("tursobench/activity.db"))
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// When `pid` started, in clock ticks since boot, so a reused PID is not
/// mistaken for the process that recorded an action.
pub fn process_start(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name may contain spaces and parentheses; fields follow the last ')'.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    fields.get(19)?.parse().ok()
}
pub fn alive(pid: u32, start: u64) -> bool {
    process_start(pid) == Some(start)
}

/// Who asked: the process the CLI ran under, named as well as can be told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// Groups one caller's commands into one session.
    pub key: String,
    /// The calling process itself (`proc:<pid>:<start>`), whatever `key`
    /// says; an approval is never decided from it or below it.
    pub process: String,
    /// A short name, such as `claude` or `codex`.
    pub label: String,
    pub pid: u32,
    pub start: u64,
    /// The terminal session the request came from, if any.
    pub sid: Option<i64>,
    pub tty: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    /// Waiting for approval; nothing has run.
    Pending,
    Done,
    Failed,
    Rejected,
    Expired,
    /// The recording process ended without saying how the action ended.
    Interrupted,
}
impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Interrupted => "interrupted",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "running" => Self::Running,
            "pending" => Self::Pending,
            "done" => Self::Done,
            "failed" => Self::Failed,
            "rejected" => Self::Rejected,
            "expired" => Self::Expired,
            _ => Self::Interrupted,
        }
    }
    pub fn settled(self) -> bool {
        !matches!(self, Self::Running | Self::Pending)
    }
}

/// An action about to run (or wait for approval). Text that a sensitive
/// database must not keep is dropped by the store, not by the caller.
#[derive(Clone, Debug, Default)]
pub struct NewAction<'a> {
    pub database: &'a str,
    pub command: &'a str,
    pub write: bool,
    /// The command's arguments as JSON.
    pub arguments: Option<&'a str>,
    pub sql: Option<&'a str>,
    /// The parameter values as JSON.
    pub parameters: Option<&'a str>,
    /// Executed by the running app rather than by the CLI itself.
    pub attached: bool,
}

/// How an action ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub rows: Option<u64>,
    pub changed: Option<u64>,
    /// `complete`, `limited` or `discarded`.
    pub delivery: Option<String>,
    pub elapsed_ms: Option<u64>,
    pub error_kind: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub id: i64,
    pub session: i64,
    pub database: String,
    pub command: String,
    pub write: bool,
    pub arguments: Option<String>,
    pub sql: Option<String>,
    pub parameters: Option<String>,
    pub attached: bool,
    pub started_ms: i64,
    pub finished_ms: Option<i64>,
    pub state: State,
    pub outcome: Outcome,
    pub approval: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: i64,
    pub database: String,
    pub caller: String,
    pub started_ms: i64,
    pub last_ms: i64,
    pub actions: i64,
    pub failed: i64,
    pub open: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalState {
    Pending,
    Approved,
    Rejected,
    Expired,
    /// Approved and taken by the process that runs it; it runs only once.
    Claimed,
}
impl ApprovalState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Claimed => "claimed",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "pending" => Self::Pending,
            "approved" => Self::Approved,
            "rejected" => Self::Rejected,
            "claimed" => Self::Claimed,
            _ => Self::Expired,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Approval {
    pub id: i64,
    pub action: i64,
    pub database: String,
    pub command: String,
    /// The exact request as JSON; cleared once decided for a sensitive database.
    pub request: Option<String>,
    pub digest: String,
    pub caller: String,
    pub caller_key: String,
    pub requester_sid: Option<i64>,
    pub requester_tty: Option<String>,
    pub requested_ms: i64,
    pub expires_ms: i64,
    pub state: ApprovalState,
    pub decided_by: Option<String>,
    pub decided_ms: Option<i64>,
}

/// Who decides an approval.
#[derive(Clone, Debug)]
pub enum Decider {
    /// A person at the app's approval card.
    App,
    /// A person at a terminal: its session and the processes above it, by
    /// [`Caller::key`]-style `proc:<pid>:<start>` keys.
    Terminal {
        sid: Option<i64>,
        ancestors: Vec<String>,
    },
    /// The caller that asked, withdrawing its own request; it may only reject.
    Requester(String),
}
impl Decider {
    fn label(&self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Terminal { .. } => "terminal",
            Self::Requester(_) => "requester",
        }
    }
}

/// What the process that will run an approved request finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    /// Approved and now taken: run it, once.
    Claimed,
    Pending,
    Rejected,
    Expired,
    /// Already taken, or approved for a different request.
    Unavailable,
}

/// What switching a database to sensitive will remove.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scrub {
    pub statements: i64,
    pub parameter_sets: i64,
}
impl Scrub {
    pub fn is_empty(self) -> bool {
        self.statements == 0 && self.parameter_sets == 0
    }
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn int(v: i64) -> Value {
    Value::Integer(v)
}
fn text(v: Option<&str>) -> Value {
    v.map_or(Value::Null, |s| Value::Text(s.into()))
}
fn opt_int(v: Option<u64>) -> Value {
    v.map_or(Value::Null, |n| {
        Value::Integer(n.min(i64::MAX as u64) as i64)
    })
}
fn get_int(row: &turso::Row, i: usize) -> Result<i64, String> {
    match row.get_value(i).map_err(error)? {
        Value::Integer(n) => Ok(n),
        other => Err(format!("Unexpected activity value {other:?}")),
    }
}
fn get_opt_int(row: &turso::Row, i: usize) -> Result<Option<i64>, String> {
    match row.get_value(i).map_err(error)? {
        Value::Integer(n) => Ok(Some(n)),
        Value::Null => Ok(None),
        other => Err(format!("Unexpected activity value {other:?}")),
    }
}
fn get_text(row: &turso::Row, i: usize) -> Result<String, String> {
    match row.get_value(i).map_err(error)? {
        Value::Text(s) => Ok(s),
        other => Err(format!("Unexpected activity value {other:?}")),
    }
}
fn get_opt_text(row: &turso::Row, i: usize) -> Result<Option<String>, String> {
    match row.get_value(i).map_err(error)? {
        Value::Text(s) => Ok(Some(s)),
        Value::Null => Ok(None),
        other => Err(format!("Unexpected activity value {other:?}")),
    }
}
/// Text no longer than [`MAX_TEXT`]; a longer value is not kept at all
/// rather than kept cut, so a rerun never uses a fragment.
fn bounded(v: Option<&str>) -> Option<&str> {
    v.filter(|s| s.len() <= MAX_TEXT)
}

const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS revision(id INTEGER PRIMARY KEY CHECK(id=1), value INTEGER NOT NULL)",
    "INSERT OR IGNORE INTO revision VALUES (1, 0)",
    "CREATE TABLE IF NOT EXISTS databases(path TEXT PRIMARY KEY, sensitive INTEGER NOT NULL, changed_ms INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS sessions(id INTEGER PRIMARY KEY, database TEXT NOT NULL, caller_key TEXT NOT NULL, caller TEXT NOT NULL, started_ms INTEGER NOT NULL, last_ms INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS sessions_by_database ON sessions(database, last_ms)",
    "CREATE TABLE IF NOT EXISTS actions(id INTEGER PRIMARY KEY, session INTEGER NOT NULL, database TEXT NOT NULL, command TEXT NOT NULL, write INTEGER NOT NULL, arguments TEXT, sql TEXT, parameters TEXT, attached INTEGER NOT NULL, pid INTEGER NOT NULL, process_start INTEGER NOT NULL, started_ms INTEGER NOT NULL, finished_ms INTEGER, state TEXT NOT NULL, rows INTEGER, changed INTEGER, delivery TEXT, elapsed_ms INTEGER, error_kind TEXT, error TEXT, approval INTEGER)",
    "CREATE INDEX IF NOT EXISTS actions_by_session ON actions(session, id)",
    "CREATE INDEX IF NOT EXISTS actions_by_database ON actions(database)",
    "CREATE TABLE IF NOT EXISTS approvals(id INTEGER PRIMARY KEY, action INTEGER NOT NULL, database TEXT NOT NULL, command TEXT NOT NULL, request TEXT, digest TEXT NOT NULL, caller TEXT NOT NULL, caller_key TEXT NOT NULL, requester_sid INTEGER, requester_tty TEXT, requested_ms INTEGER NOT NULL, expires_ms INTEGER NOT NULL, state TEXT NOT NULL, decided_by TEXT, decided_ms INTEGER)",
    "CREATE INDEX IF NOT EXISTS approvals_by_state ON approvals(state, database)",
    "CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL)",
];

const ACTION_COLUMNS: &str = "id, session, database, command, write, arguments, sql, parameters, attached, started_ms, finished_ms, state, rows, changed, delivery, elapsed_ms, error_kind, error, approval, pid, process_start";
const APPROVAL_COLUMNS: &str = "id, action, database, command, request, digest, caller, caller_key, requester_sid, requester_tty, requested_ms, expires_ms, state, decided_by, decided_ms";

/// Own this on one thread: every method blocks on engine work.
pub struct Store {
    connection: Connection,
    _database: Database,
    runtime: tokio::runtime::Runtime,
}
impl Store {
    /// Opens the store at [`default_path`], creating it and its private folder.
    pub fn open_default() -> Result<Self, String> {
        Self::open(&default_path()?)
    }
    pub fn open(path: &Path) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(error)?;
        let (database, connection) = runtime.block_on(open(path))?;
        Ok(Self {
            connection,
            _database: database,
            runtime,
        })
    }
    /// One IMMEDIATE transaction that also moves the store's revision on.
    fn write<T>(&self, f: impl AsyncFnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
        let c = &self.connection;
        self.runtime.block_on(async {
            c.execute("BEGIN IMMEDIATE", ()).await.map_err(error)?;
            let result = async {
                let value = f(c).await?;
                c.execute("UPDATE revision SET value = value + 1 WHERE id = 1", ())
                    .await
                    .map_err(error)?;
                Ok::<_, String>(value)
            }
            .await;
            match result {
                Ok(value) => {
                    c.execute("COMMIT", ())
                        .await
                        .map_err(|e| format!("Activity commit outcome unknown: {e}"))?;
                    Ok(value)
                }
                Err(e) => {
                    if !c.is_autocommit().unwrap_or(true) {
                        let _ = c.execute("ROLLBACK", ()).await;
                    }
                    Err(e)
                }
            }
        })
    }
    fn read<T>(&self, f: impl AsyncFnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
        self.runtime.block_on(f(&self.connection))
    }

    /// A stored setting, such as the approval PIN's verifier.
    pub fn setting(&self, key: &str) -> Result<Option<String>, String> {
        self.read(async |c| {
            let row = scalar_row(
                c,
                "SELECT value FROM settings WHERE key = ?1",
                vec![Value::Text(key.into())],
            )
            .await?;
            row.map(|r| get_text(&r, 0)).transpose()
        })
    }
    /// Stores `value` under `key`, or removes the setting when `None`.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<(), String> {
        self.write(async |c| {
            match value {
                Some(v) => c.execute(
                    "INSERT OR REPLACE INTO settings(key, value) VALUES (?1, ?2)",
                    vec![Value::Text(key.into()), Value::Text(v.into())],
                ),
                None => c.execute(
                    "DELETE FROM settings WHERE key = ?1",
                    vec![Value::Text(key.into())],
                ),
            }
            .await
            .map_err(error)?;
            Ok(())
        })
    }

    /// Changes whenever anything in the store does; cheap to poll.
    pub fn revision(&self) -> Result<i64, String> {
        self.read(async |c| scalar(c, "SELECT value FROM revision WHERE id = 1", vec![]).await)
    }

    /// Whether `database` keeps no SQL, parameters or arguments. A database
    /// the user never marked is sensitive.
    pub fn sensitive(&self, database: &str) -> Result<bool, String> {
        self.read(async |c| sensitive(c, database).await)
    }
    /// The databases the user marked as not sensitive.
    pub fn not_sensitive(&self) -> Result<Vec<String>, String> {
        self.read(async |c| {
            let mut rows = c
                .query(
                    "SELECT path FROM databases WHERE sensitive = 0 ORDER BY path",
                    (),
                )
                .await
                .map_err(error)?;
            let mut paths = vec![];
            while let Some(row) = rows.next().await.map_err(error)? {
                paths.push(get_text(&row, 0)?);
            }
            Ok(paths)
        })
    }
    /// What [`Self::set_sensitive`] would remove for `database`.
    pub fn scrub_counts(&self, database: &str) -> Result<Scrub, String> {
        self.read(async |c| {
            let p = || vec![Value::Text(database.into())];
            Ok(Scrub {
                statements: scalar(
                    c,
                    "SELECT count(*) FROM actions WHERE database = ?1 AND sql IS NOT NULL",
                    p(),
                )
                .await?,
                parameter_sets: scalar(
                    c,
                    "SELECT count(*) FROM actions WHERE database = ?1 AND parameters IS NOT NULL",
                    p(),
                )
                .await?,
            })
        })
    }
    /// Marks `database`; marking it sensitive also removes the SQL,
    /// parameters, arguments and error text already kept for it.
    pub fn set_sensitive(&self, database: &str, on: bool) -> Result<Scrub, String> {
        let removed = if on {
            self.scrub_counts(database)?
        } else {
            Scrub::default()
        };
        self.write(async |c| {
            let path = || Value::Text(database.into());
            c.execute(
                "INSERT OR REPLACE INTO databases(path, sensitive, changed_ms) VALUES (?1, ?2, ?3)",
                vec![path(), int(i64::from(on)), int(now_ms())],
            )
            .await
            .map_err(error)?;
            if on {
                c.execute(
                    "UPDATE actions SET sql = NULL, parameters = NULL, arguments = NULL, error = NULL WHERE database = ?1",
                    vec![path()],
                )
                .await
                .map_err(error)?;
                c.execute(
                    "UPDATE approvals SET request = NULL WHERE database = ?1 AND state <> 'pending'",
                    vec![path()],
                )
                .await
                .map_err(error)?;
            }
            Ok(())
        })?;
        Ok(removed)
    }

    /// Records an action before it runs, joining its caller's session.
    /// `pending` records one that waits for approval.
    pub fn begin(&self, action: &NewAction, caller: &Caller, pending: bool) -> Result<i64, String> {
        self.write(async |c| {
            let now = now_ms();
            let keep = !sensitive(c, action.database).await?;
            let session = join_session(c, action.database, caller, now).await?;
            let state = if pending { State::Pending } else { State::Running };
            c.execute(
                "INSERT INTO actions(session, database, command, write, arguments, sql, parameters, attached, pid, process_start, started_ms, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                vec![
                    int(session),
                    Value::Text(action.database.into()),
                    Value::Text(action.command.into()),
                    int(i64::from(action.write)),
                    text(bounded(action.arguments.filter(|_| keep))),
                    text(bounded(action.sql.filter(|_| keep))),
                    text(bounded(action.parameters.filter(|_| keep))),
                    int(i64::from(action.attached)),
                    int(i64::from(caller.pid)),
                    int(caller.start as i64),
                    int(now),
                    Value::Text(state.as_str().into()),
                ],
            )
            .await
            .map_err(error)?;
            scalar(c, "SELECT last_insert_rowid()", vec![]).await
        })
    }
    /// Marks a pending action as running once its approval is claimed.
    pub fn started(&self, action: i64) -> Result<(), String> {
        self.write(async |c| {
            c.execute(
                "UPDATE actions SET state = 'running' WHERE id = ?1 AND state = 'pending'",
                vec![int(action)],
            )
            .await
            .map_err(error)?;
            Ok(())
        })
    }
    /// Records how an action ended.
    pub fn finish(&self, action: i64, state: State, outcome: &Outcome) -> Result<(), String> {
        self.write(async |c| {
            let database = scalar_text(c, "SELECT database FROM actions WHERE id = ?1", vec![int(action)]).await?;
            let keep = !sensitive(c, &database).await?;
            c.execute(
                "UPDATE actions SET state = ?2, finished_ms = ?3, rows = ?4, changed = ?5, delivery = ?6, elapsed_ms = ?7, error_kind = ?8, error = ?9 WHERE id = ?1",
                vec![
                    int(action),
                    Value::Text(state.as_str().into()),
                    int(now_ms()),
                    opt_int(outcome.rows),
                    opt_int(outcome.changed),
                    text(outcome.delivery.as_deref()),
                    opt_int(outcome.elapsed_ms),
                    text(outcome.error_kind.as_deref()),
                    text(bounded(outcome.error.as_deref().filter(|_| keep))),
                ],
            )
            .await
            .map_err(error)?;
            Ok(())
        })
    }

    /// The latest sessions on `database`, newest first.
    pub fn sessions(&self, database: &str, limit: i64) -> Result<Vec<Session>, String> {
        self.read(async |c| {
            let mut rows = c
                .query(
                    "SELECT s.id, s.database, s.caller, s.started_ms, s.last_ms, \
                     (SELECT count(*) FROM actions a WHERE a.session = s.id), \
                     (SELECT count(*) FROM actions a WHERE a.session = s.id AND a.state IN ('failed','rejected','expired','interrupted')), \
                     (SELECT count(*) FROM actions a WHERE a.session = s.id AND a.state IN ('running','pending')) \
                     FROM sessions s WHERE s.database = ?1 ORDER BY s.last_ms DESC, s.id DESC LIMIT ?2",
                    vec![Value::Text(database.into()), int(limit)],
                )
                .await
                .map_err(error)?;
            let mut out = vec![];
            while let Some(row) = rows.next().await.map_err(error)? {
                out.push(Session {
                    id: get_int(&row, 0)?,
                    database: get_text(&row, 1)?,
                    caller: get_text(&row, 2)?,
                    started_ms: get_int(&row, 3)?,
                    last_ms: get_int(&row, 4)?,
                    actions: get_int(&row, 5)?,
                    failed: get_int(&row, 6)?,
                    open: get_int(&row, 7)?,
                });
            }
            Ok(out)
        })
    }
    /// One session's actions in order. A running action whose process has
    /// gone is reported as interrupted.
    pub fn actions(&self, session: i64) -> Result<Vec<Action>, String> {
        self.read(async |c| {
            let sql = format!(
                "SELECT {ACTION_COLUMNS} FROM actions WHERE session = ?1 ORDER BY id LIMIT {MAX_ACTIONS}"
            );
            let mut rows = c.query(&sql, vec![int(session)]).await.map_err(error)?;
            let mut out = vec![];
            while let Some(row) = rows.next().await.map_err(error)? {
                out.push(action(&row)?);
            }
            Ok(out)
        })
    }
    pub fn action(&self, id: i64) -> Result<Option<Action>, String> {
        self.read(async |c| {
            let sql = format!("SELECT {ACTION_COLUMNS} FROM actions WHERE id = ?1");
            let mut rows = c.query(&sql, vec![int(id)]).await.map_err(error)?;
            match rows.next().await.map_err(error)? {
                Some(row) => action(&row).map(Some),
                None => Ok(None),
            }
        })
    }

    /// Asks for approval of an already recorded pending action.
    pub fn request_approval(
        &self,
        action: i64,
        caller: &Caller,
        request: &str,
        digest: &str,
        wait: Duration,
    ) -> Result<i64, String> {
        self.write(async |c| {
            let row = scalar_row(
                c,
                "SELECT database, command FROM actions WHERE id = ?1 AND state = 'pending'",
                vec![int(action)],
            )
            .await?
            .ok_or("No pending action to approve")?;
            let (database, command) = (get_text(&row, 0)?, get_text(&row, 1)?);
            let now = now_ms();
            let expires = now.saturating_add(wait.as_millis().min(i64::MAX as u128) as i64);
            c.execute(
                "INSERT INTO approvals(action, database, command, request, digest, caller, caller_key, requester_sid, requester_tty, requested_ms, expires_ms, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'pending')",
                vec![
                    int(action),
                    Value::Text(database),
                    Value::Text(command),
                    Value::Text(request.into()),
                    Value::Text(digest.into()),
                    Value::Text(caller.label.clone()),
                    Value::Text(caller.process.clone()),
                    caller.sid.map_or(Value::Null, int),
                    text(caller.tty.as_deref()),
                    int(now),
                    int(expires),
                ],
            )
            .await
            .map_err(error)?;
            let id = scalar(c, "SELECT last_insert_rowid()", vec![]).await?;
            c.execute(
                "UPDATE actions SET approval = ?2 WHERE id = ?1",
                vec![int(action), int(id)],
            )
            .await
            .map_err(error)?;
            Ok(id)
        })
    }
    /// Approvals still waiting, oldest first; `None` lists every database.
    pub fn pending(&self, database: Option<&str>) -> Result<Vec<Approval>, String> {
        self.expire()?;
        self.read(async |c| {
            let sql = format!(
                "SELECT {APPROVAL_COLUMNS} FROM approvals WHERE state = 'pending' AND (?1 IS NULL OR database = ?1) ORDER BY id"
            );
            let mut rows = c.query(&sql, vec![text(database)]).await.map_err(error)?;
            let mut out = vec![];
            while let Some(row) = rows.next().await.map_err(error)? {
                out.push(approval(&row)?);
            }
            Ok(out)
        })
    }
    pub fn approval(&self, id: i64) -> Result<Option<Approval>, String> {
        self.expire()?;
        self.read(async |c| {
            let sql = format!("SELECT {APPROVAL_COLUMNS} FROM approvals WHERE id = ?1");
            let mut rows = c.query(&sql, vec![int(id)]).await.map_err(error)?;
            match rows.next().await.map_err(error)? {
                Some(row) => approval(&row).map(Some),
                None => Ok(None),
            }
        })
    }
    /// Approves or rejects a pending request. A terminal may not answer a
    /// request from its own session or from a process above it.
    pub fn decide(&self, id: i64, approve: bool, by: &Decider) -> Result<(), String> {
        self.expire()?;
        self.write(async |c| {
            let sql = format!("SELECT {APPROVAL_COLUMNS} FROM approvals WHERE id = ?1");
            let row = scalar_row(c, &sql, vec![int(id)])
                .await?
                .ok_or_else(|| format!("No approval request {id}"))?;
            let request = approval(&row)?;
            if request.state != ApprovalState::Pending {
                return Err(format!(
                    "Request {id} is already {}",
                    request.state.as_str()
                ));
            }
            // Only approving needs a person apart from the asker; stopping a
            // write is always safe.
            if let (true, Decider::Terminal { sid, ancestors }) = (approve, by) {
                if sid.is_some() && *sid == request.requester_sid {
                    return Err(
                        "This terminal session made the request; approve it from another terminal or the app"
                            .into(),
                    );
                }
                if ancestors.contains(&request.caller_key) {
                    return Err(
                        "The process that made the request cannot approve it; use another terminal or the app"
                            .into(),
                    );
                }
            }
            if let Decider::Requester(key) = by
                && (approve || *key != request.caller_key)
            {
                return Err("Only a person can approve, and only the asker can withdraw its own request".into());
            }
            let state = if approve { ApprovalState::Approved } else { ApprovalState::Rejected };
            let keep = !sensitive(c, &request.database).await?;
            c.execute(
                "UPDATE approvals SET state = ?2, decided_by = ?3, decided_ms = ?4, request = CASE WHEN ?5 THEN request END WHERE id = ?1",
                vec![
                    int(id),
                    Value::Text(state.as_str().into()),
                    Value::Text(by.label().into()),
                    int(now_ms()),
                    int(i64::from(keep)),
                ],
            )
            .await
            .map_err(error)?;
            if !approve {
                c.execute(
                    "UPDATE actions SET state = 'rejected', finished_ms = ?2 WHERE id = ?1 AND state = 'pending'",
                    vec![int(request.action), int(now_ms())],
                )
                .await
                .map_err(error)?;
            }
            Ok(())
        })
    }
    /// Takes an approved request for the one run it allows, if `digest`
    /// names the same request that was approved.
    pub fn claim(&self, id: i64, digest: &str) -> Result<Claim, String> {
        self.expire()?;
        self.write(async |c| {
            let row = scalar_row(
                c,
                "SELECT state, digest FROM approvals WHERE id = ?1",
                vec![int(id)],
            )
            .await?
            .ok_or_else(|| format!("No approval request {id}"))?;
            let (state, stored) = (ApprovalState::parse(&get_text(&row, 0)?), get_text(&row, 1)?);
            if stored != digest {
                return Ok(Claim::Unavailable);
            }
            Ok(match state {
                ApprovalState::Pending => Claim::Pending,
                ApprovalState::Rejected => Claim::Rejected,
                ApprovalState::Expired => Claim::Expired,
                ApprovalState::Claimed => Claim::Unavailable,
                ApprovalState::Approved => {
                    c.execute(
                        "UPDATE approvals SET state = 'claimed' WHERE id = ?1 AND state = 'approved'",
                        vec![int(id)],
                    )
                    .await
                    .map_err(error)?;
                    Claim::Claimed
                }
            })
        })
    }
    /// Expires requests past their time, and their actions.
    pub fn expire(&self) -> Result<(), String> {
        let now = now_ms();
        let due = self.read(async |c| {
            scalar(
                c,
                "SELECT count(*) FROM approvals WHERE state IN ('pending','approved') AND expires_ms <= ?1",
                vec![int(now)],
            )
            .await
        })?;
        if due == 0 {
            return Ok(());
        }
        self.write(async |c| {
            c.execute(
                "UPDATE actions SET state = 'expired', finished_ms = ?1 WHERE state = 'pending' AND approval IN (SELECT id FROM approvals WHERE state IN ('pending','approved') AND expires_ms <= ?1)",
                vec![int(now)],
            )
            .await
            .map_err(error)?;
            c.execute(
                "UPDATE approvals SET state = 'expired', request = CASE WHEN database IN (SELECT path FROM databases WHERE sensitive = 0) THEN request END WHERE state IN ('pending','approved') AND expires_ms <= ?1",
                vec![int(now)],
            )
            .await
            .map_err(error)?;
            Ok(())
        })
    }
}

async fn open(path: &Path) -> Result<(Database, Connection), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    private_dir(parent)?;
    let text = path
        .to_str()
        .ok_or("Non-UTF8 activity paths are unsupported")?;
    // Turso sets up the shared-WAL coordination file on first open; two
    // processes doing that at once can meet a half-written file. Opening is
    // short, so every open takes turns.
    let _opening = OpenLock::acquire(path)?;
    let created = create_private(path)?;
    let db = turso::Builder::new_local(text)
        .experimental_multiprocess_wal(true)
        .build()
        .await
        .map_err(error)?;
    let c = db.connect().map_err(error)?;
    c.busy_timeout(Duration::from_secs(5)).map_err(error)?;
    c.query_timeout(Duration::from_secs(5)).map_err(error)?;
    initialize(&c, created).await?;
    Ok((db, c))
}
/// An exclusive lock on `<store>.lock`, held while the store opens.
struct OpenLock(#[allow(dead_code)] std::fs::File);
impl OpenLock {
    fn acquire(path: &Path) -> Result<Self, String> {
        let mut name = path.as_os_str().to_owned();
        name.push(".lock");
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(PathBuf::from(name)).map_err(error)?;
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: flock on a descriptor this function owns; the lock ends
            // when the file closes.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
        }
        Ok(Self(file))
    }
}
/// Creates the store's folder for this user alone, or checks that it is.
fn private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = std::fs::metadata(dir).map_err(error)?;
        if meta.mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(error)?;
        }
    }
    Ok(())
}
fn create_private(path: &Path) -> Result<bool, String> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(error(e)),
    }
}
async fn initialize(c: &Connection, created: bool) -> Result<(), String> {
    let application = scalar(c, "PRAGMA application_id", vec![]).await?;
    let version = scalar(c, "PRAGMA user_version", vec![]).await?;
    if application == APPLICATION_ID && version == VERSION {
        // Tables added since the store was made are created now; each
        // statement does nothing when its object exists.
        c.execute("BEGIN IMMEDIATE", ()).await.map_err(error)?;
        for sql in SCHEMA {
            if let Err(e) = c.execute(sql, ()).await {
                let _ = c.execute("ROLLBACK", ()).await;
                return Err(error(e));
            }
        }
        return c.execute("COMMIT", ()).await.map(|_| ()).map_err(error);
    }
    // Only a new store, or one another process is creating right now, is set up.
    if !(application == 0 && version == 0) {
        return Err("Unsupported activity store; file preserved".into());
    }
    if !created {
        let tables = scalar(c, "SELECT count(*) FROM sqlite_schema", vec![]).await?;
        if tables > 0
            && scalar(
                c,
                "SELECT count(*) FROM sqlite_schema WHERE name = 'revision'",
                vec![],
            )
            .await?
                == 0
        {
            return Err("Unrelated database at the activity store's path; file preserved".into());
        }
    }
    c.execute("BEGIN IMMEDIATE", ()).await.map_err(error)?;
    let setup = async {
        for sql in SCHEMA {
            c.execute(sql, ()).await.map_err(error)?;
        }
        c.execute(&format!("PRAGMA application_id={APPLICATION_ID}"), ())
            .await
            .map_err(error)?;
        c.execute(&format!("PRAGMA user_version={VERSION}"), ())
            .await
            .map_err(error)?;
        Ok::<_, String>(())
    }
    .await;
    match setup {
        Ok(()) => c.execute("COMMIT", ()).await.map(|_| ()).map_err(error),
        Err(e) => {
            let _ = c.execute("ROLLBACK", ()).await;
            Err(e)
        }
    }
}
async fn scalar_row(
    c: &Connection,
    sql: &str,
    params: Vec<Value>,
) -> Result<Option<turso::Row>, String> {
    let mut rows = c.query(sql, params).await.map_err(error)?;
    let row = rows.next().await.map_err(error)?;
    while rows.next().await.map_err(error)?.is_some() {}
    Ok(row)
}
async fn scalar(c: &Connection, sql: &str, params: Vec<Value>) -> Result<i64, String> {
    let row = scalar_row(c, sql, params)
        .await?
        .ok_or("Missing activity value")?;
    get_int(&row, 0)
}
async fn scalar_text(c: &Connection, sql: &str, params: Vec<Value>) -> Result<String, String> {
    let row = scalar_row(c, sql, params)
        .await?
        .ok_or("Missing activity record")?;
    get_text(&row, 0)
}
async fn sensitive(c: &Connection, database: &str) -> Result<bool, String> {
    let row = scalar_row(
        c,
        "SELECT sensitive FROM databases WHERE path = ?1",
        vec![Value::Text(database.into())],
    )
    .await?;
    Ok(match row {
        Some(row) => get_int(&row, 0)? != 0,
        None => true,
    })
}
async fn join_session(
    c: &Connection,
    database: &str,
    caller: &Caller,
    now: i64,
) -> Result<i64, String> {
    let found = scalar_row(
        c,
        "SELECT id FROM sessions WHERE database = ?1 AND caller_key = ?2 ORDER BY id DESC LIMIT 1",
        vec![
            Value::Text(database.into()),
            Value::Text(caller.key.clone()),
        ],
    )
    .await?;
    if let Some(row) = found {
        let id = get_int(&row, 0)?;
        c.execute(
            "UPDATE sessions SET last_ms = ?2 WHERE id = ?1",
            vec![int(id), int(now)],
        )
        .await
        .map_err(error)?;
        return Ok(id);
    }
    c.execute(
        "INSERT INTO sessions(database, caller_key, caller, started_ms, last_ms) VALUES (?1, ?2, ?3, ?4, ?4)",
        vec![
            Value::Text(database.into()),
            Value::Text(caller.key.clone()),
            Value::Text(caller.label.clone()),
            int(now),
        ],
    )
    .await
    .map_err(error)?;
    let id = scalar(c, "SELECT last_insert_rowid()", vec![]).await?;
    // Keep the newest sessions per database, with their actions.
    let old = "SELECT id FROM sessions WHERE database = ?1 ORDER BY last_ms DESC, id DESC LIMIT 1000000 OFFSET ?2";
    let p = || vec![Value::Text(database.into()), int(MAX_SESSIONS)];
    c.execute(&format!("DELETE FROM approvals WHERE action IN (SELECT id FROM actions WHERE session IN ({old})) AND state <> 'pending'"), p())
        .await
        .map_err(error)?;
    c.execute(
        &format!(
            "DELETE FROM actions WHERE session IN ({old}) AND state NOT IN ('pending','running')"
        ),
        p(),
    )
    .await
    .map_err(error)?;
    c.execute(
        &format!(
            "DELETE FROM sessions WHERE id IN ({old}) AND id NOT IN (SELECT session FROM actions)"
        ),
        p(),
    )
    .await
    .map_err(error)?;
    Ok(id)
}
fn action(row: &turso::Row) -> Result<Action, String> {
    let mut state = State::parse(&get_text(row, 11)?);
    let (pid, start) = (get_int(row, 19)?, get_int(row, 20)?);
    if state == State::Running && !alive(pid as u32, start as u64) {
        state = State::Interrupted;
    }
    let unsigned = |i| get_opt_int(row, i).map(|v| v.map(|n| n.max(0) as u64));
    Ok(Action {
        id: get_int(row, 0)?,
        session: get_int(row, 1)?,
        database: get_text(row, 2)?,
        command: get_text(row, 3)?,
        write: get_int(row, 4)? != 0,
        arguments: get_opt_text(row, 5)?,
        sql: get_opt_text(row, 6)?,
        parameters: get_opt_text(row, 7)?,
        attached: get_int(row, 8)? != 0,
        started_ms: get_int(row, 9)?,
        finished_ms: get_opt_int(row, 10)?,
        state,
        outcome: Outcome {
            rows: unsigned(12)?,
            changed: unsigned(13)?,
            delivery: get_opt_text(row, 14)?,
            elapsed_ms: unsigned(15)?,
            error_kind: get_opt_text(row, 16)?,
            error: get_opt_text(row, 17)?,
        },
        approval: get_opt_int(row, 18)?,
    })
}
fn approval(row: &turso::Row) -> Result<Approval, String> {
    Ok(Approval {
        id: get_int(row, 0)?,
        action: get_int(row, 1)?,
        database: get_text(row, 2)?,
        command: get_text(row, 3)?,
        request: get_opt_text(row, 4)?,
        digest: get_text(row, 5)?,
        caller: get_text(row, 6)?,
        caller_key: get_text(row, 7)?,
        requester_sid: get_opt_int(row, 8)?,
        requester_tty: get_opt_text(row, 9)?,
        requested_ms: get_int(row, 10)?,
        expires_ms: get_int(row, 11)?,
        state: ApprovalState::parse(&get_text(row, 12)?),
        decided_by: get_opt_text(row, 13)?,
        decided_ms: get_opt_int(row, 14)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(key: &str) -> Caller {
        let pid = std::process::id();
        Caller {
            key: key.into(),
            process: key.into(),
            label: "test".into(),
            pid,
            start: process_start(pid).unwrap(),
            sid: Some(1),
            tty: None,
        }
    }
    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state/activity.db")).unwrap();
        (dir, store)
    }
    fn query<'a>(database: &'a str, sql: &'a str) -> NewAction<'a> {
        NewAction {
            database,
            command: "query",
            sql: Some(sql),
            parameters: Some("[1]"),
            arguments: Some(r#"{"sql":"x"}"#),
            ..Default::default()
        }
    }

    #[test]
    fn a_database_is_sensitive_until_marked_and_keeps_no_sql_until_then() {
        let (_dir, store) = store();
        let me = caller("proc:1:1");
        assert!(store.sensitive("/db").unwrap());
        let hidden = store.begin(&query("/db", "SELECT 1"), &me, false).unwrap();
        let failure = Outcome {
            error_kind: Some("Input".into()),
            error: Some("near 'x': secret".into()),
            ..Default::default()
        };
        store.finish(hidden, State::Failed, &failure).unwrap();
        let kept = store.action(hidden).unwrap().unwrap();
        assert_eq!(
            (kept.sql, kept.parameters, kept.arguments),
            (None, None, None)
        );
        assert_eq!(kept.outcome.error, None);
        assert_eq!(kept.outcome.error_kind.as_deref(), Some("Input"));
        assert_eq!(kept.state, State::Failed);

        store.set_sensitive("/db", false).unwrap();
        let shown = store.begin(&query("/db", "SELECT 2"), &me, false).unwrap();
        store
            .finish(
                shown,
                State::Done,
                &Outcome {
                    rows: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let kept = store.action(shown).unwrap().unwrap();
        assert_eq!(kept.sql.as_deref(), Some("SELECT 2"));
        assert_eq!(kept.parameters.as_deref(), Some("[1]"));
        // One caller is one session.
        assert_eq!(kept.session, store.action(hidden).unwrap().unwrap().session);
        let sessions = store.sessions("/db", 10).unwrap();
        assert_eq!(
            (sessions.len(), sessions[0].actions, sessions[0].failed),
            (1, 2, 1)
        );

        assert_eq!(
            store.scrub_counts("/db").unwrap(),
            Scrub {
                statements: 1,
                parameter_sets: 1
            }
        );
        let removed = store.set_sensitive("/db", true).unwrap();
        assert_eq!(
            removed,
            Scrub {
                statements: 1,
                parameter_sets: 1
            }
        );
        let kept = store.action(shown).unwrap().unwrap();
        assert_eq!((kept.sql, kept.parameters), (None, None));
        assert!(store.scrub_counts("/db").unwrap().is_empty());
    }

    #[test]
    fn an_approval_runs_once_for_the_request_it_names() {
        let (_dir, store) = store();
        let me = caller("proc:9:9");
        let action = store
            .begin(&query("/db", "DELETE FROM t"), &me, true)
            .unwrap();
        let id = store
            .request_approval(
                action,
                &me,
                r#"{"sql":"DELETE FROM t"}"#,
                "abc",
                Duration::from_secs(60),
            )
            .unwrap();
        assert_eq!(store.pending(Some("/db")).unwrap().len(), 1);
        assert_eq!(store.claim(id, "abc").unwrap(), Claim::Pending);
        // The requester's own terminal session and process tree are refused.
        let own_session = Decider::Terminal {
            sid: Some(1),
            ancestors: vec![],
        };
        assert!(store.decide(id, true, &own_session).is_err());
        let own_tree = Decider::Terminal {
            sid: Some(2),
            ancestors: vec!["proc:9:9".into()],
        };
        assert!(store.decide(id, true, &own_tree).is_err());
        store
            .decide(
                id,
                true,
                &Decider::Terminal {
                    sid: Some(2),
                    ancestors: vec![],
                },
            )
            .unwrap();
        assert!(store.decide(id, false, &Decider::App).is_err());
        // A sensitive database keeps the request only until it is decided.
        assert_eq!(store.approval(id).unwrap().unwrap().request, None);
        assert_eq!(store.claim(id, "other").unwrap(), Claim::Unavailable);
        assert_eq!(store.claim(id, "abc").unwrap(), Claim::Claimed);
        assert_eq!(store.claim(id, "abc").unwrap(), Claim::Unavailable);
        assert!(store.pending(None).unwrap().is_empty());
    }

    #[test]
    fn rejected_and_expired_requests_settle_their_actions() {
        let (_dir, store) = store();
        let me = caller("proc:3:3");
        let rejected = store
            .begin(&query("/db", "DELETE FROM t"), &me, true)
            .unwrap();
        let id = store
            .request_approval(rejected, &me, "{}", "d", Duration::from_secs(60))
            .unwrap();
        store.decide(id, false, &Decider::App).unwrap();
        assert_eq!(store.claim(id, "d").unwrap(), Claim::Rejected);
        assert_eq!(
            store.action(rejected).unwrap().unwrap().state,
            State::Rejected
        );

        let expired = store
            .begin(&query("/db", "DELETE FROM t"), &me, true)
            .unwrap();
        let id = store
            .request_approval(expired, &me, "{}", "e", Duration::ZERO)
            .unwrap();
        assert_eq!(store.claim(id, "e").unwrap(), Claim::Expired);
        assert_eq!(
            store.action(expired).unwrap().unwrap().state,
            State::Expired
        );
        assert!(store.decide(id, true, &Decider::App).is_err());
    }

    #[test]
    fn a_running_action_whose_process_is_gone_reads_as_interrupted() {
        let (_dir, store) = store();
        let gone = Caller {
            pid: u32::MAX - 1,
            start: 1,
            ..caller("proc:x")
        };
        let id = store
            .begin(&query("/db", "SELECT 1"), &gone, false)
            .unwrap();
        assert_eq!(store.action(id).unwrap().unwrap().state, State::Interrupted);
    }

    #[test]
    fn two_handles_share_the_store_and_its_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("activity.db");
        let first = Store::open(&path).unwrap();
        let second = Store::open(&path).unwrap();
        let before = second.revision().unwrap();
        first.set_sensitive("/db", false).unwrap();
        assert!(second.revision().unwrap() > before);
        assert!(!second.sensitive("/db").unwrap());
    }
}
