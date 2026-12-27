//! Databases that use engine features beyond SQLite's: they must open, show
//! what the engine shows, and never store a value its schema forbids.
use crate::common::{self, Client};
use tursobench_core::{
    Access, Browse, BrowseOptions, ColumnKind, CommitOutcome, Coordination, Edit, ErrorKind,
    EventKind, Filter, FilterExpr, FilterOp, ImportFormat, ImportSpec, InputKind, Value,
};
use tursobench_db::{
    Diagnostic, Operation, profile,
    schema_compare::{Status, compare},
};

const UUID: &str = "550e8400-e29b-41d4-a716-446655440000";
const OTHER: &str = "650e8400-e29b-41d4-a716-446655440000";

fn text(value: &str) -> Value {
    Value::Text(value.into())
}
fn intact(h: &mut Client) {
    let rows = h.sql("PRAGMA integrity_check").rows;
    assert_eq!(rows, vec![vec![text("ok")]]);
}

#[test]
fn custom_types_show_decoded_values_and_refuse_invalid_ones() {
    let (dir, path) = common::database(
        "types.db",
        &[
            "CREATE TABLE typed(id INTEGER PRIMARY KEY, u uuid, n numeric(10,2), j jsonb, d date) STRICT",
            &format!(
                "INSERT INTO typed VALUES (1, '{UUID}', '12.34', '{{\"a\": 1}}', '2026-01-02')"
            ),
        ],
    );
    let before = common::Files::record(dir.path());
    let mut h = Client::open(&path, Access::ReadOnly);
    let shown = vec![
        Value::Integer(1),
        text(UUID),
        text("12.34"),
        text("{\"a\":1}"),
        text("2026-01-02"),
    ];
    assert_eq!(h.browse("typed", 0).1.rows, vec![shown]);
    h.close();
    assert!(before.unchanged());

    let mut h = Client::open(&path, Access::ReadWrite);
    for (column, invalid) in [(1, "not-a-uuid"), (2, "x"), (3, "{"), (4, "soon")] {
        let outcome = h.update_first("typed", vec![(column, text(invalid))]);
        assert!(matches!(outcome, CommitOutcome::Rejected(_)), "{outcome:?}");
    }
    assert!(
        h.failure("INSERT INTO typed(u) VALUES('not-a-uuid')")
            .is_some()
    );
    let csv = dir.path().join("bad.csv");
    std::fs::write(&csv, "u\nnot-a-uuid\n").unwrap();
    let import = h.run(Operation::Import(ImportSpec {
        source_columns: vec!["u".into()],
        path: csv,
        table: "typed".into(),
        format: ImportFormat::Csv,
        mapping: vec!["u".into()],
        kinds: vec![InputKind::Text],
        null_marker: String::new(),
        atomic: true,
    }));
    assert!(import.transfer.unwrap().error.is_some());
    assert_eq!(h.count("typed"), 1);
    let valid = vec![
        (1, text(OTHER)),
        (2, text("-0.50")),
        (3, text("[1]")),
        (4, Value::Null),
    ];
    common::committed(&h.update_first("typed", valid), Some(1));
    let row = h.browse("typed", 0).1.rows[0].clone();
    assert_eq!(
        row[1..],
        [text(OTHER), text("-0.50"), text("[1]"), Value::Null]
    );
    intact(&mut h);
    let backup = dir.path().join("backup.db");
    let saved = h.run(Operation::BackupAndClose(backup.clone())).transfer;
    assert!(saved.unwrap().error.is_none());
    h.close();
    assert_eq!(Client::open(&backup, Access::ReadOnly).count("typed"), 1);
}

/// Every row of `table` once, in pages continued the way the app continues them.
fn paged(h: &mut Client, table: &str) -> Vec<Value> {
    let mut spec = common::browse(table);
    let mut seen = Vec::new();
    loop {
        let reply = h.run(Operation::Browse(spec.clone()));
        reply.assert_succeeded();
        let Some(last) = reply.result.rows.last().cloned() else {
            return seen;
        };
        seen.extend(reply.result.rows.iter().map(|row| row[1].clone()));
        spec.offset = seen.len();
        let seekable = spec.seekable(reply.table.as_ref().unwrap());
        spec.options.cursor = seekable.then_some(last);
    }
}
#[test]
fn custom_type_keys_page_sort_and_filter_without_losing_rows() {
    let scattered = "(x * 7919) % 100003";
    let cases = [
        (
            "uuid",
            format!("printf('%08x-0000-4000-8000-000000000000', {scattered})"),
            ColumnKind::Ordered,
        ),
        (
            "numeric(10,2)",
            format!("printf('%d.25', {scattered} - 50000)"),
            ColumnKind::Computed,
        ),
        (
            "json",
            format!("printf('{{\"k\":%d}}', {scattered})"),
            ColumnKind::Unordered,
        ),
        ("negated", "x".into(), ColumnKind::Derived),
        ("positive", "x".into(), ColumnKind::Unordered),
        ("reversed", "x".into(), ColumnKind::Derived),
        ("shifted", "x".into(), ColumnKind::Ordered),
        ("int8", "x".into(), ColumnKind::Ordered),
    ];
    for (declared, value, kind) in cases {
        let (_dir, path) = common::database(
            "keys.db",
            &[
                "CREATE TYPE negated(value integer) BASE integer ENCODE 0-value DECODE 0-value",
                "CREATE TYPE reversed(value integer) BASE integer ENCODE 0-value DECODE 0-value OPERATOR '<'",
                "CREATE TYPE shifted(value integer) BASE integer ENCODE value+1 DECODE value OPERATOR '<'",
                "CREATE DOMAIN positive AS integer CHECK (value > 0)",
                &format!("CREATE TABLE t(k {declared} PRIMARY KEY NOT NULL, n INTEGER) STRICT"),
                &format!(
                    "WITH RECURSIVE c(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM c WHERE x<350) INSERT INTO t SELECT {value}, x FROM c"
                ),
            ],
        );
        let mut h = Client::open(&path, Access::ReadOnly);
        let mut seen = paged(&mut h, "t");
        seen.sort_by_key(|v| match v {
            Value::Integer(n) => *n,
            other => panic!("{other:?}"),
        });
        assert_eq!(
            seen,
            (1..=350).map(Value::Integer).collect::<Vec<_>>(),
            "{declared}"
        );
        let (table, page) = h.browse("t", 0);
        assert_eq!(table.columns[0].kind, kind, "{declared}");
        let value = page.rows[3][0].clone();
        let equal = Filter {
            column: 0,
            op: FilterOp::Equal,
            value: value.clone(),
        };
        let within = FilterExpr::In {
            column: 0,
            values: vec![value, page.rows[7][0].clone()],
        };
        for (predicate, rows) in [(FilterExpr::Compare(equal), 1), (within, 2)] {
            let reply = h.run(Operation::Browse(Browse {
                options: BrowseOptions {
                    predicate: Some(Box::new(predicate)),
                    ..Default::default()
                },
                ..common::browse("t")
            }));
            assert_eq!(reply.result.rows.len(), rows, "{declared}");
        }
        h.close();
    }
}

#[test]
fn related_rows_follow_custom_type_keys() {
    let (_dir, path) = common::database(
        "related.db",
        &[
            "CREATE TABLE parent(id uuid PRIMARY KEY, name TEXT) STRICT",
            "CREATE TABLE child(id INTEGER PRIMARY KEY, parent uuid REFERENCES parent(id)) STRICT",
            &format!("INSERT INTO parent VALUES ('{UUID}', 'p')"),
            &format!("INSERT INTO child VALUES (1, '{UUID}')"),
        ],
    );
    let mut h = Client::open(&path, Access::ReadWrite);
    let keys = vec![("id".into(), text(UUID))];
    let table = "parent".into();
    let parent = h.run(Operation::Lookup { table, keys });
    assert_eq!(parent.result.rows, vec![vec![text(UUID), text("p")]]);
    let key = h.inspect("child").foreign_keys[0].clone();
    let mut spec = common::browse("child");
    spec.options.relation = Some(Box::new((key, vec![text(UUID)])));
    let children = h.run(Operation::Browse(spec));
    assert_eq!(
        children.result.rows,
        vec![vec![Value::Integer(1), text(UUID)]]
    );
    h.close();
}

#[test]
fn arrays_and_structs_can_be_read_but_not_edited() {
    let (_dir, path) = common::database(
        "composite.db",
        &[
            "CREATE TYPE point AS STRUCT(x INTEGER, y INTEGER)",
            "CREATE TABLE lists(id INTEGER PRIMARY KEY, v integer[], n TEXT) STRICT",
            "INSERT INTO lists VALUES (1, ARRAY[1,2], 'x')",
            "CREATE TABLE points(id INTEGER PRIMARY KEY, p point) STRICT",
            "CREATE DOMAIN place AS point",
            "CREATE TABLE places(id INTEGER PRIMARY KEY, p place) STRICT",
        ],
    );
    let mut h = Client::open(&path, Access::ReadWrite);
    let (table, page) = h.browse("lists", 0);
    assert_eq!(page.rows[0][1], text("{1,2}"));
    assert!(!table.editable());
    for other in ["points", "places"] {
        assert!(!h.browse(other, 0).0.editable(), "{other}");
    }
    let original = page.rows[0].clone();
    let changes = vec![(2, text("y"))];
    let outcome = h.commit(table, vec![Edit::Update { original, changes }]);
    assert!(matches!(outcome, CommitOutcome::Rejected(_)), "{outcome:?}");
    h.close();
}

/// 2 and 3 are both shown as 1, so a staged row may no longer be the one stored.
#[test]
fn a_key_that_does_not_identify_its_row_is_not_edited() {
    let half =
        "CREATE TYPE half(value integer) BASE integer ENCODE value DECODE value/2 OPERATOR '<'";
    let (_dir, path) = common::database(
        "half.db",
        &[
            half,
            "CREATE TABLE keyed(k half PRIMARY KEY NOT NULL) STRICT",
            "INSERT INTO keyed VALUES(3)",
            "CREATE TABLE plain(id INTEGER PRIMARY KEY, v half, ok bool) STRICT",
            "INSERT INTO plain VALUES(1, 2, 1)",
        ],
    );
    let mut h = Client::open(&path, Access::ReadWrite);
    let (table, page) = h.browse("keyed", 0);
    let original = page.rows[0].clone();
    let outcome = h.commit(table, vec![Edit::Delete { original }]);
    assert!(matches!(outcome, CommitOutcome::Rejected(_)), "{outcome:?}");
    assert_eq!(h.count("keyed"), 1);
    assert!(h.browse("plain", 0).0.editable());
    let export = Operation::ExportTable {
        path: path.with_extension("jsonl"),
        spec: common::browse("plain"),
    };
    let exported = h.run(export).transfer.unwrap();
    assert!(exported.error.is_none() && exported.message.contains("“v”"));
    h.close();
}

#[test]
fn generated_columns_can_be_browsed_and_followed_but_not_edited() {
    let (dir, path) = common::database(
        "generated.db",
        &[
            "CREATE TABLE kind(id INTEGER PRIMARY KEY, name TEXT, label TEXT AS (upper(name)))",
            "CREATE TABLE items(id INTEGER PRIMARY KEY, price INTEGER, twice INTEGER AS (price * 2), kind INTEGER REFERENCES kind(id))",
            "CREATE TABLE plain(id INTEGER PRIMARY KEY, v TEXT)",
            "INSERT INTO kind(id, name) VALUES (1, 'a')",
            "INSERT INTO items(id, price, kind) VALUES (1, 4, 1), (2, 3, 1)",
            "INSERT INTO plain VALUES (1, 'x')",
        ],
    );
    let before = common::Files::record(dir.path());
    let mut h = Client::open(&path, Access::ReadOnly);
    let mut spec = common::browse("items");
    spec.sort = Some(2);
    let sorted = h.run(Operation::Browse(spec));
    let twice: Vec<_> = sorted.result.rows.iter().map(|r| r[2].clone()).collect();
    assert_eq!(twice, [Value::Integer(6), Value::Integer(8)]);
    let table = sorted.table.unwrap();
    assert!(table.columns[2].generated() && !table.editable());
    let (columns, rows) =
        tursobench_db::export::insertable(&table, &sorted.result.columns, &sorted.result.rows);
    let names: Vec<_> = columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "price", "kind"]);
    assert_eq!(
        rows[0],
        [Value::Integer(2), Value::Integer(3), Value::Integer(1)]
    );
    let keys = vec![("id".into(), Value::Integer(1))];
    let kind = h.run(Operation::Lookup {
        table: "kind".into(),
        keys,
    });
    assert_eq!(kind.result.rows[0][2], text("A"));
    let key = h.inspect("items").foreign_keys[0].clone();
    let mut children = common::browse("items");
    children.options.relation = Some(Box::new((key, vec![Value::Integer(1)])));
    assert_eq!(h.run(Operation::Browse(children)).result.rows.len(), 2);
    h.close();
    assert!(before.unchanged());

    let mut h = Client::open(&path, Access::ReadWrite);
    let outcome = h.update_first("items", vec![(1, Value::Integer(9))]);
    assert!(matches!(outcome, CommitOutcome::Rejected(_)), "{outcome:?}");
    common::committed(&h.update_first("plain", vec![(1, text("y"))]), Some(1));
    h.sql("UPDATE items SET price = 5 WHERE id = 1");
    assert_eq!(h.browse("items", 0).1.rows[0][2], Value::Integer(10));
    intact(&mut h);
    let backup = dir.path().join("backup.db");
    let saved = h.run(Operation::BackupAndClose(backup)).transfer;
    assert!(saved.unwrap().error.is_none());
    h.close();
}

#[test]
fn a_schema_the_engine_refuses_is_named_and_left_unchanged() {
    let (dir, path) = common::database(
        "stored.db",
        &["CREATE TABLE t(a INTEGER, b INTEGER AS (a) VIRTUAL)"],
    );
    let mut h = Client::open(&path, Access::ReadWrite);
    assert!(h.run(Operation::Checkpoint).failure.is_none());
    h.close();
    // The engine cannot write a stored column, so turn the virtual one into it.
    let mut bytes = std::fs::read(&path).unwrap();
    let found = bytes.windows(7).position(|w| w == b"VIRTUAL").unwrap();
    bytes[found..found + 7].copy_from_slice(b"STORED ");
    std::fs::write(&path, &bytes).unwrap();
    let before = common::Files::record(dir.path());
    for access in [Access::ReadOnly, Access::ReadWrite] {
        let (_session, event) = common::start(&path, access);
        let EventKind::Failed(failure) = event else {
            panic!("{event:?}");
        };
        assert!(
            failure.message.contains("STORED generated column"),
            "{failure}"
        );
    }
    assert!(before.unchanged());
}

fn mvcc(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let path = dir.path().join("mvcc.db");
    common::block_on(async {
        let db = turso::Builder::new_local(path.to_str().unwrap());
        let c = db.build().await.unwrap().connect().unwrap();
        for sql in [
            "PRAGMA journal_mode = 'mvcc'",
            "CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT)",
            "INSERT INTO t VALUES (1, 'a')",
        ] {
            let mut rows = c.query(sql, ()).await.unwrap();
            while rows.next().await.unwrap().is_some() {}
        }
    });
    path
}
#[test]
fn an_mvcc_database_is_written_by_one_session_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = mvcc(&dir);
    let before = common::Files::record(dir.path());
    let mut h = Client::open(&path, Access::ReadOnly);
    assert_eq!(h.count("t"), 1);
    h.close();
    assert!(before.unchanged());

    let (session, event) = common::start(&path, Access::ReadWrite);
    assert!(
        matches!(event, EventKind::Opened(Coordination::Exclusive)),
        "{event:?}"
    );
    common::close(&session);
    let mut h = Client::open(&path, Access::ReadWrite);
    common::committed(&h.update_first("t", vec![(1, text("b"))]), Some(1));
    h.sql("BEGIN");
    h.sql("INSERT INTO t VALUES (2, 'open')");
    for access in [Access::ReadOnly, Access::ReadWrite] {
        let (_second, event) = common::start(&path, access);
        assert!(
            matches!(&event, EventKind::Failed(f) if f.kind == ErrorKind::Busy),
            "{event:?}"
        );
    }
    h.sql("COMMIT");
    assert!(h.failure("PRAGMA journal_mode = 'wal'").is_some());
    h.close();

    // Committed rows survive reopening, and a backup holds all of them.
    let mut h = Client::open(&path, Access::ReadWrite);
    assert_eq!(h.browse("t", 0).1.rows[0][1], text("b"));
    h.sql("INSERT INTO t VALUES (3, 'last')");
    let backup = dir.path().join("backup.db");
    let saved = h
        .run(Operation::BackupAndClose(backup.clone()))
        .transfer
        .unwrap();
    assert!(saved.error.is_none(), "{}", saved.message);
    h.close();
    let mut copy = Client::open(&backup, Access::ReadOnly);
    assert_eq!(copy.count("t"), 3);
    intact(&mut copy);
    copy.close();
    // The engine would give both of these databases one log.
    let first = dir.path().join("mvcc.sqlite");
    let mut h = Client::open(&path, Access::ReadWrite);
    let refused = h
        .run(Operation::BackupAndClose(first.clone()))
        .transfer
        .unwrap();
    assert!(refused.error.is_some() && !first.exists(), "{refused:?}");
    h.close();
    let second = dir.path().join("mvcc.other");
    for name in [&first, &second] {
        std::fs::copy(&path, name).unwrap();
        for (opened, named) in [(&path, name), (name, &path)] {
            let (_session, event) = common::start(opened, Access::ReadOnly);
            let named = named.to_str().unwrap();
            assert!(
                matches!(&event, EventKind::Failed(f) if f.message.contains(named)),
                "{event:?}"
            );
        }
        std::fs::remove_file(name).unwrap();
    }
    // A reader keeps a writer out, and the refusal says why.
    let reader = Client::open(&path, Access::ReadOnly);
    let (_writer, event) = common::start(&path, Access::ReadWrite);
    assert!(
        matches!(&event, EventKind::Failed(f) if f.kind == ErrorKind::Busy),
        "{event:?}"
    );
    reader.close();
}

/// Written by SQLite: `early` with a unique index, then the FTS5 table
/// `search`, then `late`.
const SQLITE_FTS5: &[u8] = include_bytes!("../fixtures/sqlite-fts5.bin");

#[test]
fn a_database_the_engine_loads_in_part_is_read_only_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fts5.db");
    std::fs::write(&path, SQLITE_FTS5).unwrap();
    let before = common::Files::record(dir.path());
    let (_session, event) = common::start(&path, Access::ReadWrite);
    let EventKind::Failed(refused) = event else {
        panic!("the engine would leave the index of `early` out of date: {event:?}");
    };
    assert!(refused.message.contains("“search”"), "{refused}");
    assert!(before.unchanged());

    let mut h = Client::open(&path, Access::ReadOnly);
    let early = h.run(Operation::Browse(common::browse("early")));
    early.assert_succeeded();
    assert_eq!(early.result.rows.len(), 2);
    let late = h.run(Operation::Count("late".into()));
    let missing = late.result.completion.unwrap().error.unwrap();
    assert!(missing.message.contains("“search”"), "{missing}");
    for check in [Diagnostic::Integrity, Diagnostic::ForeignKeys] {
        let reply = h.run(Operation::Diagnostic(check));
        let error = reply
            .failure
            .or_else(|| reply.result.completion.unwrap().error)
            .unwrap();
        assert!(error.message.contains("cannot check"), "{error}");
    }
    h.close();
    assert!(before.unchanged());
}

/// Turso 0.8.3 left orphans, and could undo half of a failed statement.
#[test]
fn deletes_cascade_within_a_table_and_failed_updates_change_nothing() {
    let (_dir, path) = common::database(
        "tree.db",
        &[
            "CREATE TABLE tree(id INTEGER PRIMARY KEY, up INTEGER REFERENCES tree(id) ON DELETE CASCADE)",
            "INSERT INTO tree VALUES(1,NULL),(2,1),(3,2),(4,3),(9,NULL)",
            "CREATE TABLE n(id INTEGER PRIMARY KEY)",
            "INSERT INTO n VALUES(1),(2),(5),(15)",
        ],
    );
    let mut h = Client::open(&path, Access::ReadWrite);
    h.sql("DELETE FROM tree WHERE id = 1");
    let left = h.sql("SELECT id FROM tree").rows;
    assert_eq!(left, [[Value::Integer(9)]]);

    h.sql("BEGIN");
    let failed = h.failure("UPDATE n SET id = id + 10");
    assert!(failed.is_some(), "5 becomes 15, which exists");
    h.sql("COMMIT");
    let kept = h.sql("SELECT id FROM n ORDER BY id").rows;
    assert_eq!(kept, [1, 2, 5, 15].map(|id| [Value::Integer(id)]));
    h.close();
}

#[test]
fn a_changed_type_definition_is_a_schema_difference() {
    let snapshot = |shift: i32| {
        let ty = format!(
            "CREATE TYPE moved(value integer) BASE integer ENCODE value+{shift} DECODE value-{shift}"
        );
        let (_dir, path) = common::database(
            "types.db",
            &[
                &ty,
                "CREATE DOMAIN positive AS integer CHECK (value > 0)",
                "CREATE TABLE t(v moved, p positive) STRICT",
            ],
        );
        let mut h = Client::open(&path, Access::ReadOnly);
        let snapshot = h.run(Operation::CaptureSchema).snapshot.unwrap();
        h.close();
        snapshot
    };
    let changed: Vec<_> = compare(&snapshot(1), &snapshot(2))
        .into_iter()
        .filter(|d| d.status != Status::Identical)
        .map(|d| (d.kind, d.name, d.migration))
        .collect();
    assert_eq!(changed, [("type".into(), "moved".into(), None)]);
}

#[test]
fn decimals_filter_and_profile_by_number_and_keep_every_digit() {
    let (_dir, path) = common::database(
        "decimals.db",
        &[
            "CREATE TABLE t(id INTEGER PRIMARY KEY, n numeric(18,2), twice INTEGER AS (id*2) VIRTUAL) STRICT",
            "INSERT INTO t(id, n) VALUES(1,'-5.00'),(2,'2.00'),(3,'10.00'),(4,'900719925474099.11'),(5,NULL)",
            "CREATE INDEX by_n ON t(n)",
        ],
    );
    let mut h = Client::open(&path, Access::ReadOnly);
    let cases = [
        (FilterOp::Less, "10.00", vec![1, 2]),
        (FilterOp::GreaterOrEqual, "9", vec![3, 4]),
        (FilterOp::Equal, "2", vec![2]),
        (FilterOp::Equal, "900719925474099.11", vec![4]),
        (FilterOp::NotEqual, "10", vec![1, 2, 4, 5]),
    ];
    for (op, value, ids) in cases {
        let filter = Filter {
            column: 1,
            op,
            value: text(value),
        };
        let reply = h.run(Operation::Browse(Browse {
            filters: vec![filter],
            ..common::browse("t")
        }));
        reply.assert_succeeded();
        let found: Vec<_> = reply.result.rows.iter().map(|r| r[0].clone()).collect();
        assert_eq!(
            found,
            ids.into_iter().map(Value::Integer).collect::<Vec<_>>(),
            "{op:?} {value}"
        );
    }
    let profile = h.run(Operation::Profile(profile::Request {
        table: "t".into(),
        column: None,
        sample_rows: Some(3),
    }));
    profile.assert_succeeded();
    let metric = |column: &str, name: &str| {
        let row = profile
            .result
            .rows
            .iter()
            .find(|r| r[0] == text(column) && r[1] == text(name));
        row.unwrap_or_else(|| panic!("{column} {name}"))[2].clone()
    };
    assert_eq!(metric("n", "minimum"), text("-5.00"));
    assert_eq!(metric("n", "maximum"), text("10.00"));
    assert_eq!(metric("n", "numeric sum (real)"), Value::Real(7.0));
    assert_eq!(metric("twice", "maximum"), Value::Integer(6));
    h.close();
}
