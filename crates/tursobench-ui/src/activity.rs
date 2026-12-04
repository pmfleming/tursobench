//! The app's view of the activity store: what the command-line tool did to
//! each database, the writes waiting for approval, and which databases are
//! sensitive. A worker thread owns the store, so drawing never waits on it.
//! It checks the store's revision every second and asks for a repaint when
//! anything changed, so the chat's history and approval cards follow the CLI.
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};
use tursobench_db::activity::{Action, Approval, Decider, Scrub, Session, Store};

const POLL: Duration = Duration::from_secs(1);
/// Sessions listed for one database.
const SESSIONS: i64 = 100;

enum Request {
    Sessions(String),
    Actions(i64),
    Pending,
    Flags,
    Decide { id: i64, approve: bool },
    SetSensitive { database: String, on: bool },
    ScrubCounts(String),
}
enum Reply {
    Revision(i64),
    Sessions(String, Vec<Session>),
    Actions(i64, Vec<Action>),
    Pending(Vec<Approval>),
    /// The databases marked not sensitive.
    Flags(Vec<String>),
    Decided(i64, Result<(), String>),
    ScrubCounts(String, Scrub),
    Failed(String),
}

/// A cached answer and the store revision it reflects.
struct Cached<T> {
    revision: i64,
    value: T,
}

pub struct Activity {
    requests: Option<Sender<Request>>,
    replies: Receiver<Reply>,
    revision: i64,
    /// Keys asked for and not yet answered, so a frame asks only once.
    asked: HashSet<String>,
    sessions: HashMap<String, Cached<Vec<Session>>>,
    actions: HashMap<i64, Cached<Vec<Action>>>,
    pending: Option<Cached<Vec<Approval>>>,
    /// Databases marked not sensitive; every other database is sensitive.
    open: Option<Cached<HashSet<String>>>,
    /// Databases that became sensitive since the app last asked.
    closed: Vec<String>,
    scrub: HashMap<String, Scrub>,
    decided: HashMap<i64, Result<(), String>>,
    pub error: Option<String>,
}

impl Activity {
    pub fn start(wake: impl Fn() + Send + 'static) -> Self {
        let path = if cfg!(test) {
            Err("The activity store is not used in UI tests".into())
        } else {
            tursobench_db::activity::default_path()
        };
        Self::start_path(path, wake)
    }
    pub fn start_path(path: Result<PathBuf, String>, wake: impl Fn() + Send + 'static) -> Self {
        let (requests, inbox) = mpsc::channel();
        let (outbox, replies) = mpsc::channel();
        let requests = match path {
            Ok(path) => std::thread::Builder::new()
                .name("activity".into())
                .spawn(move || worker(path, inbox, outbox, wake))
                .ok()
                .map(|_| requests),
            Err(_) => None,
        };
        Self {
            requests,
            replies,
            revision: -1,
            asked: Default::default(),
            sessions: HashMap::new(),
            actions: HashMap::new(),
            pending: None,
            open: None,
            closed: vec![],
            scrub: HashMap::new(),
            decided: HashMap::new(),
            error: None,
        }
    }
    /// Whether a store is being read at all.
    pub fn available(&self) -> bool {
        self.requests.is_some()
    }
    fn send(&mut self, request: Request) {
        if let Some(requests) = &self.requests
            && requests.send(request).is_err()
        {
            self.requests = None;
        }
    }
    fn ask(&mut self, key: String, request: Request) {
        if self.requests.is_some() && self.asked.insert(key) {
            self.send(request);
        }
    }
    /// Takes the worker's answers; call once a frame.
    pub fn poll(&mut self) {
        while let Ok(reply) = self.replies.try_recv() {
            let revision = self.revision;
            match reply {
                Reply::Revision(now) => {
                    self.revision = now;
                    self.error = None;
                    // A failed request is asked again only once the store changes.
                    self.asked.clear();
                    // Sensitivity changes are noticed even where nothing asks.
                    self.ask("flags".into(), Request::Flags);
                }
                Reply::Sessions(database, value) => {
                    self.asked.remove(&format!("sessions:{database}"));
                    self.sessions.insert(database, Cached { revision, value });
                }
                Reply::Actions(session, value) => {
                    self.asked.remove(&format!("actions:{session}"));
                    self.actions.insert(session, Cached { revision, value });
                }
                Reply::Pending(value) => {
                    self.asked.remove("pending");
                    self.pending = Some(Cached { revision, value });
                }
                Reply::Flags(paths) => {
                    self.asked.remove("flags");
                    let now: HashSet<String> = paths.into_iter().collect();
                    if let Some(before) = &self.open {
                        self.closed.extend(before.value.difference(&now).cloned());
                    }
                    self.open = Some(Cached {
                        revision,
                        value: now,
                    });
                }
                Reply::Decided(id, result) => {
                    self.asked.remove(&format!("decide:{id}"));
                    self.decided.insert(id, result);
                }
                Reply::ScrubCounts(database, scrub) => {
                    self.asked.remove(&format!("scrub:{database}"));
                    self.scrub.insert(database, scrub);
                }
                Reply::Failed(error) => self.error = Some(error),
            }
        }
    }
    fn stale<T>(&self, cached: Option<&Cached<T>>) -> bool {
        cached.is_none_or(|c| c.revision != self.revision)
    }
    /// The latest sessions on `database`, asking again when the store changed.
    pub fn sessions(&mut self, database: &str) -> Option<&[Session]> {
        if self.stale(self.sessions.get(database)) {
            self.ask(
                format!("sessions:{database}"),
                Request::Sessions(database.into()),
            );
        }
        self.sessions.get(database).map(|c| c.value.as_slice())
    }
    pub fn actions(&mut self, session: i64) -> Option<&[Action]> {
        if self.stale(self.actions.get(&session)) {
            self.ask(format!("actions:{session}"), Request::Actions(session));
        }
        self.actions.get(&session).map(|c| c.value.as_slice())
    }
    /// Writes waiting for approval on `database`.
    pub fn pending(&mut self, database: &str) -> Vec<Approval> {
        if self.stale(self.pending.as_ref()) {
            self.ask("pending".into(), Request::Pending);
        }
        self.pending
            .as_ref()
            .map(|c| {
                c.value
                    .iter()
                    .filter(|a| a.database == database)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
    pub fn decide(&mut self, id: i64, approve: bool) {
        self.decided.remove(&id);
        self.ask(format!("decide:{id}"), Request::Decide { id, approve });
    }
    /// The outcome of the last decision on `id`, once known.
    pub fn decision(&self, id: i64) -> Option<&Result<(), String>> {
        self.decided.get(&id)
    }
    /// Whether `database` keeps no SQL or parameters; sensitive until known.
    pub fn sensitive(&mut self, database: &str) -> bool {
        if self.requests.is_none() {
            return true;
        }
        if self.open.is_none() {
            self.ask("flags".into(), Request::Flags);
        }
        self.open
            .as_ref()
            .is_none_or(|c| !c.value.contains(database))
    }
    /// Databases that became sensitive since the last call, by canonical path.
    pub fn newly_sensitive(&mut self) -> Vec<String> {
        std::mem::take(&mut self.closed)
    }
    /// What marking `database` sensitive would remove from the store; asks once.
    pub fn scrub_counts(&mut self, database: &str) -> Option<Scrub> {
        if !self.scrub.contains_key(database) {
            self.ask(
                format!("scrub:{database}"),
                Request::ScrubCounts(database.into()),
            );
        }
        self.scrub.get(database).copied()
    }
    pub fn forget_scrub_counts(&mut self, database: &str) {
        self.scrub.remove(database);
    }
    pub fn set_sensitive(&mut self, database: &str, on: bool) {
        self.scrub.remove(database);
        if let Some(open) = &mut self.open {
            if on {
                open.value.remove(database);
            } else {
                open.value.insert(database.into());
            }
        }
        self.send(Request::SetSensitive {
            database: database.into(),
            on,
        });
    }
}

fn worker(path: PathBuf, inbox: Receiver<Request>, outbox: Sender<Reply>, wake: impl Fn()) {
    let mut store: Option<Store> = None;
    let mut revision = None;
    let mut checked = Instant::now() - POLL;
    loop {
        let request = match inbox.recv_timeout(POLL.saturating_sub(checked.elapsed())) {
            Ok(request) => Some(request),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // The store is created by the first command or setting that needs
        // it, never just by starting the app.
        let creating = matches!(request, Some(Request::SetSensitive { .. }));
        if store.is_none() && (creating || path.exists()) {
            match Store::open(&path) {
                Ok(s) => store = Some(s),
                Err(e) => {
                    let _ = outbox.send(Reply::Failed(e));
                    wake();
                }
            }
        }
        if let Some(request) = request {
            let reply = match &store {
                Some(store) => answer(store, request),
                None => empty(request),
            };
            if outbox.send(reply).is_err() {
                return;
            }
            wake();
        }
        if checked.elapsed() >= POLL {
            checked = Instant::now();
            if let Some(store) = &store
                && let Ok(now) = store.revision()
                && revision != Some(now)
            {
                revision = Some(now);
                if outbox.send(Reply::Revision(now)).is_err() {
                    return;
                }
                wake();
            }
        }
    }
}
fn answer(store: &Store, request: Request) -> Reply {
    let failed = Reply::Failed;
    match request {
        Request::Sessions(database) => store
            .sessions(&database, SESSIONS)
            .map_or_else(failed, |s| Reply::Sessions(database, s)),
        Request::Actions(session) => store
            .actions(session)
            .map_or_else(failed, |a| Reply::Actions(session, a)),
        Request::Pending => store.pending(None).map_or_else(failed, Reply::Pending),
        Request::Flags => store.not_sensitive().map_or_else(failed, Reply::Flags),
        Request::Decide { id, approve } => {
            Reply::Decided(id, store.decide(id, approve, &Decider::App))
        }
        Request::SetSensitive { database, on } => match store.set_sensitive(&database, on) {
            Ok(_) => store.not_sensitive().map_or_else(failed, Reply::Flags),
            Err(e) => Reply::Failed(e),
        },
        Request::ScrubCounts(database) => store
            .scrub_counts(&database)
            .map_or_else(failed, |s| Reply::ScrubCounts(database, s)),
    }
}
/// Answers while no store exists yet: nothing recorded, every database sensitive.
fn empty(request: Request) -> Reply {
    match request {
        Request::Sessions(database) => Reply::Sessions(database, vec![]),
        Request::Actions(session) => Reply::Actions(session, vec![]),
        Request::Pending => Reply::Pending(vec![]),
        Request::Flags | Request::SetSensitive { .. } => Reply::Flags(vec![]),
        Request::Decide { id, .. } => {
            Reply::Decided(id, Err("No approval requests are recorded".into()))
        }
        Request::ScrubCounts(database) => Reply::ScrubCounts(database, Scrub::default()),
    }
}
