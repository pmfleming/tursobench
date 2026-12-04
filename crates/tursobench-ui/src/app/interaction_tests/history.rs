use super::{App, control, egui, fixture, frame_at};
use crate::app::assistant::{OPEN_RECORDED, SENSITIVE};
use crate::app::test_ui::{nodes, pointer};
use std::time::{Duration, Instant};
use tursobench_db::activity::{Caller, NewAction, Outcome, State, Store, process_start};

const SIZE: egui::Vec2 = egui::vec2(1280.0, 720.0);

fn labelled(output: &egui::FullOutput, name: &str) -> bool {
    nodes(output).iter().any(|(_, node)| {
        node.label()
            .or(node.value())
            .is_some_and(|text| text == name)
    })
}
/// Draw frames until the screen shows `name`; the store is read off-thread.
fn shown(app: &mut App, ctx: &egui::Context, name: &str) -> egui::FullOutput {
    let start = Instant::now();
    loop {
        let output = frame_at(app, ctx, SIZE, vec![]);
        if labelled(&output, name) {
            return output;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "never showed {name}: {:?}",
            nodes(&output)
                .iter()
                .filter_map(|(_, n)| n.label().map(str::to_owned))
                .collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn press(app: &mut App, ctx: &egui::Context, name: &str) {
    let output = shown(app, ctx, name);
    let at = control(&output, name).center();
    for pressed in [true, false] {
        frame_at(app, ctx, SIZE, pointer(at, pressed));
    }
}
fn caller(label: &str) -> Caller {
    let pid = std::process::id();
    Caller {
        key: format!("test:{label}"),
        label: label.into(),
        pid,
        start: process_start(pid).unwrap(),
        sid: None,
        tty: None,
    }
}

#[test]
fn the_chat_lists_command_line_sessions_and_reopens_their_sql_with_parameters_unrun() {
    let (dir, ctx, mut app) = fixture(&["CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT)"], false);
    let path = dir.path().join("state/activity.db");
    let store = Store::open(&path).unwrap();
    app.activity = crate::activity::Activity::start_path(Ok(path), || {});
    let database = std::fs::canonicalize(&app.database.tools.database_scope)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let agent = caller("claude");
    let query = |sql| NewAction {
        database: &database,
        command: "query",
        sql: Some(sql),
        parameters: Some(r#"[{"type":"Integer","value":1}]"#),
        arguments: Some("{}"),
        ..Default::default()
    };
    // Recorded while the database is sensitive: no SQL is kept.
    let hidden = store
        .begin(&query("SELECT secret FROM t"), &agent, false)
        .unwrap();
    store
        .finish(hidden, State::Done, &Outcome::default())
        .unwrap();
    store.set_sensitive(&database, false).unwrap();
    let kept = store
        .begin(&query("SELECT v FROM t WHERE id = ?"), &agent, false)
        .unwrap();
    let outcome = Outcome {
        rows: Some(1),
        elapsed_ms: Some(3),
        delivery: Some("complete".into()),
        ..Default::default()
    };
    store.finish(kept, State::Done, &outcome).unwrap();

    app.set_assistant_shown(true);
    shown(&mut app, &ctx, "Command-line history");
    app.database.assistant.history.open = true;
    shown(&mut app, &ctx, "Back to the conversation");
    press(&mut app, &ctx, "Session claude");
    let output = shown(&mut app, &ctx, OPEN_RECORDED);
    assert!(
        labelled(&output, SENSITIVE),
        "the first command kept no SQL"
    );
    assert!(!labelled(&output, "SELECT secret FROM t"));

    press(&mut app, &ctx, OPEN_RECORDED);
    assert_eq!(app.database.document.sql, "SELECT v FROM t WHERE id = ?");
    assert_eq!(
        app.database.document.params,
        r#"[{"type":"Integer","value":1}]"#
    );
    assert!(
        app.database.document.active.is_none(),
        "opening SQL never runs it"
    );

    // A command recorded while the history is open appears without reopening it.
    press(&mut app, &ctx, "Back to sessions");
    shown(&mut app, &ctx, "Session claude");
    let later = store
        .begin(&query("SELECT count(*) FROM t"), &caller("codex"), false)
        .unwrap();
    store
        .finish(
            later,
            State::Failed,
            &Outcome {
                error_kind: Some("busy".into()),
                ..Default::default()
            },
        )
        .unwrap();
    shown(&mut app, &ctx, "Session codex");
}

#[test]
fn the_app_offers_its_open_database_to_the_command_line_tool() {
    use std::os::unix::fs::PermissionsExt;
    use tursobench_cli::{args, control, exec::Context};
    let (dir, ctx, mut app) = fixture(
        &[
            "CREATE TABLE t(id INTEGER PRIMARY KEY)",
            "INSERT INTO t VALUES (7)",
        ],
        false,
    );
    let runtime = dir.path().join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    app._control = Some(control::Server::start_in(&runtime, app.attachable.clone()).unwrap());
    super::wait_until(&mut app, &ctx, |a| !a.attachable.databases().is_empty());
    let database = std::fs::canonicalize(&app.database.tools.database_scope)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(app.attachable.databases(), std::slice::from_ref(&database));

    let attachment = control::find_in(&runtime, &database).expect("the app holds the database");
    let line: Vec<String> = ["query", &database, "SELECT id FROM t"]
        .map(str::to_owned)
        .to_vec();
    let invocation = args::parse(&line).unwrap();
    let context = Context {
        database: database.clone(),
        sensitive: true,
    };
    let report = attachment
        .run(&invocation, &context, Duration::from_secs(30))
        .unwrap();
    assert!(report.ok(), "{:?}", report.error);
    assert_eq!(report.data["rows"][0][0], 7);

    // A closed database is no longer offered.
    super::close_and_wait(&mut app, &ctx);
    app.poll(&ctx);
    assert!(app.attachable.databases().is_empty());
    assert!(control::find_in(&runtime, &database).is_none());
}
