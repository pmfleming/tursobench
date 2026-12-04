//! The real binary on disposable databases, with a private activity store.
#[path = "../../tursobench-db/tests/common/fixture.rs"]
#[allow(dead_code)]
mod fixture;

use serde_json::Value as Json;
use std::{path::Path, process::Command};
use tursobench_db::activity::{State, Store};

struct Env {
    dir: tempfile::TempDir,
}
impl Env {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }
    fn state(&self) -> std::path::PathBuf {
        self.dir.path().join("state")
    }
    /// A private `$XDG_RUNTIME_DIR`, so no test meets a real running app.
    fn runtime(&self) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let root = self.dir.path().join("runtime");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        root
    }
    fn database(&self, name: &str, statements: &[&str]) -> String {
        let path = self.dir.path().join(name);
        fixture::create(&path, statements);
        std::fs::canonicalize(path)
            .unwrap()
            .to_str()
            .unwrap()
            .into()
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tursobench-cli"));
        command
            .args(args)
            .env("XDG_STATE_HOME", self.state())
            .env("TURSOBENCH_SESSION", "tests")
            .env("XDG_RUNTIME_DIR", self.runtime());
        command
    }
    /// Exit code and parsed JSON output.
    fn run(&self, args: &[&str]) -> (i32, Json) {
        let output = self.command(args).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let json = serde_json::from_str(&text).unwrap_or(Json::String(text.into_owned()));
        (output.status.code().unwrap_or(-1), json)
    }
    fn text(&self, args: &[&str]) -> (i32, String) {
        let output = self.command(args).output().unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    }
    fn store(&self) -> Store {
        Store::open(&self.state().join("tursobench/activity.db")).unwrap()
    }
}

const PETS: &[&str] = &[
    "CREATE TABLE owners(id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
    "CREATE TABLE pets(id INTEGER PRIMARY KEY, owner INTEGER REFERENCES owners(id), name TEXT, photo BLOB)",
    "CREATE INDEX pets_owner ON pets(owner)",
    "CREATE VIEW named AS SELECT name FROM pets",
    "INSERT INTO owners VALUES (1, 'Ada'), (2, 'Grace')",
    "INSERT INTO pets VALUES (1, 1, 'Rex', x'89504e470d0a1a0a'), (2, 2, NULL, NULL)",
];

#[test]
fn help_describes_every_command_and_exit_code() {
    let env = Env::new();
    let (code, help) = env.run(&["help", "--json"]);
    assert_eq!(code, 0);
    let commands = help["commands"].as_array().unwrap();
    for name in ["tables", "describe", "query", "info", "check"] {
        let command = commands.iter().find(|c| c["name"] == name).unwrap();
        assert!(
            command["usage"]
                .as_str()
                .unwrap()
                .starts_with("tursobench-cli ")
        );
    }
    assert_eq!(help["exit_codes"].as_array().unwrap().len(), 9);
    let (code, text) = env.text(&["query", "--help"]);
    assert_eq!(code, 0);
    assert!(text.contains("--params <json>"));
    let (code, _) = env.text(&["frobnicate"]);
    assert_eq!(code, 2);
}

#[test]
fn the_reference_in_the_contract_matches_the_table() {
    let env = Env::new();
    let (_, markdown) = env.text(&["help", "--markdown"]);
    let contract = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/cli.md"
    ))
    .unwrap();
    let start = contract
        .find("<!-- reference:start -->")
        .expect("reference start marker")
        + "<!-- reference:start -->\n".len();
    let end = contract
        .find("<!-- reference:end -->")
        .expect("reference end marker");
    assert!(
        contract[start..end] == markdown,
        "contracts/cli.md is out of date; replace its reference with `tursobench-cli help --markdown`"
    );
}

#[test]
fn reads_describe_the_schema_and_return_rows() {
    let env = Env::new();
    let db = env.database("pets.db", PETS);

    let (code, out) = env.run(&["tables", &db, "--kind", "table"]);
    assert_eq!(code, 0, "{out}");
    let names: Vec<_> = out["result"]["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["owners", "pets"]);

    let (code, out) = env.run(&["describe", &db, "pets"]);
    assert_eq!(code, 0);
    assert_eq!(out["result"]["foreign_keys"][0]["references"], "owners");
    assert_eq!(out["result"]["indexes"][0]["name"], "pets_owner");
    assert_eq!(out["result"]["columns"].as_array().unwrap().len(), 4);

    let (code, out) = env.run(&[
        "query",
        &db,
        "SELECT id, name, photo FROM pets WHERE id >= ? ORDER BY id",
        "--param",
        "1",
    ]);
    assert_eq!(code, 0, "{out}");
    let rows = &out["result"]["rows"];
    assert_eq!(rows[0][1], "Rex");
    assert_eq!(rows[0][2]["kind"], "png");
    assert!(rows[1][1].is_null());
    assert_eq!(out["result"]["delivery"], "complete");

    let (code, out) = env.run(&[
        "query",
        &db,
        "SELECT name FROM owners WHERE id = :id",
        "--params",
        r#"{":id": 2}"#,
    ]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["rows"][0][0], "Grace");

    let (code, out) = env.run(&[
        "query",
        &db,
        "SELECT id FROM pets ORDER BY id",
        "--rows",
        "1",
    ]);
    assert_eq!(code, 0);
    assert_eq!(out["result"]["delivery"], "limited");
    assert_eq!(out["result"]["row_count"], 1);
    assert!(!out["notes"].as_array().unwrap().is_empty());

    let (code, csv) = env.text(&[
        "query",
        &db,
        "SELECT id, name FROM owners ORDER BY id",
        "--format",
        "csv",
    ]);
    assert_eq!(code, 0);
    assert_eq!(
        csv,
        "\"id\",\"name\"\r\n\"1\",\"Ada\"\r\n\"2\",\"Grace\"\r\n"
    );

    let (code, out) = env.run(&["info", &db]);
    assert_eq!(code, 0);
    assert_eq!(out["result"]["tables"], 2);
    assert_eq!(out["result"]["access"], "read-only");
    assert_eq!(out["result"]["sensitive"], true);

    let (code, out) = env.run(&["check", &db]);
    assert_eq!(
        (code, out["result"]["openable"].clone()),
        (0, Json::Bool(true))
    );
}

#[test]
fn a_read_that_would_write_is_refused_and_changes_nothing() {
    let env = Env::new();
    let db = env.database("pets.db", PETS);
    let before = std::fs::read(&db).unwrap();
    for sql in [
        "DELETE FROM pets",
        "DROP TABLE pets",
        "PRAGMA user_version = 9",
        "BEGIN",
    ] {
        let (code, out) = env.run(&["query", &db, sql]);
        assert_eq!(code, 4, "{sql}: {out}");
        assert_eq!(out["status"], "refused");
    }
    let (code, _) = env.run(&["query", &db, "SELEC 1"]);
    assert_eq!(code, 1);
    assert_eq!(std::fs::read(&db).unwrap(), before);
}

#[test]
fn missing_files_fail_without_a_record() {
    let env = Env::new();
    let (code, out) = env.run(&["tables", "/nonexistent/x.db"]);
    assert_eq!(code, 1);
    assert_eq!(out["error"]["kind"], "io");
}

#[test]
fn every_command_is_recorded_and_sensitive_databases_keep_no_sql() {
    let env = Env::new();
    let db = env.database("pets.db", PETS);
    env.run(&["tables", &db]);
    env.run(&[
        "query",
        &db,
        "SELECT name FROM owners WHERE id = ?",
        "--param",
        "1",
    ]);
    env.run(&["query", &db, "DELETE FROM pets"]);

    let store = env.store();
    let sessions = store.sessions(&db, 10).unwrap();
    assert_eq!(sessions.len(), 1, "one caller, one session");
    let actions = store.actions(sessions[0].id).unwrap();
    let commands: Vec<_> = actions.iter().map(|a| a.command.as_str()).collect();
    assert_eq!(commands, ["tables", "query", "query"]);
    assert_eq!(actions[1].state, State::Done);
    assert_eq!(actions[1].outcome.rows, Some(1));
    assert_eq!(actions[2].state, State::Failed);
    assert_eq!(actions[2].outcome.error_kind.as_deref(), Some("read_only"));
    for action in &actions {
        assert_eq!(
            (&action.sql, &action.parameters, &action.arguments),
            (&None, &None, &None)
        );
        assert_eq!(action.outcome.error, None);
    }

    store.set_sensitive(&db, false).unwrap();
    env.run(&[
        "query",
        &db,
        "SELECT name FROM owners WHERE id = ?",
        "--param",
        "2",
    ]);
    let actions = store.actions(sessions[0].id).unwrap();
    let last = actions.last().unwrap();
    assert_eq!(
        last.sql.as_deref(),
        Some("SELECT name FROM owners WHERE id = ?")
    );
    assert_eq!(
        last.parameters.as_deref(),
        Some(r#"[{"type":"Integer","value":2}]"#)
    );
}

#[test]
fn parallel_commands_share_the_activity_store_and_take_turns_on_one_file() {
    let env = Env::new();
    let databases: Vec<String> = (0..4)
        .map(|i| {
            env.database(
                &format!("db{i}.db"),
                &["CREATE TABLE t(a)", "INSERT INTO t VALUES (1)"],
            )
        })
        .collect();
    let children: Vec<_> = databases
        .iter()
        .chain(databases.iter())
        .map(|db| {
            env.command(&["query", db, "SELECT count(*) FROM t", "--format", "json"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    let store = env.store();
    for db in &databases {
        let sessions = store.sessions(db, 10).unwrap();
        let actions = store.actions(sessions[0].id).unwrap();
        assert_eq!(actions.len(), 2);
        assert!(actions.iter().all(|a| a.state == State::Done));
    }
    assert!(Path::new(&env.state().join("tursobench/activity.db")).exists());
}

#[test]
fn a_database_the_app_holds_is_reached_through_the_app() {
    use std::{sync::Arc, time::Duration};
    use tursobench_cli::{control, target::Standalone};
    let env = Env::new();
    let db = env.database("pets.db", PETS);
    // Stand in for the app: a session that reserves the file, served on the
    // control socket as the app serves its open databases.
    let app = Standalone::open(
        Path::new(&db),
        tursobench_core::Access::ReadOnly,
        Default::default(),
        Duration::from_secs(30),
    )
    .unwrap();
    let shared = Arc::new(control::Shared::default());
    shared.set(vec![control::Entry {
        database: db.clone(),
        remote: app.session().remote(),
    }]);
    let dir = env.runtime().join("tursobench");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let server = control::Server::start_in(&dir, shared).unwrap();

    let (code, out) = env.run(&["info", &db]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["attached_to_app"], true);
    let (code, out) = env.run(&["query", &db, "SELECT name FROM owners ORDER BY id"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["rows"][1][0], "Grace");
    let (code, out) = env.run(&["query", &db, "DELETE FROM owners"]);
    assert_eq!(code, 4, "{out}");
    // Without the app, the file is busy: the app's session reserves it.
    let (code, out) = env.run(&["tables", &db, "--standalone"]);
    assert_eq!(code, 3, "{out}");

    let store = env.store();
    let session = store.sessions(&db, 10).unwrap()[0].id;
    let actions = store.actions(session).unwrap();
    assert!(actions[..3].iter().all(|a| a.attached));
    assert!(!actions[3].attached);

    // Once the app lets go, the CLI opens the file itself.
    drop(server);
    app.close().unwrap();
    let (code, out) = env.run(&["info", &db]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["attached_to_app"], false);
}
