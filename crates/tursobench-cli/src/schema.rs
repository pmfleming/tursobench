//! Schema commands beyond `tables` and `describe`: whole DDL, the foreign-key
//! map, a comparison with another database, and health checks.
use crate::{
    args::Invocation,
    exec::{Outcome, single, succeeded},
    report::{Grid, Report},
    target::{Standalone, Target},
};
use serde_json::json;
use std::{path::Path, time::Duration};
use tursobench_core::{Access, Column, EventKind, Failure, SchemaSnapshot, Value};
use tursobench_db::{Diagnostic, Operation, schema_compare};

fn columns(names: &[&str]) -> Vec<Column> {
    names
        .iter()
        .map(|n| Column {
            name: (*n).into(),
            declared_type: None,
        })
        .collect()
}

pub(crate) fn ddl(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let name = invocation.get("name").unwrap_or_default().to_owned();
    let Some(Value::Text(ddl)) = single(target, Operation::Definition(name.clone()))? else {
        return Err(Failure::input(format!(
            "No table, view, index or trigger named {name} has a stored definition"
        ))
        .into());
    };
    report.data = json!({"name": name, "ddl": ddl});
    Ok(report)
}

pub(crate) fn relationships(target: &dyn Target, mut report: Report) -> Outcome {
    let diagram = match target.call(Operation::Diagram)?.into_iter().last() {
        Some(EventKind::Diagram(d)) => d,
        Some(EventKind::Failed(f)) => return Err(f.into()),
        other => return Err(Failure::input(format!("Unexpected answer {other:?}")).into()),
    };
    let mut rows = vec![];
    let tables: Vec<_> = diagram
        .tables
        .iter()
        .map(|t| match &t.inspection {
            Some(i) => {
                let mut key: Vec<_> = i.table.columns.iter().filter(|c| c.primary_key > 0).collect();
                key.sort_by_key(|c| c.primary_key);
                for k in &i.foreign_keys {
                    rows.push(vec![
                        Value::Text(t.name.clone()),
                        Value::Text(k.columns.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(", ")),
                        Value::Text(k.target.clone()),
                        Value::Text(k.columns.iter().map(|(_, to)| to.as_deref().unwrap_or("(primary key)")).collect::<Vec<_>>().join(", ")),
                        Value::Text(k.on_delete.clone()),
                    ]);
                }
                json!({
                    "name": t.name,
                    "kind": if i.table.is_table { "table" } else { "view" },
                    "primary_key": key.iter().map(|c| &c.name).collect::<Vec<_>>(),
                    "foreign_keys": i.foreign_keys.iter().map(|k| json!({
                        "columns": k.columns.iter().map(|(from, to)| json!({"from": from, "to": to})).collect::<Vec<_>>(),
                        "references": k.target,
                        "on_update": k.on_update,
                        "on_delete": k.on_delete,
                    })).collect::<Vec<_>>(),
                })
            }
            None => json!({"name": t.name, "error": t.error}),
        })
        .collect();
    if diagram.limited {
        report
            .notes
            .push("Only part of the schema fits one read; the list is not complete".into());
    }
    report.data = json!({"tables": tables, "complete": !diagram.limited});
    report.outcome.rows = Some(rows.len() as u64);
    report.grid = Some(Grid {
        columns: columns(&[
            "table",
            "columns",
            "references",
            "referenced_columns",
            "on_delete",
        ]),
        rows,
        table: None,
        scope: "foreign-keys".into(),
    });
    Ok(report)
}

fn snapshot(target: &dyn Target) -> Result<SchemaSnapshot, Failure> {
    match target.call(Operation::CaptureSchema)?.into_iter().last() {
        Some(EventKind::SchemaSnapshot(s)) => Ok(s),
        Some(EventKind::Failed(f)) => Err(f),
        other => Err(Failure::input(format!("Unexpected answer {other:?}"))),
    }
}

pub(crate) fn diff(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let current = snapshot(target)?;
    let other_path = invocation.get("other").unwrap_or_default();
    let other = Standalone::open(
        Path::new(other_path),
        Access::ReadOnly,
        Default::default(),
        Duration::from_secs(60),
    )
    .map_err(|mut f| {
        f.message = format!("{other_path}: {}", f.message);
        f
    })?;
    let desired = snapshot(&other);
    let _ = other.close();
    let differences: Vec<_> = schema_compare::compare(&desired?, &current)
        .into_iter()
        .filter(|d| d.status != schema_compare::Status::Identical)
        .collect();
    let status = |s| match s {
        schema_compare::Status::Added => "added",
        schema_compare::Status::Removed => "removed",
        schema_compare::Status::Modified => "modified",
        schema_compare::Status::Identical => "identical",
    };
    let migration: Vec<_> = differences
        .iter()
        .filter_map(|d| d.migration.clone())
        .collect();
    report.data = json!({
        "other": other_path,
        "identical": differences.is_empty(),
        "differences": differences.iter().map(|d| json!({
            "kind": d.kind, "name": d.name, "status": status(d.status),
            "details": d.details, "migration": d.migration, "guidance": d.guidance,
        })).collect::<Vec<_>>(),
        "migration_draft": (!migration.is_empty()).then(|| migration.join("\n")),
    });
    report.outcome.rows = Some(differences.len() as u64);
    report.grid = Some(Grid {
        columns: columns(&["status", "kind", "name", "details"]),
        rows: differences
            .iter()
            .map(|d| {
                vec![
                    Value::Text(status(d.status).into()),
                    Value::Text(d.kind.clone()),
                    Value::Text(d.name.clone()),
                    Value::Text(d.details.join("; ")),
                ]
            })
            .collect(),
        table: None,
        scope: "schema-differences".into(),
    });
    if !migration.is_empty() {
        report
            .notes
            .push("migration_draft is only a draft; it is not run".into());
    }
    Ok(report)
}

pub(crate) fn doctor(target: &dyn Target, mut report: Report) -> Outcome {
    let rows = |d| succeeded(target.call(Operation::Diagnostic(d))?).map(|s| s.rows);
    let integrity = rows(Diagnostic::Integrity)?;
    let integrity_ok =
        integrity.len() == 1 && integrity[0].first() == Some(&Value::Text("ok".into()));
    let fk = succeeded(target.call(Operation::Diagnostic(Diagnostic::ForeignKeys))?)?;
    // One row per foreign key checked; its `violations` column counts the problems.
    let violations: i64 = fk
        .columns
        .iter()
        .position(|c| c.name == "violations")
        .map(|at| {
            fk.rows
                .iter()
                .map(|r| match r.get(at) {
                    Some(Value::Integer(n)) => *n,
                    _ => 0,
                })
                .sum()
        })
        .unwrap_or(fk.rows.len() as i64);
    let text = |v: Option<Value>| match v {
        Some(Value::Text(s)) => json!(s),
        Some(Value::Integer(n)) => json!(n),
        _ => json!(null),
    };
    report.data = json!({
        "healthy": integrity_ok && violations == 0,
        "foreign_key_problems": violations,
        "integrity": if integrity_ok { json!("ok") } else {
            json!(integrity.iter().map(|r| r.iter().map(crate::cells::natural).collect::<Vec<_>>()).collect::<Vec<_>>())
        },
        "foreign_keys_checked": {
            "columns": crate::exec::columns_json(&fk.columns),
            "rows": fk.rows.iter().map(|r| r.iter().map(crate::cells::natural).collect::<Vec<_>>()).collect::<Vec<_>>(),
        },
        "journal_mode": text(single(target, Operation::Diagnostic(Diagnostic::JournalMode))?),
        "free_pages": text(single(target, Operation::Diagnostic(Diagnostic::FreelistCount))?),
    });
    if !integrity_ok || violations > 0 {
        report
            .notes
            .push("Problems were found; see integrity and foreign_keys_checked".into());
    }
    Ok(report)
}
