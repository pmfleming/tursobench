//! A disposable environment for running the real binary: a private
//! activity store and runtime folder, and fixture databases.
#![allow(dead_code)]
#[path = "../../../tursobench-db/tests/common/fixture.rs"]
mod fixture;

use serde_json::Value as Json;
use std::process::Command;
use tursobench_db::activity::Store;

pub struct Env {
    pub dir: tempfile::TempDir,
}
impl Env {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }
    pub fn state(&self) -> std::path::PathBuf {
        self.dir.path().join("state")
    }
    /// A private `$XDG_RUNTIME_DIR`, so no test meets a real running app.
    pub fn runtime(&self) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let root = self.dir.path().join("runtime");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        root
    }
    pub fn database(&self, name: &str, statements: &[&str]) -> String {
        let path = self.dir.path().join(name);
        fixture::create(&path, statements);
        std::fs::canonicalize(path)
            .unwrap()
            .to_str()
            .unwrap()
            .into()
    }
    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tursobench-cli"));
        command
            .args(args)
            .env("XDG_STATE_HOME", self.state())
            .env("TURSOBENCH_SESSION", "tests")
            .env("XDG_RUNTIME_DIR", self.runtime());
        command
    }
    /// Exit code and parsed JSON output.
    pub fn run(&self, args: &[&str]) -> (i32, Json) {
        let output = self.command(args).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let json = serde_json::from_str(&text).unwrap_or(Json::String(text.into_owned()));
        (output.status.code().unwrap_or(-1), json)
    }
    pub fn text(&self, args: &[&str]) -> (i32, String) {
        let output = self.command(args).output().unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    }
    pub fn store(&self) -> Store {
        Store::open(&self.state().join("tursobench/activity.db")).unwrap()
    }
}

pub const PETS: &[&str] = &[
    "CREATE TABLE owners(id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
    "CREATE TABLE pets(id INTEGER PRIMARY KEY, owner INTEGER REFERENCES owners(id), name TEXT, photo BLOB)",
    "CREATE INDEX pets_owner ON pets(owner)",
    "CREATE VIEW named AS SELECT name FROM pets",
    "INSERT INTO owners VALUES (1, 'Ada'), (2, 'Grace')",
    "INSERT INTO pets VALUES (1, 1, 'Rex', x'89504e470d0a1a0a'), (2, 2, NULL, NULL)",
];
