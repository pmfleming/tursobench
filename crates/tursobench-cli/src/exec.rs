//! Runs one parsed command against a [`Target`] and reports the result. The
//! same code answers the CLI's own sessions and the app's attached calls.
use crate::{
    args::{Invocation, Usage},
    cells,
    report::{Exit, Grid, Report},
    target::Target,
};
use serde_json::{Value as Json, json};
use tursobench_core::{
    Bindings, Budget, Column, Completion, Delivery, ErrorKind, EventKind, Failure, Value,
};
use tursobench_db::{Diagnostic, Operation, sql};

/// What a command knows besides its arguments.
#[derive(Clone, Debug)]
pub struct Context {
    /// The database's canonical path.
    pub database: String,
    pub sensitive: bool,
}

/// Runs `invocation`; the report says how it went.
pub fn run(invocation: &Invocation, target: &dyn Target, context: &Context) -> Report {
    let report = Report::new(invocation.command.name, Some(&context.database));
    // Writes run only through an approval; see `approve` and `control`.
    if crate::writes::is_write(invocation) {
        return report.refused("A write needs a person's approval first");
    }
    let result = match invocation.command.name {
        "info" => info(invocation, target, context, report),
        "tables" => tables(invocation, target, report),
        "describe" => describe(invocation, target, report),
        "query" => query(invocation, target, report),
        "doctor" => crate::schema::doctor(target, report),
        "ddl" => crate::schema::ddl(invocation, target, report),
        "relationships" => crate::schema::relationships(target, report),
        "schema diff" => crate::schema::diff(invocation, target, report),
        "rows" => crate::rows::rows(invocation, target, report),
        "row" => crate::rows::row(invocation, target, report),
        "refs" => crate::rows::refs(invocation, target, report),
        "count" => crate::rows::count(invocation, target, report),
        "profile" => crate::rows::profile(invocation, target, report),
        "explain" => crate::sqltools::explain(invocation, target, report),
        "script" => crate::sqltools::script(invocation, target, report),
        "value" => crate::values::value(invocation, target, report),
        "export" => crate::transfer::export(invocation, target, report),
        "import preview" => crate::transfer::import_preview(invocation, target, report),
        other => Err(Step::Failed(Failure::input(format!(
            "`{other}` does not run against a database session"
        )))),
    };
    match result {
        Ok(report) => report,
        Err(step) => step.into_report(Report::new(
            invocation.command.name,
            Some(&context.database),
        )),
    }
}

/// Why a command stopped early.
pub enum Step {
    Usage(Usage),
    Failed(Failure),
}
impl Step {
    pub fn into_report(self, report: Report) -> Report {
        match self {
            Step::Usage(usage) => {
                let mut report = report.failed(Failure::input(usage.0));
                report.exit = Exit::Usage;
                report
            }
            Step::Failed(failure) => report.failed(failure),
        }
    }
}
impl From<Usage> for Step {
    fn from(usage: Usage) -> Self {
        Step::Usage(usage)
    }
}
impl From<Failure> for Step {
    fn from(failure: Failure) -> Self {
        Step::Failed(failure)
    }
}
pub(crate) type Outcome = Result<Report, Step>;

/// The rows, columns and completion of a streamed result.
#[derive(Default)]
pub struct Streamed {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Value>>,
    pub completion: Option<Completion>,
    /// Events that are neither rows nor columns, in order.
    pub other: Vec<EventKind>,
}
/// Collects a call's events; a `Failed` event becomes the error.
pub fn streamed(events: Vec<EventKind>) -> Result<Streamed, Failure> {
    let mut out = Streamed::default();
    for event in events {
        match event {
            EventKind::Columns(c) => out.columns = c,
            EventKind::Rows(r) => out.rows.extend(r),
            EventKind::Finished(c) => out.completion = Some(c),
            EventKind::Failed(f) => return Err(f),
            other => out.other.push(other),
        }
    }
    Ok(out)
}
/// A streamed result whose statement must also have succeeded.
pub fn succeeded(events: Vec<EventKind>) -> Result<Streamed, Failure> {
    let out = streamed(events)?;
    if let Some(error) = out.completion.as_ref().and_then(|c| c.error.clone()) {
        return Err(error);
    }
    Ok(out)
}
pub fn delivery_name(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::Complete => "complete",
        Delivery::Limited => "limited",
        Delivery::Discarded => "discarded",
    }
}
pub fn columns_json(columns: &[Column]) -> Json {
    json!(
        columns
            .iter()
            .map(|c| json!({"name": c.name, "type": c.declared_type}))
            .collect::<Vec<_>>()
    )
}
fn text_cell(value: &Value) -> Option<String> {
    match value {
        Value::Text(s) => Some(s.clone()),
        _ => None,
    }
}

/// A row result as a report: its rows, how much was kept and why it was cut.
pub fn result_report(
    mut report: Report,
    streamed: Streamed,
    scope: &str,
    table: Option<&str>,
) -> Report {
    let completion = streamed.completion.clone();
    let limited = completion
        .as_ref()
        .is_some_and(|c| c.delivery == Delivery::Limited);
    let more = completion
        .as_ref()
        .and_then(|c| c.page_has_more)
        .unwrap_or(false);
    report.data = json!({
        "columns": columns_json(&streamed.columns),
        "rows": streamed.rows.iter().map(|r| r.iter().map(cells::natural).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "row_count": streamed.rows.len(),
        "rows_seen": completion.as_ref().map(|c| c.rows_seen),
        "delivery": completion.as_ref().map(|c| delivery_name(c.delivery)),
        "changed": completion.as_ref().map(|c| c.changed),
        "elapsed_ms": completion.as_ref().map(|c| c.elapsed_ms),
    });
    if limited {
        report.notes.push(format!(
            "Only the first {} rows were kept; raise --rows or --bytes, add LIMIT or select fewer columns",
            streamed.rows.len()
        ));
    }
    if more {
        report.notes.push("More rows follow".into());
    }
    if streamed
        .rows
        .iter()
        .flatten()
        .any(|v| matches!(v, Value::Deferred(_)))
    {
        report
            .notes
            .push("Some values were too long to keep; read them whole with `value`".into());
    }
    if let Some(c) = &completion {
        report.outcome.rows = Some(streamed.rows.len() as u64);
        report.outcome.changed = Some(c.changed);
        report.outcome.delivery = Some(delivery_name(c.delivery).into());
        report.outcome.elapsed_ms = Some(c.elapsed_ms);
    }
    report.grid = Some(Grid {
        columns: streamed.columns,
        rows: streamed.rows,
        table: table.map(str::to_owned),
        scope: if limited {
            format!("limited-{scope}")
        } else {
            scope.to_owned()
        },
    });
    match completion.and_then(|c| c.error) {
        Some(error) => report.failed(error),
        None => report,
    }
}

/// The parameter values `--params` or `--param` give.
pub fn bindings(invocation: &Invocation) -> Result<Bindings, Usage> {
    if let Some(json) = invocation.get("params") {
        return Bindings::parse_json(json).map_err(|e| Usage(format!("--params: {}", e.message)));
    }
    invocation
        .all("param")
        .iter()
        .map(|text| match serde_json::from_str::<Json>(text) {
            Ok(
                json @ (Json::Null
                | Json::Bool(_)
                | Json::Number(_)
                | Json::String(_)
                | Json::Object(_)),
            ) => {
                Value::from_input(json).map_err(|e| Usage(format!("--param {text}: {}", e.message)))
            }
            _ => Ok(Value::Text(text.clone())),
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Bindings::Positional)
}
pub fn budget(invocation: &Invocation) -> Result<Budget, Usage> {
    Ok(Budget {
        rows: invocation.size("rows", 1..=10_000)?,
        bytes: invocation.size("bytes", 1..=8 * 1024 * 1024)?,
        cell_bytes: invocation.size("cell-bytes", 64..=1024 * 1024)?,
        page: false,
    })
}

fn query(invocation: &Invocation, target: &dyn Target, report: Report) -> Outcome {
    let sql = invocation.get("sql").unwrap_or_default().to_owned();
    let parameters = bindings(invocation)?;
    let budget = budget(invocation)?;
    if let Err(failure) = sql::validate_read(&sql) {
        return Ok(if failure.kind == ErrorKind::ReadOnly {
            report.refused(format!("{}. `query` only reads.", failure.message))
        } else {
            report.failed(failure)
        });
    }
    sql::validate_bindings(&sql, &parameters)?;
    let events = target.call(Operation::Read {
        sql,
        parameters,
        budget,
    })?;
    Ok(result_report(
        report,
        streamed(events)?,
        "query-result",
        None,
    ))
}

/// The first value of a one-row read on the read lane.
pub(crate) fn single(target: &dyn Target, operation: Operation) -> Result<Option<Value>, Failure> {
    let out = succeeded(target.call(operation)?)?;
    Ok(out
        .rows
        .into_iter()
        .next()
        .and_then(|r| r.into_iter().next()))
}
fn catalog(target: &dyn Target) -> Result<Vec<[Option<String>; 4]>, Failure> {
    let out = succeeded(target.call(Operation::Schema)?)?;
    Ok(out
        .rows
        .iter()
        .map(|r| [0, 1, 2, 3].map(|i| r.get(i).and_then(text_cell)))
        .collect())
}

fn info(
    invocation: &Invocation,
    target: &dyn Target,
    context: &Context,
    mut report: Report,
) -> Outcome {
    let _ = invocation;
    let path = std::path::Path::new(&context.database);
    let size = |suffix: &str| {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        std::fs::metadata(p).map(|m| m.len()).ok()
    };
    let number = |v: Option<Value>| match v {
        Some(Value::Integer(n)) => json!(n),
        Some(Value::Text(s)) => json!(s),
        _ => Json::Null,
    };
    let diagnostic = |d| single(target, Operation::Diagnostic(d));
    let read = |sql: &str| {
        single(
            target,
            Operation::Read {
                sql: sql.into(),
                parameters: Bindings::Positional(vec![]),
                budget: Budget::default(),
            },
        )
    };
    let objects = catalog(target)?;
    let count = |kind: &str| {
        objects
            .iter()
            .filter(|o| o[0].as_deref() == Some(kind))
            .count()
    };
    let usage = tursobench_db::access::processes_using(path);
    report.data = json!({
        "path": context.database,
        "bytes": size(""),
        "wal_bytes": size("-wal"),
        "journal_mode": number(diagnostic(Diagnostic::JournalMode)?),
        "page_size": number(read("PRAGMA page_size")?),
        "pages": number(diagnostic(Diagnostic::PageCount)?),
        "free_pages": number(diagnostic(Diagnostic::FreelistCount)?),
        "tables": count("table"),
        "views": count("view"),
        "indexes": count("index"),
        "triggers": count("trigger"),
        "access": match target.access() { tursobench_core::Access::ReadOnly => "read-only", _ => "read-write" },
        "sharing": target.coordination().map(|c| c.label()),
        "attached_to_app": target.attached(),
        "sensitive": context.sensitive,
        "also_open_in": usage.applications,
    });
    Ok(report)
}

fn tables(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let kind = invocation.get("kind").unwrap_or("all");
    let objects: Vec<_> = catalog(target)?
        .into_iter()
        .filter(|o| kind == "all" || o[0].as_deref() == Some(kind))
        .collect();
    report.data = json!({
        "objects": objects.iter().map(|[t, n, tbl, ddl]| json!({"type": t, "name": n, "table": tbl, "ddl": ddl})).collect::<Vec<_>>(),
        "count": objects.len(),
    });
    let text = |s: &Option<String>| s.clone().map_or(Value::Null, Value::Text);
    report.grid = Some(Grid {
        columns: ["type", "name", "table", "ddl"]
            .map(|n| Column {
                name: n.into(),
                declared_type: None,
            })
            .to_vec(),
        rows: objects
            .iter()
            .map(|o| o.iter().map(text).collect())
            .collect(),
        table: None,
        scope: "schema-objects".into(),
    });
    report.outcome.rows = Some(objects.len() as u64);
    Ok(report)
}

fn describe(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let name = invocation.get("name").unwrap_or_default().to_owned();
    let events = target.call(Operation::Inspect(name.clone()))?;
    let inspection = match events.into_iter().last() {
        Some(EventKind::Inspection(i)) => i,
        Some(EventKind::Failed(f)) => return Err(f.into()),
        other => return Err(Failure::input(format!("Unexpected answer {other:?}")).into()),
    };
    let ddl = single(target, Operation::Definition(name))?.and_then(|v| text_cell(&v));
    let table = &inspection.table;
    report.data = json!({
        "name": table.name,
        "kind": if table.is_table { "table" } else { "view" },
        "has_rowid": table.has_rowid,
        "editable": table.editable(),
        "columns": table.columns.iter().map(|c| json!({
            "name": c.name,
            "type": c.declared_type,
            "not_null": c.not_null,
            "primary_key_position": c.primary_key,
            "default": c.default_sql,
            "hidden": c.hidden != 0,
            "generated": c.generated(),
        })).collect::<Vec<_>>(),
        "indexes": inspection.indexes.iter().map(|i| json!({
            "name": i.name, "unique": i.unique, "partial": i.partial, "columns": i.columns,
        })).collect::<Vec<_>>(),
        "foreign_keys": inspection.foreign_keys.iter().map(|k| json!({
            "references": k.target,
            "columns": k.columns.iter().map(|(from, to)| json!({"from": from, "to": to})).collect::<Vec<_>>(),
            "on_update": k.on_update,
            "on_delete": k.on_delete,
        })).collect::<Vec<_>>(),
        "ddl": ddl,
    });
    report.grid = Some(Grid {
        columns: [
            "column",
            "type",
            "not_null",
            "primary_key",
            "default",
            "hidden",
        ]
        .map(|n| Column {
            name: n.into(),
            declared_type: None,
        })
        .to_vec(),
        rows: table
            .columns
            .iter()
            .map(|c| {
                vec![
                    Value::Text(c.name.clone()),
                    Value::Text(c.declared_type.clone()),
                    Value::Integer(i64::from(c.not_null)),
                    Value::Integer(c.primary_key),
                    c.default_sql.clone().map_or(Value::Null, Value::Text),
                    Value::Integer(i64::from(c.hidden != 0)),
                ]
            })
            .collect(),
        table: None,
        scope: "table-columns".into(),
    });
    Ok(report)
}
