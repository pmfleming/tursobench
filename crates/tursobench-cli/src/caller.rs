//! Who is running this command, as far as `/proc` can tell.
//!
//! Commands from one caller (an agent's process, normally) form one session
//! in the app's history. Shells and wrappers between the CLI and that
//! process are skipped. This is a label for people, not authentication: a
//! process can always run the CLI through another name.
use tursobench_db::activity::{Caller, process_start};

/// Set this to group commands under a name of your choosing.
pub const SESSION_ENV: &str = "TURSOBENCH_SESSION";
/// Programs that only start other programs; the caller is above them.
const WRAPPERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "nu",
    "env",
    "timeout",
    "nix",
    "direnv",
    "sudo",
    "doas",
    "script",
    "xargs",
    "nice",
    "stdbuf",
    "time",
    "tursobench-cli",
    "watch",
];
const MAX_DEPTH: usize = 16;

#[derive(Clone, Debug)]
struct Process {
    pid: u32,
    parent: u32,
    name: String,
    start: u64,
}
fn process(pid: u32) -> Option<Process> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (head, tail) = stat.rsplit_once(')')?;
    let name = head.split_once('(')?.1.to_owned();
    let fields: Vec<&str> = tail.split_whitespace().collect();
    Some(Process {
        pid,
        parent: fields.get(1)?.parse().ok()?,
        name,
        start: fields.get(19)?.parse().ok()?,
    })
}
/// This process's ancestors, nearest first.
fn ancestors() -> Vec<Process> {
    let mut chain = vec![];
    let mut pid = std::process::id();
    while chain.len() < MAX_DEPTH {
        let Some(p) = process(pid) else { break };
        if p.parent <= 1 {
            break;
        }
        let Some(parent) = process(p.parent) else {
            break;
        };
        pid = parent.pid;
        chain.push(parent);
    }
    chain
}
fn key(p: &Process) -> String {
    format!("proc:{}:{}", p.pid, p.start)
}
/// `proc:<pid>:<start>` keys of every process above this one.
pub fn ancestor_keys() -> Vec<String> {
    ancestors().iter().map(key).collect()
}
pub fn session_id() -> Option<i64> {
    // SAFETY: getsid(0) only reads this process's session ID.
    let sid = unsafe { libc::getsid(0) };
    (sid > 0).then_some(i64::from(sid))
}
/// The terminal on standard input, output or error, if any.
pub fn terminal() -> Option<String> {
    (0..3).find_map(|fd| {
        let target = std::fs::read_link(format!("/proc/self/fd/{fd}")).ok()?;
        let target = target.to_str()?.to_owned();
        (target.starts_with("/dev/pts/") || target.starts_with("/dev/tty")).then_some(target)
    })
}

pub fn current() -> Caller {
    let pid = std::process::id();
    let chain = ancestors();
    let named = chain
        .iter()
        .find(|p| !WRAPPERS.contains(&p.name.as_str()))
        .or(chain.first());
    let label = named.map_or_else(|| "unknown".to_owned(), |p| p.name.clone());
    let start = process_start(pid).unwrap_or(0);
    let process = named.map_or_else(|| format!("proc:{pid}:{start}"), key);
    let key = match std::env::var(SESSION_ENV) {
        Ok(name) if !name.trim().is_empty() => format!("env:{}", name.trim()),
        _ => process.clone(),
    };
    Caller {
        key,
        process,
        label,
        pid,
        start,
        sid: session_id(),
        tty: terminal(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_process_has_a_named_caller_and_ancestors() {
        let caller = super::current();
        assert_eq!(caller.pid, std::process::id());
        assert!(caller.start > 0);
        assert!(!caller.label.is_empty());
        assert!(!super::ancestor_keys().is_empty());
    }
}
