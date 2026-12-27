use crate::common::{self, Client};
use std::time::Duration;
use tursobench_core::{Access, Bindings, Budget, ErrorKind, EventKind, TransactionState, Value};
use tursobench_db::Operation;

const WAIT: Duration = Duration::from_secs(30);

fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    common::database(
        "remote.db",
        &[
            "CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT)",
            "INSERT INTO notes VALUES (1, 'one'), (2, 'two')",
        ],
    )
}
fn read(sql: &str) -> Operation {
    Operation::Read {
        sql: sql.into(),
        parameters: Bindings::Positional(vec![]),
        budget: Budget::default(),
    }
}
fn finished(events: &[EventKind]) -> &tursobench_core::Completion {
    match events.last() {
        Some(EventKind::Finished(c)) => c,
        other => panic!("expected Finished, got {other:?}"),
    }
}
fn rows(events: &[EventKind]) -> Vec<Vec<Value>> {
    events
        .iter()
        .filter_map(|e| match e {
            EventKind::Rows(r) => Some(r.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn remote_calls_get_their_own_events_and_the_stream_gets_none() {
    let (_dir, path) = fixture();
    let client = Client::open(&path, Access::ReadWrite);
    let remote = client.session.remote();
    assert_eq!(remote.access(), Access::ReadWrite);

    let events = remote
        .call(read("SELECT body FROM notes ORDER BY id"), WAIT)
        .unwrap();
    assert!(matches!(events[0], EventKind::Columns(_)));
    assert_eq!(
        rows(&events),
        vec![
            vec![Value::Text("one".into())],
            vec![Value::Text("two".into())]
        ]
    );
    assert!(finished(&events).error.is_none());
    // Nothing reached the UI's stream.
    assert!(client.session.events.try_recv().is_err());

    // A remote write that commits invalidates the app's other views.
    let events = remote
        .call(
            Operation::Script {
                sql: "INSERT INTO notes VALUES (3, 'three')".into(),
                parameters: Bindings::Positional(vec![]),
                atomic: true,
                budget: Budget::default(),
            },
            WAIT,
        )
        .unwrap();
    assert!(events.iter().any(|e| matches!(
        e,
        EventKind::ScriptOutcome {
            rolled_back: false,
            ..
        }
    )));
    let invalidated = client.session.events.recv_timeout(WAIT).unwrap();
    assert!(matches!(invalidated.kind, EventKind::Invalidated { .. }));
    assert_eq!(invalidated.ticket.request, 0);
}

#[test]
fn the_read_lane_refuses_writes_and_sees_only_committed_data() {
    let (_dir, path) = fixture();
    let mut client = Client::open(&path, Access::ReadWrite);
    let remote = client.session.remote();
    for refused in [
        "DELETE FROM notes",
        "INSERT INTO notes VALUES (9, 'x')",
        "CREATE TABLE x(a)",
        "PRAGMA query_only = 0",
        "PRAGMA query_only(0)",
        "PRAGMA user_version = 3",
        "BEGIN",
        "EXPLAIN DELETE FROM notes",
        "SELECT 1; DELETE FROM notes",
    ] {
        let events = remote.call(read(refused), WAIT).unwrap();
        match events.last() {
            Some(EventKind::Failed(f)) => assert_ne!(f.kind, ErrorKind::Engine, "{refused}"),
            other => panic!("{refused} was not refused: {other:?}"),
        }
    }
    for allowed in [
        "PRAGMA table_info(notes)",
        "PRAGMA page_count",
        "EXPLAIN QUERY PLAN SELECT * FROM notes",
        "EXPLAIN SELECT * FROM notes",
        "WITH n AS (SELECT 1) SELECT * FROM n",
        "VALUES (1), (2)",
    ] {
        let events = remote.call(read(allowed), WAIT).unwrap();
        assert!(
            finished(&events).error.is_none(),
            "{allowed}: {:?}",
            finished(&events).error
        );
    }
    assert_eq!(
        rows(
            &remote
                .call(read("SELECT count(*) FROM notes"), WAIT)
                .unwrap()
        ),
        vec![vec![Value::Integer(2)]]
    );

    // The editor's uncommitted insert stays invisible to the read lane.
    client.sql("BEGIN");
    client.sql("INSERT INTO notes VALUES (5, 'five')");
    let events = remote
        .call(read("SELECT count(*) FROM notes"), WAIT)
        .unwrap();
    assert_eq!(rows(&events), vec![vec![Value::Integer(2)]]);
    client.sql("ROLLBACK");
}

#[test]
fn a_closing_session_answers_waiting_remote_calls() {
    let (_dir, path) = fixture();
    let client = Client::open(&path, Access::ReadOnly);
    let remote = client.session.remote();
    client.session.close();
    let error = remote.call(read("SELECT 1"), WAIT).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Interrupted);
}

#[test]
fn a_write_past_its_timeout_is_undone_before_the_caller_is_told() {
    let (_dir, path) = fixture();
    let mut client = Client::open(&path, Access::ReadWrite);
    let remote = client.session.remote();
    let write = Operation::Execute {
        sql: "WITH RECURSIVE n(x) AS (VALUES(10) UNION ALL SELECT x+1 FROM n WHERE x<100000000) INSERT INTO notes SELECT x,'x' FROM n".into(),
        parameters: vec![],
        budget: Budget::default(),
    };
    let failure = remote.call(write, Duration::from_millis(200)).unwrap_err();
    assert_eq!(failure.kind, ErrorKind::Interrupted, "{failure}");
    assert!(failure.message.contains("was stopped"), "{failure}");
    assert_eq!(client.count("notes"), 2);
    client.close();
}

/// Timeouts that land before, during and after a short write: the answer must
/// say what happened to it.
#[test]
fn a_timeout_near_the_end_of_a_write_reports_what_happened() {
    let (_dir, path) = fixture();
    let mut client = Client::open(&path, Access::ReadWrite);
    let remote = client.session.remote();
    let (mut kept, mut stopped) = (0, 0);
    for step in 0..120 {
        let before = client.count("notes");
        let insert = "INSERT INTO notes(body) VALUES('x')";
        let write = match step % 3 {
            0 => common::execute(insert, Budget::default()),
            1 => common::script(&format!("{insert}; {insert}"), true),
            _ => {
                client.sql("BEGIN");
                client.sql(insert);
                common::execute("COMMIT", Budget::default())
            }
        };
        let answer = remote.call(write, Duration::from_micros(step * 15));
        if answer.is_err() && client.count("notes") == before {
            stopped += 1;
        }
        let state = client.query("SELECT 1", vec![]).completion.unwrap();
        if state.transaction == TransactionState::Active {
            assert!(answer.is_err(), "the commit did not happen");
            client.sql("ROLLBACK");
        }
        let changed = client.count("notes") > before;
        match answer {
            Ok(events) => {
                assert!(finished(&events).error.is_none());
                assert!(changed, "step {step} was reported as done: {events:?}");
                kept += 1;
            }
            Err(failure) => {
                assert_eq!(failure.kind, ErrorKind::Interrupted, "{failure}");
                assert!(!changed, "step {step} was reported as stopped");
            }
        }
    }
    assert!(kept > 0, "stopped {stopped}");
    client.close();
}
