//! Complete exports to typed JSONL, import previews, and finding database
//! files on disk.
use crate::{
    args::{Invocation, Usage},
    exec::{Outcome, bindings},
    report::{Grid, Report},
    rows::{browse, inspect},
    target::Target,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use tursobench_core::{Column, ErrorKind, EventKind, Failure, ImportFormat, Value};
use tursobench_db::{Operation, sql};

pub(crate) fn export(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let path = PathBuf::from(invocation.get("destination").unwrap_or_default());
    let operation = match (invocation.get("table"), invocation.get("sql")) {
        (Some(name), None) => {
            if invocation.given("params") || invocation.given("param") {
                return Err(Usage("Parameters go with --sql, not --table".into()).into());
            }
            let table = inspect(target, name)?.table;
            Operation::ExportTable {
                path: path.clone(),
                spec: browse(invocation, &table)?,
            }
        }
        (None, Some(text)) => {
            if invocation.given("where") || invocation.given("in") || invocation.given("sort") {
                return Err(Usage(
                    "--where, --in and --sort go with --table; filter in the SQL".into(),
                )
                .into());
            }
            if let Err(failure) = sql::validate_read(text) {
                return Ok(if failure.kind == ErrorKind::ReadOnly {
                    report.refused(format!("{}. `export` only reads.", failure.message))
                } else {
                    report.failed(failure)
                });
            }
            Operation::ExportQuery {
                path: path.clone(),
                sql: text.into(),
                parameters: bindings(invocation)?,
            }
        }
        _ => return Err(Usage("Give one of --table or --sql".into()).into()),
    };
    let outcome = match target.call(operation)?.into_iter().last() {
        Some(EventKind::TransferFinished(o)) => o,
        Some(EventKind::Failed(f)) => return Err(f.into()),
        other => return Err(Failure::input(format!("Unexpected answer {other:?}")).into()),
    };
    report.data = json!({
        "path": path,
        "rows": outcome.rows,
        "published": outcome.error.is_none(),
        "message": outcome.message,
    });
    report.outcome.rows = Some(outcome.rows);
    Ok(match outcome.error {
        Some(error) => report.failed(error),
        None => report,
    })
}

pub(crate) fn import_preview(
    invocation: &Invocation,
    target: &dyn Target,
    mut report: Report,
) -> Outcome {
    let path = PathBuf::from(invocation.get("file").unwrap_or_default());
    let named = invocation.get("format-in").map(str::to_owned).or_else(|| {
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
    });
    let format = match named.as_deref() {
        Some("jsonl" | "ndjson") => ImportFormat::JsonLines,
        Some("json") => ImportFormat::Json,
        Some("csv") => ImportFormat::Csv,
        Some("tsv" | "tab") => ImportFormat::Tsv,
        _ => {
            return Err(
                Usage("Say the file's format with --format-in jsonl|json|csv|tsv".into()).into(),
            );
        }
    };
    let operation = Operation::PreviewImport {
        path: path.clone(),
        format,
        kinds: vec![],
        null_marker: invocation.get("null").unwrap_or("\\N").into(),
    };
    let preview = match target.call(operation)?.into_iter().last() {
        Some(EventKind::ImportPreview(p)) => p,
        Some(EventKind::Failed(f)) => return Err(f.into()),
        other => return Err(Failure::input(format!("Unexpected answer {other:?}")).into()),
    };
    report.data = json!({
        "path": path,
        "columns": preview.columns,
        "rows": preview.rows.iter().map(|r| r.iter().map(crate::cells::natural).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "scope": preview.scope,
    });
    report.grid = Some(Grid {
        columns: preview
            .columns
            .iter()
            .map(|n| Column {
                name: n.clone(),
                declared_type: None,
            })
            .collect(),
        rows: preview.rows,
        table: None,
        scope: "import-preview".into(),
    });
    Ok(report)
}

/// The most files `find` lists.
const MOST_FOUND: usize = 1000;
/// Folders `find` never enters.
const SKIPPED: &[&str] = &["node_modules", "target", ".git", "__pycache__"];

fn has_header(path: &Path) -> bool {
    use std::io::Read;
    let mut header = [0u8; 16];
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() >= 100)
        && std::fs::File::open(path)
            .and_then(|mut f| f.read_exact(&mut header))
            .is_ok()
        && &header == b"SQLite format 3\0"
}
fn walk(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if found.len() >= MOST_FOUND {
            return;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth > 0 && !name.starts_with('.') && !SKIPPED.contains(&name.as_ref()) {
                walk(&entry.path(), depth - 1, found);
            }
        } else if kind.is_file() && has_header(&entry.path()) {
            found.push(entry.path());
        }
    }
}

pub(crate) fn find(invocation: &Invocation) -> Report {
    let mut report = Report::new("find", None);
    let depth = match invocation.size("depth", 0..=12) {
        Ok(d) => d,
        Err(usage) => return crate::exec::Step::Usage(usage).into_report(report),
    };
    let root = match invocation.get("folder") {
        Some(folder) => PathBuf::from(folder),
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    let mut found = vec![];
    walk(&root, depth, &mut found);
    let rows: Vec<Vec<Value>> = found
        .iter()
        .map(|path| {
            let bytes = std::fs::metadata(path).map(|m| m.len() as i64).unwrap_or(0);
            let check = tursobench_db::access::check_access(path);
            vec![
                Value::Text(path.to_string_lossy().into_owned()),
                Value::Integer(bytes),
                Value::Integer(i64::from(check.is_ok())),
                check.err().map_or(Value::Null, |f| Value::Text(f.message)),
            ]
        })
        .collect();
    report.data = json!({
        "folder": root,
        "databases": rows.iter().map(|r| json!({
            "path": crate::cells::natural(&r[0]),
            "bytes": crate::cells::natural(&r[1]),
            "openable": r[2] == Value::Integer(1),
            "reason": crate::cells::natural(&r[3]),
        })).collect::<Vec<_>>(),
        "complete": found.len() < MOST_FOUND,
    });
    if found.len() >= MOST_FOUND {
        report.notes.push(format!(
            "Stopped after {MOST_FOUND} files; look in a narrower folder"
        ));
    }
    report.outcome.rows = Some(rows.len() as u64);
    report.grid = Some(Grid {
        columns: ["path", "bytes", "openable", "reason"]
            .map(|n| Column {
                name: n.into(),
                declared_type: None,
            })
            .to_vec(),
        rows,
        table: None,
        scope: "database-files".into(),
    });
    report
}
