//! Writes wait for a person, run once, and only as approved.
mod common;

use common::{Env, PETS};
use serde_json::Value as Json;
use std::{
    io::{Read, Write},
    process::Stdio,
    time::{Duration, Instant},
};
use tursobench_db::activity::{ApprovalState, Decider, State};

/// The request a pending write printed.
fn requested(out: &Json) -> i64 {
    out["result"]["approval"]
        .as_i64()
        .unwrap_or_else(|| panic!("no approval in {out}"))
}

/// Runs the CLI in a new session whose controlling terminal is a fresh
/// pseudo-terminal, answering each prompt in turn as it appears.
fn at_terminal(env: &Env, args: &[&str], prompt: &str, input: &str) -> (i32, Json, String) {
    conversation(env, args, &[(prompt, input)])
}
fn conversation(env: &Env, args: &[&str], steps: &[(&str, &str)]) -> (i32, Json, String) {
    use std::os::unix::process::CommandExt;
    // SAFETY: plain libc pseudo-terminal calls on descriptors this test owns.
    let (master, slave) = unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(master >= 0);
        assert_eq!(libc::grantpt(master), 0);
        assert_eq!(libc::unlockpt(master), 0);
        let name = std::ffi::CStr::from_ptr(libc::ptsname(master)).to_owned();
        (master, name)
    };
    let mut command = env.command(args);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(move || {
            libc::setsid();
            let fd = libc::open(slave.as_ptr(), libc::O_RDWR);
            if fd < 0 || libc::ioctl(fd, libc::TIOCSCTTY as _, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn().unwrap();
    // SAFETY: the master descriptor is ours; File takes ownership.
    let mut terminal = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(master) };
    let mut screen = String::new();
    let started = Instant::now();
    let mut next = 0;
    let reader = terminal.try_clone().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buffer = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buffer) {
            if n == 0 || tx.send(buffer[..n].to_vec()).is_err() {
                return;
            }
        }
    });
    let mut seen = 0;
    while started.elapsed() < Duration::from_secs(20) && next < steps.len() {
        if let Ok(bytes) = rx.recv_timeout(Duration::from_millis(50)) {
            screen.push_str(&String::from_utf8_lossy(&bytes));
        }
        let (prompt, input) = steps[next];
        if let Some(at) = screen[seen..].find(prompt) {
            seen += at + prompt.len();
            terminal.write_all(input.as_bytes()).unwrap();
            next += 1;
        }
    }
    let output = child.wait_with_output().unwrap();
    while let Ok(bytes) = rx.try_recv() {
        screen.push_str(&String::from_utf8_lossy(&bytes));
    }
    let json = serde_json::from_slice(&output.stdout).unwrap_or(Json::Null);
    (output.status.code().unwrap_or(-1), json, screen)
}

#[test]
fn a_write_waits_for_approval_and_runs_once_as_approved() {
    let env = Env::new();
    let db = env.database("pets.db", PETS);
    let update = "UPDATE pets SET name = :name WHERE id = 2";
    let params = r#"{":name": "Bo"}"#;
    let line = ["query", &db, update, "--params", params, "--write"];

    // Without --write, the same SQL is refused as a read.
    let (code, _) = env.run(&["query", &db, update, "--params", params]);
    assert_eq!(code, 4);

    let (code, out) = env.run(&[&line[..], &["--no-wait"]].concat());
    assert_eq!(code, 7, "{out}");
    let id = requested(&out);
    let store = env.store();
    let pending = store.pending(Some(&db)).unwrap();
    assert_eq!(pending.len(), 1);
    // The request shows the person what will run.
    let request: Json = serde_json::from_str(pending[0].request.as_deref().unwrap()).unwrap();
    assert_eq!(request["summary"]["sql"], update);
    assert_eq!(request["summary"]["parameters"][":name"]["value"], "Bo");
    // Nothing ran yet.
    let (_, out) = env.run(&["query", &db, "SELECT name FROM pets WHERE id = 2"]);
    assert!(out["result"]["rows"][0][0].is_null());

    // Resuming with a different command is refused, approved or not.
    store.decide(id, true, &Decider::App).unwrap();
    let (code, out) = env.run(&[
        "query",
        &db,
        "DELETE FROM pets",
        "--write",
        "--approval",
        &id.to_string(),
    ]);
    assert_eq!(code, 4, "{out}");

    let (code, out) = env.run(&[&line[..], &["--approval", &id.to_string()]].concat());
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["committed"], true);
    assert_eq!(out["result"]["changed"], 1);
    let (_, out) = env.run(&["query", &db, "SELECT name FROM pets WHERE id = 2"]);
    assert_eq!(out["result"]["rows"][0][0], "Bo");

    // One approval, one run.
    let (code, _) = env.run(&[&line[..], &["--approval", &id.to_string()]].concat());
    assert_eq!(code, 4);
    let action = store
        .action(store.approval(id).unwrap().unwrap().action)
        .unwrap()
        .unwrap();
    assert_eq!(action.state, State::Done);
    assert!(action.write);

    // A rejected write never runs.
    let (code, out) = env.run(&["query", &db, "DELETE FROM pets", "--write", "--no-wait"]);
    assert_eq!(code, 7);
    let id = requested(&out);
    store.decide(id, false, &Decider::App).unwrap();
    let (code, _) = env.run(&[
        "query",
        &db,
        "DELETE FROM pets",
        "--write",
        "--approval",
        &id.to_string(),
    ]);
    assert_eq!(code, 5);
    let (_, out) = env.run(&["count", &db, "pets"]);
    assert_eq!(out["result"]["count"], 2);
}

#[test]
fn a_waiting_write_runs_as_soon_as_it_is_approved() {
    let env = Env::new();
    let db = env.database("pets.db", PETS);
    let child = env
        .command(&[
            "edit", &db, "pets", "--key", "id=1", "--set", "name=Max", "--wait", "30",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let store = env.store();
    let started = Instant::now();
    let id = loop {
        if let Some(request) = store.pending(Some(&db)).unwrap().first() {
            break request.id;
        }
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(50));
    };
    let request: Json = serde_json::from_str(
        store
            .approval(id)
            .unwrap()
            .unwrap()
            .request
            .as_deref()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        request["summary"]["sql"],
        "UPDATE \"pets\" SET \"name\" = 'Max' WHERE \"id\" = 1"
    );
    store.decide(id, true, &Decider::App).unwrap();
    let output = child.wait_with_output().unwrap();
    let out: Json = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(0), "{out}");
    assert_eq!(out["result"]["committed"], 1);
    let (_, out) = env.run(&["row", &db, "pets", "--key", "id=1"]);
    assert_eq!(out["result"]["row"]["name"], "Max");
}

#[test]
fn edits_imports_migrations_and_checkpoints_are_approved_writes() {
    let env = Env::new();
    let db = env.database("pets.db", PETS);
    let store = env.store();
    // Approve whatever this command asks, then run it again to use the approval.
    let approved = |args: &[&str]| -> (i32, Json) {
        let (code, out) = env.run(&[args, &["--no-wait"]].concat());
        assert_eq!(code, 7, "{out}");
        let id = requested(&out);
        store.decide(id, true, &Decider::App).unwrap();
        env.run(&[args, &["--approval", &id.to_string()]].concat())
    };

    let batch =
        r#"[{"op":"insert","set":{"id":3,"owner":1,"name":"Kit"}},{"op":"delete","key":{"id":2}}]"#;
    let (code, out) = approved(&["edit", &db, "pets", "--batch", batch]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["committed"], 2);
    let (_, out) = env.run(&["query", &db, "SELECT id FROM pets ORDER BY id"]);
    assert_eq!(out["result"]["rows"], serde_json::json!([[1], [3]]));

    let csv = env.dir.path().join("owners.csv");
    std::fs::write(&csv, "id,name,ignored\n10,Lin,x\n11,Max,y\n").unwrap();
    let (code, out) = approved(&[
        "import",
        &db,
        csv.to_str().unwrap(),
        "--table",
        "owners",
        "--types",
        "integer,text,text",
    ]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["rows"], 2);
    let (_, out) = env.run(&["count", &db, "owners"]);
    assert_eq!(out["result"]["count"], 4);

    let (code, out) = approved(&[
        "migrate",
        &db,
        "ALTER TABLE main.owners ADD COLUMN email TEXT",
    ]);
    assert_eq!(code, 0, "{out}");
    let (_, out) = env.run(&["describe", &db, "owners"]);
    assert_eq!(out["result"]["columns"].as_array().unwrap().len(), 3);

    let (code, out) = approved(&["checkpoint", &db]);
    assert_eq!(code, 0, "{out}");

    let copy = env.dir.path().join("copy.db");
    let (code, out) = approved(&["backup", &db, copy.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}");
    let (_, out) = env.run(&["count", copy.to_str().unwrap(), "owners"]);
    assert_eq!(out["result"]["count"], 4);
}

/// A request from a caller that is no relative of the test process.
fn request_from_elsewhere(env: &Env, db: &str, sql: &str) -> String {
    use tursobench_db::activity::{Caller, NewAction};
    let store = env.store();
    let caller = Caller {
        key: "proc:1:1".into(),
        process: "proc:1:1".into(),
        label: "other-agent".into(),
        pid: std::process::id(),
        start: tursobench_db::activity::process_start(std::process::id()).unwrap(),
        sid: Some(1),
        tty: None,
    };
    let action = NewAction {
        database: db,
        command: "query",
        write: true,
        sql: Some(sql),
        ..Default::default()
    };
    let action = store.begin(&action, &caller, true).unwrap();
    let request = serde_json::json!({"summary": {"sql": sql}}).to_string();
    store
        .request_approval(
            action,
            &caller,
            &request,
            "digest",
            Duration::from_secs(600),
        )
        .unwrap()
        .to_string()
}

#[test]
fn a_person_approves_at_a_terminal_but_never_the_asking_session() {
    let env = Env::new();
    let db = env.database("pets.db", PETS);
    let (code, out) = env.run(&[
        "query",
        &db,
        "DELETE FROM pets WHERE id = 2",
        "--write",
        "--no-wait",
    ]);
    assert_eq!(code, 7);
    let own = requested(&out).to_string();

    // No controlling terminal: refused, as for an agent's shell.
    let (code, out) = env.run(&["approvals", "approve", &own]);
    assert_eq!(code, 4, "{out}");
    // A terminal below the process that asked cannot approve it either.
    let (code, out, screen) = at_terminal(
        &env,
        &["approvals", "approve", &own],
        "to approve",
        &format!("{own}\n"),
    );
    assert_eq!(code, 4, "{out}");
    assert!(screen.contains("DELETE FROM pets WHERE id = 2"), "{screen}");
    assert!(
        out["error"]["message"]
            .as_str()
            .unwrap()
            .contains("made the request")
    );

    // Someone else's request: typing anything but its number leaves it waiting.
    let id = request_from_elsewhere(&env, &db, "DELETE FROM owners");
    let (code, _, _) = at_terminal(&env, &["approvals", "approve", &id], "to approve", "yes\n");
    assert_eq!(code, 4);
    let store = env.store();
    assert_eq!(
        store.approval(id.parse().unwrap()).unwrap().unwrap().state,
        ApprovalState::Pending
    );
    let (code, out, _) = at_terminal(
        &env,
        &["approvals", "approve", &id],
        "to approve",
        &format!("{id}\n"),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["state"], "approved");
    assert_eq!(
        store
            .approval(id.parse().unwrap())
            .unwrap()
            .unwrap()
            .decided_by
            .as_deref(),
        Some("terminal")
    );

    // Once a PIN is set, a terminal approval asks for it.
    let (code, out, _) = conversation(
        &env,
        &["approvals", "pin"],
        &[("New PIN", "4321\n"), ("Again: ", "4321\n")],
    );
    assert_eq!(code, 0, "{out}");
    let id = request_from_elsewhere(&env, &db, "DELETE FROM owners WHERE id = 2");
    let (code, out, _) = conversation(&env, &["approvals", "approve", &id], &[("PIN: ", "0000\n")]);
    assert_eq!(code, 4, "{out}");
    let (code, out, _) = conversation(
        &env,
        &["approvals", "approve", &id],
        &[("PIN: ", "4321\n"), ("to approve", &format!("{id}\n"))],
    );
    assert_eq!(code, 0, "{out}");

    // Its asker may withdraw its own request without a terminal.
    let (code, out) = env.run(&["approvals", "reject", &own]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["state"], "rejected");
}

#[test]
fn sensitivity_changes_at_a_terminal_and_warns_before_removing() {
    let env = Env::new();
    let db = env.database("pets.db", PETS);
    let (code, out) = env.run(&["sensitive", &db]);
    assert_eq!(
        (code, out["result"]["sensitive"].clone()),
        (0, Json::Bool(true))
    );
    // Not without a person.
    let (code, _) = env.run(&["sensitive", &db, "off"]);
    assert_eq!(code, 4);
    let (code, out, _) = at_terminal(&env, &["sensitive", &db, "off"], "Type keep", "keep\n");
    assert_eq!(code, 0, "{out}");
    env.run(&[
        "query",
        &db,
        "SELECT name FROM owners WHERE id = :id",
        "--params",
        r#"{":id": 1}"#,
    ]);
    assert_eq!(env.store().scrub_counts(&db).unwrap().statements, 1);

    // Turning it back on says what it removes and asks first.
    let (code, _, screen) = at_terminal(&env, &["sensitive", &db, "on"], "Type remove", "no\n");
    assert_eq!(code, 4);
    assert!(screen.contains("removes 1 stored statement"), "{screen}");
    assert_eq!(env.store().scrub_counts(&db).unwrap().statements, 1);
    let (code, out, _) = at_terminal(&env, &["sensitive", &db, "on"], "Type remove", "remove\n");
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["removed"]["statements"], 1);
    assert!(env.store().scrub_counts(&db).unwrap().is_empty());
}

#[test]
fn the_app_runs_an_approved_write_on_its_own_session() {
    use std::{path::Path, sync::Arc};
    use tursobench_cli::{control, target::Standalone};
    let env = Env::new();
    let db = env.database("pets.db", PETS);
    let dir = env.runtime().join("tursobench");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let shared = Arc::new(control::Shared::default());
    let server = control::Server::start_with_store(
        &dir,
        shared.clone(),
        env.state().join("tursobench/activity.db"),
    )
    .unwrap();
    let open = |access| {
        Standalone::open(
            Path::new(&db),
            access,
            Default::default(),
            Duration::from_secs(30),
        )
        .unwrap()
    };
    let offer = |app: &Standalone| {
        shared.set(vec![control::Entry {
            database: db.clone(),
            remote: app.session().remote(),
        }])
    };

    // The app holds the database read-only: an approved write waits, then says so.
    let app = open(tursobench_core::Access::ReadOnly);
    offer(&app);
    let store = env.store();
    let line = [
        "query",
        &db,
        "DELETE FROM pets WHERE id = 2",
        "--write",
        "--timeout",
        "1",
    ];
    let (code, out) = env.run(&[&line[..], &["--no-wait"]].concat());
    assert_eq!(code, 7, "{out}");
    let id = requested(&out).to_string();
    store
        .decide(id.parse().unwrap(), true, &Decider::App)
        .unwrap();
    let (code, out) = env.run(&[&line[..], &["--approval", &id]].concat());
    assert_eq!(code, 4, "{out}");
    assert!(
        out["error"]["message"]
            .as_str()
            .unwrap()
            .contains("read-only")
    );
    // The approval is not used up by that; once the app holds it read/write, it runs there.
    app.close().unwrap();
    let app = open(tursobench_core::Access::ReadWrite);
    offer(&app);
    let (code, out) = env.run(&[&line[..], &["--approval", &id]].concat());
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["changed"], 1);

    // The control socket refuses a write without an approval, whoever asks.
    let invocation = tursobench_cli::args::parse(
        &["query", &db, "DELETE FROM pets", "--write"].map(str::to_owned),
    )
    .unwrap();
    let context = tursobench_cli::exec::Context {
        database: db.clone(),
        sensitive: true,
    };
    let attachment = control::find_in(&dir, &db).unwrap();
    let report = attachment
        .run(&invocation, &context, Duration::from_secs(5))
        .unwrap();
    assert_eq!(report.exit, tursobench_cli::report::Exit::Refused);
    let (_, out) = env.run(&["count", &db, "pets"]);
    assert_eq!(out["result"]["count"], 1);
    drop(server);
    app.close().unwrap();
}
