//! The command line's flow: parse, record, run, record the outcome, print.
use crate::{
    args::{self, Invocation},
    caller, control, exec, help,
    report::{Exit, Report},
    target::Standalone,
};
use std::{
    io::Write,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tursobench_core::{Access, ConnectionSettings, ErrorKind, Failure};
use tursobench_db::activity::{self, NewAction, State};

/// What to stop when the process is interrupted.
static INTERRUPT: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Acquire)
}
fn on_interrupt(stop: Option<Box<dyn Fn() + Send>>) {
    *INTERRUPT.lock().unwrap() = stop;
}

/// Ctrl-C, SIGTERM and SIGHUP close the session cleanly, so its locks are
/// released and the record says how the command ended. A second signal, or
/// one while nothing can be stopped, exits at once.
fn handle_signals() {
    // SAFETY: plain libc signal-set calls on a local set, made before any
    // other thread exists, so every thread inherits the mask.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::sigaddset(&mut set, signal);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        let _ = std::thread::Builder::new()
            .name("cli-signals".into())
            .spawn(move || {
                loop {
                    let mut signal = 0;
                    if libc::sigwait(&set, &mut signal) != 0 {
                        return;
                    }
                    if INTERRUPTED.swap(true, Ordering::AcqRel) {
                        std::process::exit(130);
                    }
                    match &*INTERRUPT.lock().unwrap() {
                        Some(stop) => stop(),
                        None => std::process::exit(130),
                    }
                }
            });
    }
}

fn terminal(fd: i32) -> bool {
    // SAFETY: isatty only inspects the descriptor.
    unsafe { libc::isatty(fd) == 1 }
}

/// Runs the command line `argv` (without the program name) and returns the exit code.
pub fn main(argv: Vec<String>) -> u8 {
    handle_signals();
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    let invocation = match args::parse(&argv) {
        Ok(i) => i,
        Err(usage) => {
            let _ = writeln!(err, "error: {usage}");
            return Exit::Usage.code();
        }
    };
    let format = invocation
        .get("format")
        .unwrap_or(if terminal(1) { "table" } else { "json" })
        .to_owned();
    if invocation.flag("help") {
        let _ = write!(out, "{}", help::command(invocation.command));
        return Exit::Ok.code();
    }
    match invocation.command.name {
        "help" => {
            let text = if invocation.flag("json") {
                format!(
                    "{}\n",
                    serde_json::to_string_pretty(&help::json()).unwrap_or_default()
                )
            } else if invocation.flag("markdown") {
                help::markdown()
            } else if let Some(topic) = invocation.get("topic") {
                match crate::spec::find(topic) {
                    Some(c) => help::command(c),
                    None => {
                        let _ = writeln!(err, "error: no command `{topic}`");
                        return Exit::Usage.code();
                    }
                }
            } else {
                help::overview()
            };
            let _ = write!(out, "{text}");
            Exit::Ok.code()
        }
        "completions" => {
            let _ = write!(
                out,
                "{}",
                help::completions(invocation.get("shell").unwrap_or("bash"))
            );
            Exit::Ok.code()
        }
        _ if !invocation.command.database => {
            let report = match invocation.command.name {
                "find" => crate::transfer::find(&invocation),
                name if name.starts_with("approvals") => crate::approve::command(&invocation),
                _ => crate::sqltools::offline(&invocation),
            };
            report.render(&format, &mut out, &mut err).code()
        }
        _ => {
            let report = database_command(&invocation);
            report.render(&format, &mut out, &mut err).code()
        }
    }
}

fn settings(invocation: &Invocation) -> Result<(ConnectionSettings, Duration), args::Usage> {
    let busy = invocation.size("busy-timeout", 0..=5000)?;
    let statement = invocation.size("statement-timeout", 0..=3_600_000)?;
    let timeout = invocation.size("timeout", 1..=86_400)?;
    Ok((
        ConnectionSettings {
            busy_timeout_ms: busy as u64,
            query_timeout_ms: statement as u64,
            // The default protects reads; a write stops early only on request.
            write_timeout_ms: if invocation.given("statement-timeout") {
                statement as u64
            } else {
                0
            },
        },
        Duration::from_secs(timeout as u64),
    ))
}

/// What a command records about itself before it runs.
fn recorded<'a>(
    invocation: &'a Invocation,
    database: &'a str,
    arguments: &'a str,
    parameters: Option<&'a str>,
    attached: bool,
) -> NewAction<'a> {
    NewAction {
        database,
        command: invocation.command.name,
        write: false,
        arguments: Some(arguments),
        sql: invocation.command.arg("sql").and(invocation.get("sql")),
        parameters,
        attached,
    }
}

/// Runs a command that names a database: it is recorded first, and not run
/// at all if it cannot be recorded.
fn database_command(invocation: &Invocation) -> Report {
    let given = invocation.database().unwrap_or_default();
    let report = Report::new(invocation.command.name, Some(given));
    let database = match std::fs::canonicalize(given) {
        Ok(path) => match path.to_str() {
            Some(p) => p.to_owned(),
            None => return report.failed(Failure::input("The database path is not UTF-8")),
        },
        Err(e) => {
            return report.failed(Failure {
                kind: ErrorKind::Io,
                message: format!("{given}: {e}"),
            });
        }
    };
    let report = Report::new(invocation.command.name, Some(&database));
    if invocation.command.name == "sensitive" {
        return crate::approve::sensitivity(invocation, &database);
    }
    let store = match activity::Store::open_default() {
        Ok(store) => store,
        Err(e) => {
            return report.failed(Failure {
                kind: ErrorKind::Io,
                message: format!("Cannot record this command, so it was not run: {e}"),
            });
        }
    };
    let (settings, timeout) = match settings(invocation) {
        Ok(s) => s,
        Err(usage) => return exec::Step::Usage(usage).into_report(report),
    };
    let caller = caller::current();
    let parameters = exec::bindings(invocation)
        .ok()
        .filter(|b| !matches!(b, tursobench_core::Bindings::Positional(v) if v.is_empty()))
        .and_then(|b| serde_json::to_string(&b).ok());
    let arguments = invocation.arguments().to_string();
    let sensitive = store.sensitive(&database).unwrap_or(true);
    if crate::writes::is_write(invocation) {
        let context = exec::Context {
            database: database.clone(),
            sensitive,
        };
        let write = crate::approve::Write {
            invocation,
            database: &database,
            store: &store,
            caller: &caller,
            context: &context,
            settings,
            timeout,
            arguments: &arguments,
            parameters: parameters.as_deref(),
        };
        return crate::approve::run(write, report);
    }
    // A database the app has open is reached through the app.
    let attachment = (!invocation.flag("standalone") && invocation.command.name != "check")
        .then(|| control::find(&database))
        .flatten();
    let action = match store.begin(
        &recorded(
            invocation,
            &database,
            &arguments,
            parameters.as_deref(),
            attachment.is_some(),
        ),
        &caller,
        false,
    ) {
        Ok(id) => id,
        Err(e) => {
            return report.failed(Failure {
                kind: ErrorKind::Io,
                message: format!("Cannot record this command, so it was not run: {e}"),
            });
        }
    };
    let context = exec::Context {
        database: database.clone(),
        sensitive,
    };
    let report = match attachment.and_then(|a| a.run(invocation, &context, timeout)) {
        Some(report) => report,
        None => run_recorded(invocation, &context, settings, timeout, report),
    };
    let state = if report.ok() {
        State::Done
    } else {
        State::Failed
    };
    if let Err(e) = store.finish(action, state, &report.outcome) {
        let mut report = report;
        report
            .notes
            .push(format!("The outcome could not be recorded: {e}"));
        return report;
    }
    report
}

fn run_recorded(
    invocation: &Invocation,
    context: &exec::Context,
    settings: ConnectionSettings,
    timeout: Duration,
    report: Report,
) -> Report {
    let path = std::path::Path::new(&context.database);
    if invocation.command.name == "check" {
        return check(path, report);
    }
    let target = match Standalone::open(path, Access::ReadOnly, settings, timeout) {
        Ok(target) => target,
        Err(failure) => return report.failed(failure),
    };
    let remote = target.interrupter();
    on_interrupt(Some(Box::new(move || remote.close())));
    let mut report = exec::run(invocation, &target, context);
    on_interrupt(None);
    if let Err(failure) = target.close() {
        report
            .notes
            .push(format!("Closing the database: {}", failure.message));
    }
    if interrupted() && report.ok() {
        report = report.failed(Failure {
            kind: ErrorKind::Interrupted,
            message: "Interrupted".into(),
        });
    }
    report
}

/// Whether the file can be opened, without opening it.
fn check(path: &std::path::Path, mut report: Report) -> Report {
    let usage = tursobench_db::access::processes_using(path);
    match tursobench_db::access::check_access(path) {
        Ok(()) => {
            report.data = serde_json::json!({"openable": true, "also_open_in": usage.applications});
            report
        }
        Err(failure) => {
            report.data = serde_json::json!({
                "openable": false,
                "reason": failure.message,
                "also_open_in": usage.applications,
            });
            report.failed(failure)
        }
    }
}
