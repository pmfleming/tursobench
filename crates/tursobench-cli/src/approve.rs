//! Writes wait for a person. A write command records itself as pending and
//! asks for approval in the activity store; a person approves or rejects it
//! in TursoBench's chat or with `approvals approve` at a terminal that did
//! not ask. Approval names the exact command (a SHA-256 of its database,
//! command and arguments) and allows one run.
use crate::{
    args::{Invocation, Usage},
    caller, control,
    exec::{Context, Step},
    report::{Exit, Grid, Report},
    run::interrupted,
    target::Standalone,
    terminal::{Terminal, random_hex},
    writes,
};
use serde_json::json;
use std::time::{Duration, Instant};
use tursobench_core::{Access, ConnectionSettings, ErrorKind, Failure, Value};
use tursobench_db::activity::{
    Approval, ApprovalState, Caller, Claim, Decider, NewAction, State, Store, now_ms,
};

/// Arguments that steer the waiting, not the write; a resumed command may differ in them.
const STEERING: &[&str] = &["approval", "wait", "no-wait", "expires"];
const PIN: &str = "approval_pin";

/// The fingerprint an approval binds to: database, command and arguments.
pub fn digest(invocation: &Invocation, database: &str) -> String {
    let values: std::collections::BTreeMap<_, _> = invocation
        .values
        .iter()
        .filter(|(k, _)| !STEERING.contains(&k.as_str()))
        .collect();
    let body = json!({"database": database, "command": invocation.command.name, "values": values});
    crate::digest::hex(body.to_string().as_bytes())
}

/// What the person deciding sees.
fn request(invocation: &Invocation, database: &str, caller: &Caller) -> String {
    json!({
        "database": database,
        "caller": caller.label,
        "summary": writes::summary(invocation),
        "arguments": invocation.arguments(),
    })
    .to_string()
}

/// Waits up to `wait` for a decision on `id`, or until the process is interrupted.
fn decision(store: &Store, id: i64, wait: Duration) -> Result<Approval, Failure> {
    let started = Instant::now();
    loop {
        let approval = store
            .approval(id)
            .map_err(Failure::input)?
            .ok_or_else(|| Failure::input(format!("No approval request {id}")))?;
        if approval.state != ApprovalState::Pending || started.elapsed() >= wait || interrupted() {
            return Ok(approval);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Everything a write needs from the run flow.
pub(crate) struct Write<'a> {
    pub invocation: &'a Invocation,
    pub database: &'a str,
    pub store: &'a Store,
    pub caller: &'a Caller,
    pub context: &'a Context,
    pub settings: ConnectionSettings,
    pub timeout: Duration,
    pub arguments: &'a str,
    pub parameters: Option<&'a str>,
}

/// Asks (or resumes asking) for approval, waits, then runs the write once.
pub(crate) fn run(write: Write, report: Report) -> Report {
    let Write {
        invocation,
        database,
        store,
        caller,
        context,
        settings,
        timeout,
        arguments,
        parameters,
    } = write;
    // How long to wait, how long the request lives, and the request to resume.
    let timing = || -> Result<(Duration, Duration, Option<i64>), Usage> {
        let wait = if invocation.flag("no-wait") {
            0
        } else {
            invocation.size("wait", 0..=86_400)?
        };
        let expires = invocation.size("expires", 60..=86_400)?;
        Ok((
            Duration::from_secs(wait as u64),
            Duration::from_secs(expires as u64),
            invocation.integer("approval")?,
        ))
    };
    let (wait, expires, resume) = match timing() {
        Ok(s) => s,
        Err(usage) => return Step::Usage(usage).into_report(report),
    };
    let digest = digest(invocation, database);
    let (id, action) = if let Some(resume) = resume {
        match store.approval(resume) {
            Ok(Some(approval)) if approval.digest == digest => (resume, approval.action),
            Ok(Some(_)) => {
                return report.refused(format!(
                    "Approval {resume} was asked for a different command"
                ));
            }
            Ok(None) => {
                return report.failed(Failure::input(format!("No approval request {resume}")));
            }
            Err(e) => return report.failed(Failure::input(e)),
        }
    } else {
        let new = NewAction {
            database,
            command: invocation.command.name,
            write: true,
            arguments: Some(arguments),
            sql: invocation.get("sql"),
            parameters,
            attached: false,
        };
        let asked = store.begin(&new, caller, true).and_then(|action| {
            store
                .request_approval(
                    action,
                    caller,
                    &request(invocation, database, caller),
                    &digest,
                    expires,
                )
                .map(|id| (id, action))
        });
        match asked {
            Ok(ids) => ids,
            Err(e) => {
                return report.failed(Failure {
                    kind: ErrorKind::Io,
                    message: format!("Cannot ask for approval, so nothing ran: {e}"),
                });
            }
        }
    };
    let open = store
        .approval(id)
        .ok()
        .flatten()
        .is_some_and(|a| a.state == ApprovalState::Pending);
    if open && !wait.is_zero() {
        eprintln!(
            "Write waiting for approval #{id}: approve it in TursoBench's chat, or run `tursobench-cli approvals approve {id}` in another terminal. Waiting up to {} s…",
            wait.as_secs()
        );
    }
    let approval = match decision(store, id, wait) {
        Ok(a) => a,
        Err(f) => return report.failed(f),
    };
    let mut report = report;
    report.data = json!({"approval": id, "state": approval.state.as_str(), "expires_ms": approval.expires_ms});
    match approval.state {
        ApprovalState::Pending => {
            report.exit = Exit::Pending;
            report.notes.push(format!(
                "Approval #{id} is still waiting; run the same command with --approval {id} to continue once it is approved"
            ));
            return report;
        }
        ApprovalState::Rejected => {
            return with_exit(
                report,
                Exit::Rejected,
                ErrorKind::ReadOnly,
                format!("Approval #{id} was rejected; nothing ran"),
            );
        }
        ApprovalState::Expired => {
            return with_exit(
                report,
                Exit::Expired,
                ErrorKind::ReadOnly,
                format!("Approval #{id} expired; nothing ran"),
            );
        }
        ApprovalState::Claimed => {
            return report.refused(format!("Approval #{id} was already used; ask again"));
        }
        ApprovalState::Approved => {}
    }
    let _ = store.started(action);
    let attachment = (!invocation.flag("standalone"))
        .then(|| control::find(database))
        .flatten();
    let ran = match attachment.and_then(|a| a.run_approved(invocation, context, timeout, id)) {
        Some(report) => report,
        None => standalone(
            invocation, context, store, id, &digest, settings, timeout, report,
        ),
    };
    let state = if ran.ok() { State::Done } else { State::Failed };
    let _ = store.finish(action, state, &ran.outcome);
    ran
}

fn with_exit(report: Report, exit: Exit, kind: ErrorKind, message: String) -> Report {
    let mut report = report.failed(Failure { kind, message });
    report.exit = exit;
    report
}

#[allow(clippy::too_many_arguments)]
fn standalone(
    invocation: &Invocation,
    context: &Context,
    store: &Store,
    id: i64,
    digest: &str,
    settings: ConnectionSettings,
    timeout: Duration,
    report: Report,
) -> Report {
    match store.claim(id, digest) {
        Ok(Claim::Claimed) => {}
        Ok(other) => return report.refused(format!("Approval #{id} cannot be used: {other:?}")),
        Err(e) => return report.failed(Failure::input(e)),
    }
    let path = std::path::Path::new(&context.database);
    let target = match Standalone::open(path, Access::ReadWrite, settings, timeout) {
        Ok(t) => t,
        Err(f) => return report.failed(f),
    };
    let report = match writes::run_approved(invocation, &target, report.clone()) {
        Ok(report) => report,
        Err(step) => step.into_report(report),
    };
    let mut report = report;
    if let Err(f) = target.close()
        && invocation.command.name != "backup"
    {
        report
            .notes
            .push(format!("Closing the database: {}", f.message));
    }
    report
}

/// `approvals`, `approvals show|approve|reject|pin`.
pub(crate) fn command(invocation: &Invocation) -> Report {
    let mut report = Report::new(invocation.command.name, None);
    let store = match Store::open_default() {
        Ok(s) => s,
        Err(e) => return report.failed(Failure::input(e)),
    };
    let id = invocation.integer("id").ok().flatten().unwrap_or(0);
    let found = || -> Result<Approval, Failure> {
        store
            .approval(id)
            .map_err(Failure::input)?
            .ok_or_else(|| Failure::input(format!("No approval request {id}")))
    };
    let shown = |a: &Approval| {
        json!({
            "id": a.id,
            "database": a.database,
            "command": a.command,
            "caller": a.caller,
            "state": a.state.as_str(),
            "requested_ms": a.requested_ms,
            "expires_ms": a.expires_ms,
            "decided_by": a.decided_by,
            "request": a.request.as_deref().and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok()),
        })
    };
    let result = match invocation.command.name {
        "approvals show" => found().map(|a| report.data = shown(&a)),
        "approvals approve" => found()
            .and_then(|a| approve(&store, &a))
            .map(|a| report.data = shown(&a)),
        "approvals reject" => found()
            .and_then(|a| reject(&store, &a))
            .map(|a| report.data = shown(&a)),
        "approvals pin" => {
            pin(&store, invocation.flag("clear")).map(|set| report.data = json!({"pin": set}))
        }
        _ => store.pending(None).map_err(Failure::input).map(|pending| {
            let now = now_ms();
            report.data = json!({"pending": pending.iter().map(shown).collect::<Vec<_>>()});
            report.grid = Some(Grid {
                columns: writes::columns(&["id", "database", "command", "caller", "expires_in_s"]),
                rows: pending
                    .iter()
                    .map(|a| {
                        vec![
                            Value::Integer(a.id),
                            Value::Text(a.database.clone()),
                            Value::Text(a.command.clone()),
                            Value::Text(a.caller.clone()),
                            Value::Integer((a.expires_ms - now) / 1000),
                        ]
                    })
                    .collect(),
                table: None,
                scope: "approvals".into(),
            });
        }),
    };
    match result {
        Ok(()) => report,
        Err(f) => report.failed(f),
    }
}

fn describe(terminal: &mut Terminal, approval: &Approval) {
    terminal.say(&format!(
        "Request #{} from {} · {} on {}",
        approval.id, approval.caller, approval.command, approval.database
    ));
    if let Some(request) = approval
        .request
        .as_deref()
        .and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok())
    {
        let summary = &request["summary"];
        if let Some(sql) = summary["sql"].as_str() {
            terminal.say(&format!("\n{sql}\n"));
        }
        if !summary["parameters"].is_null() {
            terminal.say(&format!("Parameters: {}", summary["parameters"]));
        }
        for key in [
            "file",
            "table",
            "map",
            "types",
            "all_or_nothing",
            "destination",
        ] {
            if !summary[key].is_null() {
                terminal.say(&format!("{key}: {}", summary[key]));
            }
        }
    }
}

fn check_pin(store: &Store, terminal: &mut Terminal) -> Result<(), Failure> {
    let Some(stored) = store.setting(PIN).map_err(Failure::input)? else {
        return Ok(());
    };
    let (salt, verifier) = stored
        .split_once(':')
        .ok_or_else(|| Failure::input("The stored PIN is unreadable"))?;
    let typed = terminal.secret("PIN: ");
    if crate::digest::stretch(salt, &typed) != verifier {
        return Err(Failure {
            kind: ErrorKind::ReadOnly,
            message: "Wrong PIN".into(),
        });
    }
    Ok(())
}

fn approve(store: &Store, approval: &Approval) -> Result<Approval, Failure> {
    let mut terminal = Terminal::open().map_err(|m| Failure {
        kind: ErrorKind::ReadOnly,
        message: m,
    })?;
    if approval.state != ApprovalState::Pending {
        return Err(Failure::input(format!(
            "Request #{} is already {}",
            approval.id,
            approval.state.as_str()
        )));
    }
    describe(&mut terminal, approval);
    check_pin(store, &mut terminal)?;
    let typed = terminal.ask(&format!(
        "Type {} to approve this write, anything else to leave it: ",
        approval.id
    ));
    if typed != approval.id.to_string() {
        return Err(Failure {
            kind: ErrorKind::ReadOnly,
            message: "Not approved".into(),
        });
    }
    let by = Decider::Terminal {
        sid: caller::session_id(),
        ancestors: caller::ancestor_keys(),
    };
    store.decide(approval.id, true, &by).map_err(|m| Failure {
        kind: ErrorKind::ReadOnly,
        message: m,
    })?;
    terminal.say("Approved.");
    store
        .approval(approval.id)
        .map_err(Failure::input)?
        .ok_or_else(|| Failure::input("Request vanished"))
}

fn reject(store: &Store, approval: &Approval) -> Result<Approval, Failure> {
    let me = caller::current();
    let by = if me.process == approval.caller_key {
        Decider::Requester(me.process)
    } else {
        let mut terminal = Terminal::open().map_err(|m| Failure {
            kind: ErrorKind::ReadOnly,
            message: m,
        })?;
        describe(&mut terminal, approval);
        let typed = terminal.ask(&format!("Type {} to reject this write: ", approval.id));
        if typed != approval.id.to_string() {
            return Err(Failure {
                kind: ErrorKind::ReadOnly,
                message: "Not rejected".into(),
            });
        }
        Decider::Terminal {
            sid: caller::session_id(),
            ancestors: caller::ancestor_keys(),
        }
    };
    store.decide(approval.id, false, &by).map_err(|m| Failure {
        kind: ErrorKind::ReadOnly,
        message: m,
    })?;
    store
        .approval(approval.id)
        .map_err(Failure::input)?
        .ok_or_else(|| Failure::input("Request vanished"))
}

fn pin(store: &Store, clear: bool) -> Result<bool, Failure> {
    let mut terminal = Terminal::open().map_err(|m| Failure {
        kind: ErrorKind::ReadOnly,
        message: m,
    })?;
    check_pin(store, &mut terminal)?;
    if clear {
        store.set_setting(PIN, None).map_err(Failure::input)?;
        terminal.say("PIN removed.");
        return Ok(false);
    }
    terminal.say(
        "Terminal approvals will ask for this PIN. It stops accidental approval from a terminal; \
         a program that can read TursoBench's activity store could still guess a short PIN.",
    );
    let first = terminal.secret("New PIN (at least 4 characters): ");
    if first.chars().count() < 4 {
        return Err(Failure::input("A PIN needs at least 4 characters"));
    }
    if terminal.secret("Again: ") != first {
        return Err(Failure::input("The PINs differ; nothing changed"));
    }
    let salt = random_hex(16).map_err(Failure::input)?;
    store
        .set_setting(
            PIN,
            Some(&format!("{salt}:{}", crate::digest::stretch(&salt, &first))),
        )
        .map_err(Failure::input)?;
    terminal.say("PIN set.");
    Ok(true)
}

/// `sensitive <database> [on|off]`.
pub(crate) fn sensitivity(invocation: &Invocation, database: &str) -> Report {
    let mut report = Report::new("sensitive", Some(database));
    let store = match Store::open_default() {
        Ok(s) => s,
        Err(e) => return report.failed(Failure::input(e)),
    };
    let current = match store.sensitive(database) {
        Ok(c) => c,
        Err(e) => return report.failed(Failure::input(e)),
    };
    let Some(setting) = invocation.get("setting") else {
        report.data = json!({"database": database, "sensitive": current});
        return report;
    };
    let on = setting == "on";
    let mut terminal = match Terminal::open() {
        Ok(t) => t,
        Err(m) => return report.refused(m),
    };
    if on && !current {
        let counts = store.scrub_counts(database).unwrap_or_default();
        if !counts.is_empty() {
            terminal.say(&format!(
                "Marking {database} sensitive removes {} stored statement(s) and {} parameter set(s) kept for it. \
                 This cannot be undone. TursoBench removes the parameters in its own query history when it next sees the change.",
                counts.statements, counts.parameter_sets
            ));
            if terminal.ask("Type remove to continue: ") != "remove" {
                return report.refused("Nothing changed");
            }
        }
    } else if !on && current {
        terminal.say(&format!(
            "From now on, commands on {database} keep their SQL, parameter values and arguments, and TursoBench keeps parameter values in its query history."
        ));
        if terminal.ask("Type keep to continue: ") != "keep" {
            return report.refused("Nothing changed");
        }
    }
    match store.set_sensitive(database, on) {
        Ok(removed) => {
            report.data = json!({
                "database": database,
                "sensitive": on,
                "removed": {"statements": removed.statements, "parameter_sets": removed.parameter_sets},
            });
            report
        }
        Err(e) => report.failed(Failure::input(e)),
    }
}
