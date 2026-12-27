//! Attaching to the running app. A database the app has open is reserved
//! by the app's session, so the CLI cannot open it; instead it hands the
//! whole command to the app, which runs it on its own session with the same
//! code ([`crate::exec::run`]) and sends the report back.
//!
//! The app listens on `control-<pid>.sock` in this user's private runtime
//! folder (`$XDG_RUNTIME_DIR/tursobench`, mode 0700; the socket is 0600) and
//! serves only peers with this user's UID. One connection carries one JSON
//! request line and one JSON reply line.
use crate::{
    args::Invocation,
    exec::{self, Context},
    report::Report,
    target::Target,
};
use serde_json::{Value as Json, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tursobench_core::{Access, EventKind, Failure};
use tursobench_db::{Operation, remote::Remote};

const PREFIX: &str = "control-";
const MAX_REQUEST: u64 = 4 * 1024 * 1024;
const MAX_REPLY: u64 = 64 * 1024 * 1024;
/// How long a probe waits for an app to say which databases it holds.
const PROBE: Duration = Duration::from_secs(1);

fn uid() -> u32 {
    // SAFETY: getuid cannot fail and only reads this process's credentials.
    unsafe { libc::getuid() }
}

/// This user's private runtime folder, created 0700 when missing.
pub fn runtime_dir() -> io::Result<PathBuf> {
    let dir = match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(root) => PathBuf::from(root).join("tursobench"),
        None => std::env::temp_dir().join(format!("tursobench-{}", uid())),
    };
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = std::fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} must be a private folder owned by this user",
            dir.display()
        )));
    }
    Ok(dir)
}

/// One database the app has open, by its canonical path.
#[derive(Clone)]
pub struct Entry {
    pub database: String,
    pub remote: Remote,
}

/// The databases the app offers; it replaces the list as sessions open and close.
#[derive(Default)]
pub struct Shared {
    entries: Mutex<Vec<Entry>>,
}
impl Shared {
    pub fn set(&self, entries: Vec<Entry>) {
        *self.entries.lock().unwrap() = entries;
    }
    pub fn databases(&self) -> Vec<String> {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .map(|e| e.database.clone())
            .collect()
    }
    pub fn find(&self, database: &str) -> Option<Remote> {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .find(|e| e.database == database && !e.remote.closing())
            .map(|e| e.remote.clone())
    }
}

/// The app's session, as a target for commands it runs for the CLI.
pub struct AppTarget {
    pub remote: Remote,
    pub timeout: Duration,
}
impl AppTarget {
    /// The app keeps its own statement limit, so a shorter one given with the
    /// command ends its requests instead.
    fn new(remote: Remote, timeout: Duration, invocation: &Invocation) -> Self {
        let limit = invocation
            .given("statement-timeout")
            .then(|| invocation.size("statement-timeout", 0..=3_600_000).ok())
            .flatten()
            .filter(|ms| *ms > 0)
            .map(|ms| Duration::from_millis(ms as u64));
        Self {
            remote,
            timeout: limit.map_or(timeout, |l| l.min(timeout)),
        }
    }
}
impl Target for AppTarget {
    fn call(&self, operation: Operation) -> Result<Vec<EventKind>, Failure> {
        self.remote.call(operation, self.timeout)
    }
    fn access(&self) -> Access {
        self.remote.access()
    }
    fn attached(&self) -> bool {
        true
    }
}

/// The listening socket; dropping it stops serving and removes the socket.
pub struct Server {
    path: PathBuf,
    stop: Arc<AtomicBool>,
}
impl Server {
    pub fn start(shared: Arc<Shared>) -> io::Result<Self> {
        Self::start_in(&runtime_dir()?, shared)
    }
    /// Serves from `dir`, checking approvals in the default activity store.
    pub fn start_in(dir: &Path, shared: Arc<Shared>) -> io::Result<Self> {
        let store = tursobench_db::activity::default_path().map_err(io::Error::other)?;
        Self::start_with_store(dir, shared, store)
    }
    /// Serves from `dir`, checking approvals in the store at `store`.
    pub fn start_with_store(dir: &Path, shared: Arc<Shared>, store: PathBuf) -> io::Result<Self> {
        let store = Arc::new(store);
        let path = dir.join(format!("{PREFIX}{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        std::thread::Builder::new()
            .name("cli-control".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stopping.load(Ordering::Acquire) {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    let shared = shared.clone();
                    let store = store.clone();
                    let _ = std::thread::Builder::new()
                        .name("cli-control-call".into())
                        .spawn(move || serve(stream, &shared, &store));
                }
            })?;
        Ok(Self { path, stop })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake the accept loop so it sees the stop.
        let _ = UnixStream::connect(&self.path);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The UID of the process at the other end.
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: SO_PEERCRED fills a ucred of the size given, on a descriptor we own.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut size,
        )
    };
    (result == 0).then_some(credentials.uid)
}

fn read_line(stream: &UnixStream, limit: u64) -> io::Result<String> {
    let mut line = String::new();
    BufReader::new(stream.take(limit)).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(io::Error::other("Incomplete or oversized message"));
    }
    Ok(line)
}

fn serve(mut stream: UnixStream, shared: &Shared, store: &Path) {
    if peer_uid(&stream) != Some(uid()) {
        return;
    }
    let Ok(line) = read_line(&stream, MAX_REQUEST) else {
        return;
    };
    let reply = match serde_json::from_str::<Json>(&line) {
        Ok(request) => answer(&request, shared, store),
        Err(e) => json!({"error": e.to_string()}),
    };
    let _ = writeln!(stream, "{reply}");
}

fn answer(request: &Json, shared: &Shared, store: &Path) -> Json {
    match request["op"].as_str() {
        Some("hello") => json!({
            "pid": std::process::id(),
            "version": env!("CARGO_PKG_VERSION"),
            "databases": shared.databases(),
        }),
        Some("run") => {
            let database = request["database"].as_str().unwrap_or_default().to_owned();
            let Some(remote) = shared.find(&database) else {
                return json!({"missing": true});
            };
            let invocation = match Invocation::from_json(&request["invocation"]) {
                Ok(i) => i,
                Err(e) => return json!({"error": e}),
            };
            let timeout =
                Duration::from_secs(request["timeout"].as_u64().unwrap_or(60).clamp(1, 86_400));
            let context = Context {
                database,
                sensitive: request["sensitive"].as_bool().unwrap_or(true),
            };
            let report = if crate::writes::is_write(&invocation) {
                approved(
                    &invocation,
                    request["approval"].as_i64(),
                    shared,
                    store,
                    remote,
                    timeout,
                    &context,
                )
            } else {
                exec::run(
                    &invocation,
                    &AppTarget::new(remote, timeout, &invocation),
                    &context,
                )
            };
            json!({"report": report.to_wire()})
        }
        _ => json!({"error": "Unknown request"}),
    }
}

/// Runs a write only with an approval this server claims itself for the
/// exact command it received, once the app holds the database read/write.
fn approved(
    invocation: &Invocation,
    approval: Option<i64>,
    shared: &Shared,
    store: &Path,
    mut remote: Remote,
    timeout: Duration,
    context: &Context,
) -> Report {
    let report = Report::new(invocation.command.name, Some(&context.database));
    let Some(id) = approval else {
        return report.refused("A write needs a person's approval first");
    };
    // The app may hold the database read-only; the person can reopen it
    // read/write from the approval card, and the write waits for that.
    let started = std::time::Instant::now();
    while remote.access() != Access::ReadWrite {
        if started.elapsed() >= timeout {
            return report.refused(format!(
                "TursoBench has this database open read-only. Reopen it read/write there, then run the same command with --approval {id}"
            ));
        }
        std::thread::sleep(Duration::from_millis(250));
        if let Some(current) = shared.find(&context.database) {
            remote = current;
        }
    }
    let claim = tursobench_db::activity::Store::open(store)
        .and_then(|s| s.claim(id, &crate::approve::digest(invocation, &context.database)));
    match claim {
        Ok(tursobench_db::activity::Claim::Claimed) => {}
        Ok(other) => return report.refused(format!("Approval #{id} cannot be used: {other:?}")),
        Err(e) => return report.failed(Failure::input(e)),
    }
    let target = AppTarget::new(remote, timeout, invocation);
    match crate::writes::run_approved(invocation, &target, report.clone()) {
        Ok(report) => report,
        Err(step) => step.into_report(report),
    }
}

/// A running app that has the database open.
pub struct Attachment {
    socket: PathBuf,
    pub pid: u32,
}

fn exchange(
    socket: &Path,
    request: &Json,
    timeout: Option<Duration>,
    limit: u64,
) -> io::Result<Json> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(Some(PROBE))?;
    writeln!(stream, "{request}")?;
    let line = read_line(&stream, limit)?;
    serde_json::from_str(&line).map_err(io::Error::other)
}

/// The running app that holds `database`, if any.
pub fn find(database: &str) -> Option<Attachment> {
    find_in(&runtime_dir().ok()?, database)
}
pub fn find_in(dir: &Path, database: &str) -> Option<Attachment> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix(PREFIX))
            .and_then(|n| n.strip_suffix(".sock"))
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let socket = entry.path();
        match exchange(&socket, &json!({"op": "hello"}), Some(PROBE), MAX_REQUEST) {
            Ok(hello) => {
                let held = hello["databases"]
                    .as_array()
                    .is_some_and(|d| d.iter().any(|d| d.as_str() == Some(database)));
                if held {
                    return Some(Attachment { socket, pid });
                }
            }
            // A socket whose app has exited is left behind only by a crash.
            Err(_) if !Path::new(&format!("/proc/{pid}")).exists() => {
                let _ = std::fs::remove_file(&socket);
            }
            Err(_) => {}
        }
    }
    None
}

impl Attachment {
    /// Runs the command in the app; `None` when the app no longer holds the
    /// database, so the caller can open it itself.
    pub fn run(
        &self,
        invocation: &Invocation,
        context: &Context,
        timeout: Duration,
    ) -> Option<Report> {
        self.send(invocation, context, timeout, None)
    }
    /// Hands an approved write to the app, which claims the approval itself.
    pub fn run_approved(
        &self,
        invocation: &Invocation,
        context: &Context,
        timeout: Duration,
        approval: i64,
    ) -> Option<Report> {
        self.send(invocation, context, timeout, Some(approval))
    }
    fn send(
        &self,
        invocation: &Invocation,
        context: &Context,
        timeout: Duration,
        approval: Option<i64>,
    ) -> Option<Report> {
        let request = json!({
            "approval": approval,
            "op": "run",
            "database": context.database,
            "invocation": invocation.to_json(),
            "sensitive": context.sensitive,
            "timeout": timeout.as_secs(),
        });
        // An approved write may first wait for the database to be reopened read/write.
        let wait = timeout
            .saturating_mul(if approval.is_some() { 2 } else { 1 })
            .saturating_add(Duration::from_secs(10));
        let report = Report::new(invocation.command.name, Some(&context.database));
        match exchange(&self.socket, &request, Some(wait), MAX_REPLY) {
            Ok(reply) if reply["missing"].as_bool() == Some(true) => None,
            Ok(reply) => Some(match reply.get("report") {
                Some(wire) => {
                    Report::from_wire(wire).unwrap_or_else(|e| report.failed(Failure::input(e)))
                }
                None => report.failed(Failure::input(
                    reply["error"]
                        .as_str()
                        .unwrap_or("The app could not run the command")
                        .to_owned(),
                )),
            }),
            Err(e) => Some(report.failed(Failure {
                kind: tursobench_core::ErrorKind::Interrupted,
                message: format!("TursoBench (pid {}) did not answer: {e}", self.pid),
            })),
        }
    }
}
