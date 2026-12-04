//! The app's view of the activity store: what the command-line tool did to
//! each database, and which databases are sensitive. A worker thread owns the store, so drawing never waits on it.
//! It checks the store's revision every second and asks for a repaint when
//! anything changed, so the chat's history follows the CLI as it runs.
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};
use tursobench_db::activity::{Action, Session, Store};

const POLL: Duration = Duration::from_secs(1);
/// Sessions listed for one database.
const SESSIONS: i64 = 100;

enum Request {
    Sessions(String),
    Actions(i64),
    Sensitive(String),
}
enum Reply {
    Revision(i64),
    Sessions(String, Vec<Session>),
    Actions(i64, Vec<Action>),
    Sensitive(String, bool),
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
    asked: std::collections::HashSet<String>,
    sessions: HashMap<String, Cached<Vec<Session>>>,
    actions: HashMap<i64, Cached<Vec<Action>>>,
    sensitive: HashMap<String, Cached<bool>>,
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
            sensitive: HashMap::new(),
            error: None,
        }
    }
    /// Whether a store is being read at all.
    pub fn available(&self) -> bool {
        self.requests.is_some()
    }
    fn ask(&mut self, key: String, request: Request) {
        if let Some(requests) = &self.requests
            && self.asked.insert(key)
            && requests.send(request).is_err()
        {
            self.requests = None;
        }
    }
    /// Takes the worker's answers; call once a frame.
    pub fn poll(&mut self) {
        while let Ok(reply) = self.replies.try_recv() {
            match reply {
                Reply::Revision(revision) => {
                    self.revision = revision;
                    // A failed request is asked again only once the store changes.
                    self.asked.clear();
                }
                Reply::Sessions(database, value) => {
                    self.asked.remove(&format!("sessions:{database}"));
                    self.sessions.insert(
                        database,
                        Cached {
                            revision: self.revision,
                            value,
                        },
                    );
                }
                Reply::Actions(session, value) => {
                    self.asked.remove(&format!("actions:{session}"));
                    self.actions.insert(
                        session,
                        Cached {
                            revision: self.revision,
                            value,
                        },
                    );
                }
                Reply::Sensitive(database, value) => {
                    self.asked.remove(&format!("sensitive:{database}"));
                    self.sensitive.insert(
                        database,
                        Cached {
                            revision: self.revision,
                            value,
                        },
                    );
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
    /// Whether `database` keeps no SQL or parameters; sensitive until known.
    pub fn sensitive(&mut self, database: &str) -> bool {
        if self.requests.is_none() {
            return true;
        }
        if self.stale(self.sensitive.get(database)) {
            self.ask(
                format!("sensitive:{database}"),
                Request::Sensitive(database.into()),
            );
        }
        self.sensitive.get(database).is_none_or(|c| c.value)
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
        // The store is created by the first command that needs it, never
        // just by starting the app.
        if store.is_none() && path.exists() {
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
        Request::Sensitive(database) => store
            .sensitive(&database)
            .map_or_else(failed, |s| Reply::Sensitive(database, s)),
    }
}
/// Answers while no store exists yet: nothing recorded, every database sensitive.
fn empty(request: Request) -> Reply {
    match request {
        Request::Sessions(database) => Reply::Sessions(database, vec![]),
        Request::Actions(session) => Reply::Actions(session, vec![]),
        Request::Sensitive(database) => Reply::Sensitive(database, true),
    }
}
