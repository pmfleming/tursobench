//! Changes to a database. Nothing here runs until an approval for the exact
//! command has been claimed; [`crate::exec::run`] refuses every write.
use crate::{
    args::{Invocation, Usage},
    cells,
    exec::{Outcome, bindings, budget, columns_json, delivery_name},
    report::{Exit, Grid, Report, kind_name},
    rows::{column, value},
    spec::Writes,
    target::Target,
};
use serde_json::{Map, Value as Json, json};
use std::{path::PathBuf, sync::Arc};
use tursobench_core::{
    Bindings, Column, CommitOutcome, DraftBatch, Edit, ErrorKind, EventKind, Failure, ImportFormat,
    ImportSpec, InputKind, Table, Value, quote_identifier,
};
use tursobench_db::Operation;

/// Whether the command line asks to change the database.
pub fn is_write(invocation: &Invocation) -> bool {
    match invocation.command.writes {
        Writes::Always => true,
        Writes::WithFlag => invocation.flag("write"),
        Writes::Never => false,
    }
}

/// Runs a write whose approval has been claimed.
pub(crate) fn run_approved(
    invocation: &Invocation,
    target: &dyn Target,
    report: Report,
) -> Outcome {
    if target.access() != tursobench_core::Access::ReadWrite {
        return Err(Failure {
            kind: ErrorKind::ReadOnly,
            message: "The database is open read-only".into(),
        }
        .into());
    }
    match invocation.command.name {
        "query" | "script" => script(invocation, target, report),
        "edit" => edit(invocation, target, report),
        "import" => import(invocation, target, report),
        "migrate" => migrate(invocation, target, report),
        "checkpoint" => transfer(target, Operation::Checkpoint, report),
        "backup" => {
            if target.attached() {
                return Ok(report.refused(
                    "TursoBench has this database open; a backup closes the session, so close it in TursoBench first",
                ));
            }
            let path = PathBuf::from(invocation.get("destination").unwrap_or_default());
            transfer(target, Operation::BackupAndClose(path), report)
        }
        other => Err(Failure::input(format!("`{other}` does not write")).into()),
    }
}

/// A script's statement results, its rollback and its summary, as a report.
fn script_report(mut report: Report, events: Vec<EventKind>) -> Outcome {
    let mut statements = vec![];
    let mut last = None;
    let mut rolled_back = false;
    let mut summary = None;
    for event in events {
        match event {
            EventKind::ScriptResult(result) => {
                statements.push(json!({
                    "sql": result.sql,
                    "columns": columns_json(&result.columns),
                    "rows": result.rows.iter().map(|r| r.iter().map(cells::natural).collect::<Vec<_>>()).collect::<Vec<_>>(),
                    "changed": result.completion.changed,
                    "delivery": delivery_name(result.completion.delivery),
                    "error": result.completion.error.as_ref().map(|e| json!({"kind": kind_name(e.kind), "message": e.message})),
                }));
                last = Some(result);
            }
            EventKind::ScriptOutcome { rolled_back: r, .. } => rolled_back = r,
            EventKind::Finished(c) => summary = Some(c),
            EventKind::Failed(f) => return Err(f.into()),
            _ => {}
        }
    }
    let summary = summary.ok_or_else(|| Failure::input("The script ended without a result"))?;
    let changed: u64 = statements
        .iter()
        .filter_map(|s| s["changed"].as_u64())
        .sum();
    report.data = json!({
        "statements": statements,
        "changed": changed,
        "committed": summary.error.is_none() && !rolled_back,
        "rolled_back": rolled_back,
        "elapsed_ms": summary.elapsed_ms,
    });
    report.outcome.changed = Some(changed);
    report.outcome.elapsed_ms = Some(summary.elapsed_ms);
    if let Some(result) = last {
        report.outcome.rows = Some(result.rows.len() as u64);
        report.grid = Some(Grid {
            columns: result.columns,
            rows: result.rows,
            table: None,
            scope: "query-result".into(),
        });
    }
    if rolled_back {
        report.notes.push("Rolled back: nothing changed".into());
    }
    Ok(match summary.error {
        Some(error) => report.failed(error),
        None if summary.transaction == tursobench_core::TransactionState::Unknown => {
            let mut report = report.failed(Failure {
                kind: ErrorKind::Unknown,
                message: "The commit's outcome is unknown; inspect the database before retrying"
                    .into(),
            });
            report.exit = Exit::Unknown;
            report
        }
        None => report,
    })
}

fn write_parameters(invocation: &Invocation) -> Result<Bindings, Usage> {
    match bindings(invocation)? {
        Bindings::Positional(values) if !values.is_empty() => Err(Usage(
            "Writes take named parameters: --params '{\":name\": value}' with :name in the SQL"
                .into(),
        )),
        other => Ok(other),
    }
}

fn script(invocation: &Invocation, target: &dyn Target, report: Report) -> Outcome {
    let sql = invocation.get("sql").unwrap_or_default().to_owned();
    let events = target.call(Operation::Script {
        sql,
        parameters: write_parameters(invocation)?,
        atomic: true,
        budget: budget(invocation)?,
    })?;
    script_report(report, events)
}

fn migrate(invocation: &Invocation, target: &dyn Target, report: Report) -> Outcome {
    let expected = match target.call(Operation::CaptureSchema)?.into_iter().last() {
        Some(EventKind::SchemaSnapshot(s)) => s,
        Some(EventKind::Failed(f)) => return Err(f.into()),
        other => return Err(Failure::input(format!("Unexpected answer {other:?}")).into()),
    };
    let sql = invocation.get("sql").unwrap_or_default().to_owned();
    let events = target.call(Operation::Migration {
        sql,
        expected: Arc::new(expected),
    })?;
    script_report(report, events)
}

fn transfer(target: &dyn Target, operation: Operation, mut report: Report) -> Outcome {
    let outcome = match target.call(operation)?.into_iter().last() {
        Some(EventKind::TransferFinished(o)) => o,
        Some(EventKind::Failed(f)) => return Err(f.into()),
        other => return Err(Failure::input(format!("Unexpected answer {other:?}")).into()),
    };
    report.data = json!({
        "rows": outcome.rows,
        "changed": outcome.changed,
        "completed": outcome.error.is_none(),
        "message": outcome.message,
    });
    report.outcome.rows = Some(outcome.rows);
    report.outcome.changed = Some(outcome.changed);
    Ok(match outcome.error {
        Some(error) => report.failed(error),
        None if outcome.transaction == tursobench_core::TransactionState::Unknown => {
            let mut report = report.failed(Failure {
                kind: ErrorKind::Unknown,
                message: "The outcome is unknown; inspect the database before retrying".into(),
            });
            report.exit = Exit::Unknown;
            report
        }
        None => report,
    })
}

/// One change `edit` asks for.
enum Change {
    Update {
        key: Vec<(String, Value)>,
        set: Vec<(String, Value)>,
    },
    Insert {
        set: Vec<(String, Value)>,
    },
    Delete {
        key: Vec<(String, Value)>,
    },
}
fn pairs(texts: &[String], what: &str) -> Result<Vec<(String, Value)>, Usage> {
    texts
        .iter()
        .map(|text| {
            let (name, raw) = text
                .split_once('=')
                .ok_or_else(|| Usage(format!("--{what} `{text}`: write column=value")))?;
            Ok((name.trim().to_owned(), value(raw)?))
        })
        .collect()
}
fn object_pairs(value: &Json, what: &str) -> Result<Vec<(String, Value)>, Usage> {
    let Json::Object(map) = value else {
        return Err(Usage(format!(
            "--batch: `{what}` must be an object of column: value"
        )));
    };
    map.iter()
        .map(|(k, v)| {
            Value::from_input(v.clone())
                .map(|v| (k.clone(), v))
                .map_err(|e| Usage(format!("--batch {k}: {}", e.message)))
        })
        .collect()
}
fn changes(invocation: &Invocation) -> Result<Vec<Change>, Usage> {
    if let Some(batch) = invocation.get("batch") {
        if invocation.given("key")
            || invocation.given("set")
            || invocation.flag("insert")
            || invocation.flag("delete")
        {
            return Err(Usage(
                "--batch replaces --key, --set, --insert and --delete".into(),
            ));
        }
        let Ok(Json::Array(items)) = serde_json::from_str::<Json>(batch) else {
            return Err(Usage("--batch must be a JSON array".into()));
        };
        if items.is_empty() || items.len() > 1000 {
            return Err(Usage("--batch holds 1-1,000 changes".into()));
        }
        return items
            .iter()
            .map(|item| match item["op"].as_str() {
                Some("update") => Ok(Change::Update {
                    key: object_pairs(&item["key"], "key")?,
                    set: object_pairs(&item["set"], "set")?,
                }),
                Some("insert") => Ok(Change::Insert {
                    set: object_pairs(&item["set"], "set")?,
                }),
                Some("delete") => Ok(Change::Delete {
                    key: object_pairs(&item["key"], "key")?,
                }),
                _ => Err(Usage(
                    "--batch: each change needs \"op\": update, insert or delete".into(),
                )),
            })
            .collect();
    }
    let key = pairs(invocation.all("key"), "key")?;
    let set = pairs(invocation.all("set"), "set")?;
    let change = match (invocation.flag("insert"), invocation.flag("delete")) {
        (true, true) => return Err(Usage("Use --insert or --delete, not both".into())),
        (true, false) if key.is_empty() && !set.is_empty() => Change::Insert { set },
        (true, false) => return Err(Usage("--insert takes --set values and no --key".into())),
        (false, true) if !key.is_empty() && set.is_empty() => Change::Delete { key },
        (false, true) => return Err(Usage("--delete takes --key and no --set".into())),
        (false, false) if !key.is_empty() && !set.is_empty() => Change::Update { key, set },
        (false, false) => {
            return Err(Usage("Give --key and --set to update, --insert with --set, --delete with --key, or --batch".into()));
        }
    };
    Ok(vec![change])
}

fn literal(value: &Value) -> String {
    match value {
        Value::Null => "NULL".into(),
        Value::Integer(n) => n.to_string(),
        Value::Real(n) => format!("{n:?}"),
        Value::Text(s) => format!("'{}'", s.replace('\'', "''")),
        Value::Blob(b) => format!("X'{}'", cells::hex(b)),
        Value::Deferred(_) => "…".into(),
    }
}
fn assignments(pairs: &[(String, Value)], separator: &str) -> String {
    pairs
        .iter()
        .map(|(c, v)| format!("{} = {}", quote_identifier(c), literal(v)))
        .collect::<Vec<_>>()
        .join(separator)
}
/// What `edit` asks for, as statements a person reads before approving.
/// The commit's own SQL also matches every original value of each row.
fn described(table: &str, changes: &[Change]) -> Vec<String> {
    let table = quote_identifier(table);
    changes
        .iter()
        .map(|change| match change {
            Change::Update { key, set } => format!(
                "UPDATE {table} SET {} WHERE {}",
                assignments(set, ", "),
                assignments(key, " AND ")
            ),
            Change::Insert { set } => format!(
                "INSERT INTO {table} ({}) VALUES ({})",
                set.iter()
                    .map(|(c, _)| quote_identifier(c))
                    .collect::<Vec<_>>()
                    .join(", "),
                set.iter()
                    .map(|(_, v)| literal(v))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Change::Delete { key } => {
                format!("DELETE FROM {table} WHERE {}", assignments(key, " AND "))
            }
        })
        .collect()
}

/// The table's descriptor as the session's browse path reads it, which a
/// commit checks the schema against.
fn descriptor(target: &dyn Target, name: &str) -> Result<Table, Failure> {
    let spec = tursobench_core::Browse {
        options: tursobench_core::BrowseOptions {
            page_rows: 1,
            ..Default::default()
        },
        table: name.into(),
        offset: 0,
        sort: None,
        descending: false,
        filters: vec![],
    };
    for event in target.call(Operation::Browse(spec))? {
        match event {
            EventKind::Table(t) => return Ok(t),
            EventKind::Failed(f) => return Err(f),
            _ => {}
        }
    }
    Err(Failure::input(format!("No table {name}")))
}

fn edit(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let name = invocation.get("table").unwrap_or_default();
    let changes = changes(invocation)?;
    let table = descriptor(target, name)?;
    let index = |c: &str| column(&table, c);
    let mut edits = vec![];
    for change in &changes {
        let original = |key: &Vec<(String, Value)>| -> Result<Vec<Value>, crate::exec::Step> {
            let keys = key
                .iter()
                .map(|(c, v)| Ok((table.columns[index(c)?].name.clone(), v.clone())))
                .collect::<Result<Vec<_>, Usage>>()?;
            let out = crate::exec::succeeded(target.call(Operation::Lookup {
                table: table.name.clone(),
                keys,
            })?)?;
            let mut rows = out.rows.into_iter();
            let row = rows.next().ok_or_else(|| {
                Failure::input(format!(
                    "No row in {} with {}",
                    table.name,
                    assignments(key, " AND ")
                ))
            })?;
            if rows.next().is_some() {
                return Err(Failure::input(
                    "The key matches more than one row; give every primary-key column",
                )
                .into());
            }
            if row.iter().any(|v| matches!(v, Value::Deferred(_))) {
                return Err(Failure::input(
                    "The row holds a value too large to match exactly; edit it in TursoBench",
                )
                .into());
            }
            Ok(row)
        };
        edits.push(match change {
            Change::Update { key, set } => Edit::Update {
                original: original(key)?,
                changes: set
                    .iter()
                    .map(|(c, v)| Ok((index(c)?, v.clone())))
                    .collect::<Result<_, Usage>>()?,
            },
            Change::Delete { key } => Edit::Delete {
                original: original(key)?,
            },
            Change::Insert { set } => {
                let mut values = vec![None; table.columns.len()];
                for (c, v) in set {
                    values[index(c)?] = Some(v.clone());
                }
                Edit::Insert { values }
            }
        });
    }
    let batch = DraftBatch {
        table: table.clone(),
        edits,
    };
    let statements = batch.preview()?;
    let outcome = match target
        .call(Operation::CommitEdits(batch))?
        .into_iter()
        .last()
    {
        Some(EventKind::EditsCommitted(o)) => o,
        Some(EventKind::Failed(f)) => return Err(f.into()),
        other => return Err(Failure::input(format!("Unexpected answer {other:?}")).into()),
    };
    report.data = json!({
        "table": table.name,
        "requested": described(&table.name, &changes),
        "statements": statements.iter().map(|s| json!({"sql": s.sql, "parameters": s.parameters.iter().map(cells::natural).collect::<Vec<_>>()})).collect::<Vec<_>>(),
    });
    Ok(match outcome {
        CommitOutcome::Committed { operations } => {
            report.data["committed"] = json!(operations);
            report.outcome.changed = Some(operations as u64);
            report
        }
        CommitOutcome::Rejected(f) => {
            report.data["committed"] = json!(0);
            report.failed(f)
        }
        CommitOutcome::Unknown(f) => {
            let mut report = report.failed(Failure {
                kind: ErrorKind::Unknown,
                message: f.message,
            });
            report.exit = Exit::Unknown;
            report
        }
    })
}

pub(crate) fn import_format(invocation: &Invocation) -> Result<ImportFormat, Usage> {
    let path = PathBuf::from(invocation.get("file").unwrap_or_default());
    let named = invocation.get("format-in").map(str::to_owned).or_else(|| {
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
    });
    match named.as_deref() {
        Some("jsonl" | "ndjson") => Ok(ImportFormat::JsonLines),
        Some("json") => Ok(ImportFormat::Json),
        Some("csv") => Ok(ImportFormat::Csv),
        Some("tsv" | "tab") => Ok(ImportFormat::Tsv),
        _ => Err(Usage(
            "Say the file's format with --format-in jsonl|json|csv|tsv".into(),
        )),
    }
}

fn import(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let path = PathBuf::from(invocation.get("file").unwrap_or_default());
    let format = import_format(invocation)?;
    let kinds = match invocation.get("types") {
        None => vec![],
        Some(list) => list
            .split(',')
            .map(|k| match k.trim() {
                "text" => Ok(InputKind::Text),
                "integer" => Ok(InputKind::Integer),
                "real" => Ok(InputKind::Real),
                "blob" => Ok(InputKind::Blob),
                other => Err(Usage(format!(
                    "--types: `{other}` is not text, integer, real or blob"
                ))),
            })
            .collect::<Result<Vec<_>, _>>()?,
    };
    let null_marker = invocation.get("null").unwrap_or("\\N").to_owned();
    let preview = match target
        .call(Operation::PreviewImport {
            path: path.clone(),
            format,
            kinds: kinds.clone(),
            null_marker: null_marker.clone(),
        })?
        .into_iter()
        .last()
    {
        Some(EventKind::ImportPreview(p)) => p,
        Some(EventKind::Failed(f)) => return Err(f.into()),
        other => return Err(Failure::input(format!("Unexpected answer {other:?}")).into()),
    };
    let table = crate::rows::inspect(target, invocation.get("table").unwrap_or_default())?.table;
    let mut chosen: Map<String, Json> = Map::new();
    for text in invocation.all("map") {
        let (source, target_column) = text
            .split_once('=')
            .ok_or_else(|| Usage(format!("--map `{text}`: write source=column")))?;
        if !preview.columns.iter().any(|c| c == source.trim()) {
            return Err(Usage(format!("--map: the file has no column `{}`", source.trim())).into());
        }
        let target_column = target_column.trim();
        let named = if target_column.is_empty() {
            String::new()
        } else {
            table.columns[column(&table, target_column)?].name.clone()
        };
        chosen.insert(source.trim().into(), json!(named));
    }
    let mapping: Vec<String> = preview
        .columns
        .iter()
        .map(|source| match chosen.get(source) {
            Some(target) => target.as_str().unwrap_or_default().to_owned(),
            None => table
                .columns
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(source))
                .map(|c| c.name.clone())
                .unwrap_or_default(),
        })
        .collect();
    if mapping.iter().all(String::is_empty) {
        return Err(Usage(format!(
            "No file column matches a column of {}; map them with --map source=column",
            table.name
        ))
        .into());
    }
    let spec = ImportSpec {
        source_columns: preview.columns.clone(),
        path: path.clone(),
        table: table.name.clone(),
        format,
        mapping: mapping.clone(),
        kinds,
        null_marker,
        atomic: !invocation.flag("batches"),
    };
    report = transfer(target, Operation::Import(spec), report)?;
    report.data["mapping"] = json!(
        preview
            .columns
            .iter()
            .zip(&mapping)
            .map(|(s, t)| json!({"from": s, "to": (!t.is_empty()).then_some(t)}))
            .collect::<Vec<_>>()
    );
    Ok(report)
}

/// What a request asks for, shown to the person deciding. It needs no
/// database: SQL as given, edits as plain statements, files by name.
pub fn summary(invocation: &Invocation) -> Json {
    let mut summary = json!({"command": invocation.command.name});
    if let Some(sql) = invocation.get("sql") {
        summary["sql"] = json!(sql);
    }
    if let Ok(parameters) = bindings(invocation)
        && !matches!(&parameters, Bindings::Positional(v) if v.is_empty())
    {
        summary["parameters"] = serde_json::to_value(&parameters).unwrap_or_default();
    }
    match invocation.command.name {
        "edit" => match changes(invocation) {
            Ok(changes) => {
                summary["sql"] = json!(
                    described(invocation.get("table").unwrap_or_default(), &changes).join(";\n")
                );
                summary["changes"] = json!(changes.len());
            }
            Err(usage) => summary["problem"] = json!(usage.0),
        },
        "import" => {
            summary["file"] = json!(invocation.get("file"));
            summary["table"] = json!(invocation.get("table"));
            summary["map"] = json!(invocation.all("map"));
            summary["types"] = json!(invocation.get("types"));
            summary["all_or_nothing"] = json!(!invocation.flag("batches"));
        }
        "backup" => summary["destination"] = json!(invocation.get("destination")),
        _ => {}
    }
    summary
}

/// Columns for a request listing.
pub(crate) fn columns(names: &[&str]) -> Vec<Column> {
    names
        .iter()
        .map(|n| Column {
            name: (*n).into(),
            declared_type: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(words: &[&str]) -> Invocation {
        crate::args::parse(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>()).unwrap()
    }
    #[test]
    fn edits_read_as_the_statements_they_ask_for() {
        let i = line(&[
            "edit",
            "/x.db",
            "items",
            "--key",
            "id=4",
            "--set",
            "status=it's done",
            "--set",
            "n=2",
        ]);
        assert!(is_write(&i));
        assert_eq!(
            summary(&i)["sql"],
            "UPDATE \"items\" SET \"status\" = 'it''s done', \"n\" = 2 WHERE \"id\" = 4"
        );
        let i = line(&["edit", "/x.db", "items", "--insert", "--set", "name=a"]);
        assert_eq!(
            summary(&i)["sql"],
            "INSERT INTO \"items\" (\"name\") VALUES ('a')"
        );
        let i = line(&["edit", "/x.db", "items", "--delete", "--key", "id=1"]);
        assert_eq!(summary(&i)["sql"], "DELETE FROM \"items\" WHERE \"id\" = 1");
        assert!(changes(&line(&["edit", "/x.db", "items", "--key", "id=1"])).is_err());
        assert!(!is_write(&line(&["query", "/x.db", "SELECT 1"])));
        assert!(is_write(&line(&[
            "query",
            "/x.db",
            "DELETE FROM t",
            "--write"
        ])));
    }
}
