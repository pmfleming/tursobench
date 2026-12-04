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

#[test]
fn rows_page_filter_and_follow_relationships() {
    let env = Env::new();
    let mut statements = PETS.to_vec();
    let more: Vec<String> = (3..=25)
        .map(|i| {
            format!(
                "INSERT INTO pets VALUES ({i}, {}, 'pet {i}', NULL)",
                i % 2 + 1
            )
        })
        .collect();
    statements.extend(more.iter().map(String::as_str));
    let db = env.database("pets.db", &statements);

    // Pages follow each other through next_page, filtered and sorted.
    let mut seen = vec![];
    let mut after: Option<String> = None;
    loop {
        let mut args = vec![
            "rows", &db, "pets", "--where", "owner=1", "--sort", "-id", "--rows", "5",
        ];
        let token;
        if let Some(t) = &after {
            token = t.clone();
            args.extend(["--after", &token]);
        }
        let (code, out) = env.run(&args);
        assert_eq!(code, 0, "{out}");
        let rows = out["result"]["rows"].as_array().unwrap();
        seen.extend(rows.iter().map(|r| r[0].as_i64().unwrap()));
        match out["result"]["next_page"].as_str() {
            Some(t) => after = Some(t.into()),
            None => break,
        }
    }
    let expected: Vec<i64> = (1..=25)
        .rev()
        .filter(|i| *i == 1 || (*i >= 3 && i % 2 == 0))
        .collect();
    assert_eq!(seen, expected);
    // A token only continues the query it came from.
    let (code, _) = env.run(&[
        "rows",
        &db,
        "pets",
        "--after",
        after.as_deref().unwrap_or("00"),
    ]);
    assert_eq!(code, 2);

    let (code, out) = env.run(&[
        "count",
        &db,
        "pets",
        "--where",
        "owner=2",
        "--in",
        "id=[2,3,4]",
    ]);
    assert_eq!(
        (code, out["result"]["count"].clone()),
        (0, serde_json::json!(2))
    );

    let (code, out) = env.run(&["row", &db, "pets", "--key", "id=1"]);
    assert_eq!(code, 0);
    assert_eq!(out["result"]["row"]["photo"]["kind"], "png");
    let (code, out) = env.run(&["row", &db, "pets", "--key", "id=999"]);
    assert_eq!(code, 1, "{out}");

    let (code, out) = env.run(&["refs", &db, "owners", "--key", "id=1", "--rows", "2"]);
    assert_eq!(code, 0, "{out}");
    let referring = &out["result"]["referred_by"][0];
    assert_eq!(
        (referring["table"].as_str(), referring["count"].as_i64()),
        (Some("pets"), Some(12))
    );
    assert_eq!(referring["rows"].as_array().unwrap().len(), 2);
    let (code, out) = env.run(&["refs", &db, "pets", "--key", "id=1"]);
    assert_eq!(code, 0);
    assert_eq!(out["result"]["refers_to"][0]["row"]["name"], "Ada");

    let (code, out) = env.run(&["relationships", &db]);
    assert_eq!(code, 0);
    assert!(
        out["result"]["tables"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["foreign_keys"][0]["references"] == "owners")
    );
    let (code, out) = env.run(&["profile", &db, "pets", "--column", "owner"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = env.run(&["doctor", &db]);
    assert_eq!(
        (code, out["result"]["healthy"].clone()),
        (0, serde_json::json!(true))
    );
}

#[test]
fn values_are_read_whole_searched_and_saved_exactly() {
    let env = Env::new();
    let db = env.database(
        "notes.db",
        &[
            "CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT, data BLOB, id16 BLOB)",
            "INSERT INTO notes VALUES (1, 'start' || printf('%.200000c', 'x') || 'end', zeroblob(100000), x'0123456789ab4def8123456789abcdef')",
        ],
    );
    let (code, out) = env.run(&["value", &db, "notes", "--key", "id=1", "--column", "body"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["bytes"], 200_008);
    assert_eq!(out["result"]["held_in_session"], true);
    let (_, out) = env.run(&[
        "value", &db, "notes", "--key", "id=1", "--column", "body", "--as", "text", "--offset",
        "200005",
    ]);
    assert_eq!(out["result"]["text"], "end");
    let (_, out) = env.run(&[
        "value",
        &db,
        "notes",
        "--key",
        "id=1",
        "--column",
        "body",
        "--find-text",
        "end",
    ]);
    assert_eq!(out["result"]["found_at"], 200_005);
    let saved = env.dir.path().join("body.txt");
    let (code, _) = env.run(&[
        "value",
        &db,
        "notes",
        "--key",
        "id=1",
        "--column",
        "body",
        "--save",
        saved.to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    assert_eq!(std::fs::metadata(&saved).unwrap().len(), 200_008);
    // Saving never replaces a file.
    let (code, _) = env.run(&[
        "value",
        &db,
        "notes",
        "--key",
        "id=1",
        "--column",
        "body",
        "--save",
        saved.to_str().unwrap(),
    ]);
    assert_ne!(code, 0);
    let (_, out) = env.run(&[
        "value", &db, "notes", "--key", "id=1", "--column", "id16", "--as", "decode",
    ]);
    assert_eq!(
        out["result"]["decoded"]["value"],
        "01234567-89ab-4def-8123-456789abcdef"
    );
    let (_, out) = env.run(&[
        "value", &db, "notes", "--key", "id=1", "--column", "data", "--as", "hex", "--length", "4",
    ]);
    assert_eq!(out["result"]["hex"], "00000000");
}

#[test]
fn sql_tools_scripts_exports_and_previews() {
    let env = Env::new();
    let db = env.database("pets.db", PETS);
    let (code, out) = env.run(&["sql", "check", "SELECT 1; UPDATE t SET a = :a"]);
    assert_eq!(code, 0);
    assert_eq!(out["result"]["statements"][1]["query_accepts"], false);
    assert_eq!(out["result"]["statements"][1]["parameters"][0], ":a");
    let (_, out) = env.run(&["sql", "split", "SELECT ';'; SELECT 2"]);
    assert_eq!(out["result"]["statements"].as_array().unwrap().len(), 2);

    let (code, out) = env.run(&[
        "script",
        &db,
        "SELECT count(*) FROM pets; SELECT name FROM owners WHERE id = :id",
        "--params",
        r#"{":id": 2}"#,
    ]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["statements"][1]["rows"][0][0], "Grace");
    // One write anywhere refuses the whole script before anything runs.
    let (code, _) = env.run(&["script", &db, "SELECT 1; DELETE FROM pets"]);
    assert_eq!(code, 4);

    let (code, out) = env.run(&["explain", &db, "SELECT * FROM pets WHERE owner = 1"]);
    assert_eq!(code, 0, "{out}");
    assert!(out["result"]["rows"].to_string().contains("pets_owner"));

    let file = env.dir.path().join("pets.jsonl");
    let (code, out) = env.run(&[
        "export",
        &db,
        file.to_str().unwrap(),
        "--table",
        "pets",
        "--sort",
        "-id",
    ]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["rows"], 2);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.lines().last().unwrap().contains(r#""rows":2"#));
    let (code, _) = env.run(&["export", &db, file.to_str().unwrap(), "--table", "pets"]);
    assert_ne!(code, 0, "exports never overwrite");
    let other = env.dir.path().join("x.jsonl");
    let (code, _) = env.run(&[
        "export",
        &db,
        other.to_str().unwrap(),
        "--sql",
        "DELETE FROM pets",
    ]);
    assert_eq!(code, 4);

    let csv = env.dir.path().join("in.csv");
    std::fs::write(&csv, "a,b\n1,x\n2,\\N\n").unwrap();
    let (code, out) = env.run(&["import", "preview", &db, csv.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["columns"], serde_json::json!(["a", "b"]));
    assert!(out["result"]["rows"][1][1].is_null());

    let other = env.database(
        "other.db",
        &["CREATE TABLE owners(id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT)"],
    );
    let (code, out) = env.run(&["schema", "diff", &db, &other]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["identical"], false);

    let (code, out) = env.run(&["find", env.dir.path().to_str().unwrap()]);
    assert_eq!(code, 0);
    // The test's own activity store is a database file too.
    let found: Vec<_> = out["result"]["databases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["path"].as_str().unwrap().to_owned())
        .collect();
    assert!(found.contains(&db) && found.contains(&other), "{found:?}");
    let (_, help) = env.run(&["help", "--json"]);
    assert!(
        help["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["operation"] == "Admin" && o["withheld"].is_string())
    );
}
