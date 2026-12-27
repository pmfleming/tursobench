//! What every command returns, how it prints, and its exit code.
use crate::cells;
use serde_json::{Value as Json, json};
use std::io::Write;
use tursobench_core::{Column, ErrorKind, Failure, Value};
use tursobench_db::activity::Outcome;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Ok = 0,
    Failed = 1,
    Usage = 2,
    Busy = 3,
    Refused = 4,
    Rejected = 5,
    Expired = 6,
    Pending = 7,
    Unknown = 8,
}
impl Exit {
    pub fn code(self) -> u8 {
        self as u8
    }
    pub fn name(self) -> &'static str {
        crate::spec::EXITS[self as usize].1
    }
    fn from_code(code: u64) -> Self {
        match code {
            0 => Self::Ok,
            2 => Self::Usage,
            3 => Self::Busy,
            4 => Self::Refused,
            5 => Self::Rejected,
            6 => Self::Expired,
            7 => Self::Pending,
            8 => Self::Unknown,
            _ => Self::Failed,
        }
    }
    /// The exit a failure of this kind leads to.
    pub fn of(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::Busy => Self::Busy,
            ErrorKind::ReadOnly => Self::Refused,
            ErrorKind::Unknown => Self::Unknown,
            _ => Self::Failed,
        }
    }
}

pub fn kind_name(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Input => "input",
        ErrorKind::Io => "io",
        ErrorKind::Busy => "busy",
        ErrorKind::ReadOnly => "read_only",
        ErrorKind::Constraint => "constraint",
        ErrorKind::Conflict => "conflict",
        ErrorKind::Engine => "engine",
        ErrorKind::Unknown => "unknown",
        ErrorKind::Interrupted => "interrupted",
    }
}
fn kind_from(name: &str) -> ErrorKind {
    match name {
        "input" => ErrorKind::Input,
        "io" => ErrorKind::Io,
        "busy" => ErrorKind::Busy,
        "read_only" => ErrorKind::ReadOnly,
        "constraint" => ErrorKind::Constraint,
        "conflict" => ErrorKind::Conflict,
        "unknown" => ErrorKind::Unknown,
        "interrupted" => ErrorKind::Interrupted,
        _ => ErrorKind::Engine,
    }
}

/// Rows to print as a table, CSV, TSV, typed JSONL or INSERTs.
#[derive(Clone, Debug, Default)]
pub struct Grid {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Value>>,
    /// The source table, used as the INSERT target.
    pub table: Option<String>,
    /// What the rows are, as the typed formats label it.
    pub scope: String,
}
impl Grid {
    /// Rows of the command's own making, under the columns `names`.
    pub(crate) fn of(names: &[&str], rows: Vec<Vec<Value>>, scope: &str) -> Self {
        Self {
            columns: names
                .iter()
                .map(|&name| Column {
                    name: name.into(),
                    declared_type: None,
                })
                .collect(),
            rows,
            table: None,
            scope: scope.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Report {
    pub command: String,
    pub database: Option<String>,
    pub exit: Exit,
    pub error: Option<Failure>,
    /// The command's own result, in natural JSON.
    pub data: Json,
    pub grid: Option<Grid>,
    /// Hints for a person: why a result was cut, how to continue.
    pub notes: Vec<String>,
    pub outcome: Outcome,
}
impl Report {
    pub fn new(command: &str, database: Option<&str>) -> Self {
        Self {
            command: command.into(),
            database: database.map(str::to_owned),
            exit: Exit::Ok,
            error: None,
            data: Json::Null,
            grid: None,
            notes: vec![],
            outcome: Outcome::default(),
        }
    }
    pub fn failed(mut self, failure: Failure) -> Self {
        self.exit = Exit::of(failure.kind);
        self.outcome.error_kind = Some(kind_name(failure.kind).into());
        self.outcome.error = Some(failure.message.clone());
        self.error = Some(failure);
        self
    }
    pub fn refused(self, message: impl Into<String>) -> Self {
        self.failed(Failure {
            kind: ErrorKind::ReadOnly,
            message: message.into(),
        })
    }
    pub fn ok(&self) -> bool {
        self.exit == Exit::Ok
    }

    /// The JSON every format but the row formats prints.
    pub fn envelope(&self) -> Json {
        json!({
            "command": self.command,
            "database": self.database,
            "ok": self.ok(),
            "exit": self.exit.code(),
            "status": self.exit.name(),
            "error": self.error.as_ref().map(|e| json!({"kind": kind_name(e.kind), "message": e.message})),
            "result": self.data,
            "notes": self.notes,
        })
    }

    /// The lossless form a report travels in from the app to the CLI.
    pub fn to_wire(&self) -> Json {
        let mut wire = self.envelope();
        wire["outcome"] = json!({
            "rows": self.outcome.rows,
            "changed": self.outcome.changed,
            "delivery": self.outcome.delivery,
            "elapsed_ms": self.outcome.elapsed_ms,
            "error_kind": self.outcome.error_kind,
            "error": self.outcome.error,
        });
        if let Some(grid) = &self.grid {
            wire["grid"] = json!({
                "columns": grid.columns.iter().map(|c| json!({"name": c.name, "type": c.declared_type})).collect::<Vec<_>>(),
                "rows": grid.rows.iter().map(|r| r.iter().map(cells::typed).collect::<Vec<_>>()).collect::<Vec<_>>(),
                "table": grid.table,
                "scope": grid.scope,
            });
        }
        wire
    }
    pub fn from_wire(wire: &Json) -> Result<Self, String> {
        let text = |v: &Json| v.as_str().map(str::to_owned);
        let outcome = &wire["outcome"];
        let grid = match wire.get("grid") {
            None | Some(Json::Null) => None,
            Some(grid) => Some(Grid {
                columns: grid["columns"]
                    .as_array()
                    .ok_or("Bad grid")?
                    .iter()
                    .map(|c| Column {
                        name: text(&c["name"]).unwrap_or_default(),
                        declared_type: text(&c["type"]),
                    })
                    .collect(),
                rows: grid["rows"]
                    .as_array()
                    .ok_or("Bad grid")?
                    .iter()
                    .map(|row| {
                        row.as_array()
                            .ok_or_else(|| "Bad grid row".to_owned())?
                            .iter()
                            .map(cells::from_typed)
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .collect::<Result<_, _>>()?,
                table: text(&grid["table"]),
                scope: text(&grid["scope"]).unwrap_or_default(),
            }),
        };
        Ok(Self {
            command: text(&wire["command"]).unwrap_or_default(),
            database: text(&wire["database"]),
            exit: Exit::from_code(wire["exit"].as_u64().unwrap_or(1)),
            error: wire["error"].as_object().map(|e| Failure {
                kind: kind_from(e.get("kind").and_then(Json::as_str).unwrap_or("")),
                message: e.get("message").and_then(Json::as_str).unwrap_or("").into(),
            }),
            data: wire["result"].clone(),
            grid,
            notes: wire["notes"]
                .as_array()
                .map(|n| n.iter().filter_map(text).collect())
                .unwrap_or_default(),
            outcome: Outcome {
                rows: outcome["rows"].as_u64(),
                changed: outcome["changed"].as_u64(),
                delivery: text(&outcome["delivery"]),
                elapsed_ms: outcome["elapsed_ms"].as_u64(),
                error_kind: text(&outcome["error_kind"]),
                error: text(&outcome["error"]),
            },
        })
    }

    /// Prints the result to `out` and notes and errors to `err`.
    pub fn render(&self, format: &str, out: &mut dyn Write, err: &mut dyn Write) -> Exit {
        let printed = match (format, &self.grid) {
            ("json", _) => writeln!(out, "{}", pretty(&self.envelope())).map_err(|e| e.to_string()),
            ("jsonl", Some(grid)) => jsonl(grid, out),
            ("jsonl", None) => writeln!(out, "{}", self.envelope()).map_err(|e| e.to_string()),
            ("table", Some(grid)) => table(grid, out),
            ("table", None) => human(&self.data, out),
            (row_format, Some(grid)) => rows(row_format, grid, out),
            (row_format, None) if self.ok() => Err(format!(
                "`{}` has no rows to print as {row_format}; use json",
                self.command
            )),
            _ => Ok(()),
        };
        // The JSON envelope carries notes and errors itself; rows printed as
        // JSON lines do not, so their error goes to standard error.
        let enveloped = format == "json" || (format == "jsonl" && self.grid.is_none());
        if format != "json" && format != "jsonl" {
            for note in &self.notes {
                let _ = writeln!(err, "note: {note}");
            }
        }
        if let (false, Some(error)) = (enveloped, &self.error) {
            let _ = writeln!(err, "error ({}): {}", kind_name(error.kind), error.message);
        }
        match printed {
            Ok(()) => self.exit,
            // A reader that stopped early (`| head`) is not an error.
            Err(e) if e.contains("os error 32") => self.exit,
            Err(e) => {
                let _ = writeln!(err, "error: {e}");
                if self.ok() { Exit::Usage } else { self.exit }
            }
        }
    }
}

fn pretty(value: &Json) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

fn jsonl(grid: &Grid, out: &mut dyn Write) -> Result<(), String> {
    for row in &grid.rows {
        let object: serde_json::Map<String, Json> = grid
            .columns
            .iter()
            .zip(row)
            .map(|(c, v)| (c.name.clone(), cells::natural(v)))
            .collect();
        writeln!(out, "{}", Json::Object(object)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

const CELL_WIDTH: usize = 48;
fn table(grid: &Grid, out: &mut dyn Write) -> Result<(), String> {
    let header: Vec<String> = grid.columns.iter().map(|c| c.name.clone()).collect();
    let body: Vec<Vec<String>> = grid
        .rows
        .iter()
        .map(|r| r.iter().map(|v| cells::display(v, CELL_WIDTH)).collect())
        .collect();
    let mut widths: Vec<usize> = header
        .iter()
        .map(|h| h.chars().count().min(CELL_WIDTH))
        .collect();
    for row in &body {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: &[String]| {
        cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c:<w$}"))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_owned()
    };
    let rule: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
    let write =
        |out: &mut dyn Write, text: String| writeln!(out, "{text}").map_err(|e| e.to_string());
    write(out, line(&header))?;
    write(out, line(&rule))?;
    for row in &body {
        write(out, line(row))?;
    }
    Ok(())
}

/// Key: value lines for a result that is not rows.
fn human(data: &Json, out: &mut dyn Write) -> Result<(), String> {
    let write =
        |out: &mut dyn Write, text: String| writeln!(out, "{text}").map_err(|e| e.to_string());
    match data {
        Json::Null => Ok(()),
        Json::Object(map) => {
            let width = map.keys().map(|k| k.len()).max().unwrap_or(0);
            for (key, value) in map {
                let shown = match value {
                    Json::String(s) => s.clone(),
                    Json::Null => "—".into(),
                    other => other.to_string(),
                };
                write(out, format!("{key:<width$}  {shown}"))?;
            }
            Ok(())
        }
        Json::String(s) => write(out, s.clone()),
        other => write(out, pretty(other)),
    }
}

fn rows(format: &str, grid: &Grid, out: &mut dyn Write) -> Result<(), String> {
    use tursobench_db::export::{Format, render};
    let format = match format {
        "csv" => Format::Csv,
        "tsv" => Format::Tsv,
        "typed" => Format::JsonLines,
        "sql" => Format::Sql,
        other => return Err(format!("Unknown format {other}")),
    };
    let table = grid.table.as_deref().unwrap_or("result");
    let mut buffer = Vec::new();
    render(
        &mut buffer,
        format,
        &grid.scope,
        &grid.columns,
        &grid.rows,
        table,
    )?;
    out.write_all(&buffer).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::{Column, Exit, Failure, Grid, Report, Value, human, json};
    fn grid() -> Grid {
        Grid {
            columns: vec![
                Column {
                    name: "id".into(),
                    declared_type: Some("INTEGER".into()),
                },
                Column {
                    name: "body".into(),
                    declared_type: None,
                },
            ],
            rows: vec![
                vec![Value::Integer(1), Value::Text("a,b".into())],
                vec![Value::Integer(2), Value::Null],
            ],
            table: Some("notes".into()),
            scope: "limited-query-result".into(),
        }
    }
    fn printed(report: &Report, format: &str) -> String {
        let (mut out, mut err) = (vec![], vec![]);
        report.render(format, &mut out, &mut err);
        String::from_utf8(out).unwrap()
    }
    #[test]
    fn every_format_prints_rows() {
        let mut report = Report::new("query", Some("/x.db"));
        report.grid = Some(grid());
        assert!(printed(&report, "table").starts_with("id  body\n"));
        assert_eq!(
            printed(&report, "csv"),
            "\"id\",\"body\"\r\n\"1\",\"a,b\"\r\n\"2\",\\N\r\n"
        );
        assert_eq!(
            printed(&report, "jsonl").lines().next().unwrap(),
            r#"{"body":"a,b","id":1}"#
        );
        assert!(printed(&report, "sql").contains("INSERT INTO \"notes\""));
        assert!(printed(&report, "typed").contains("tursobench-typed-jsonl"));
    }
    #[test]
    fn a_report_survives_the_wire() {
        let mut report = Report::new("query", Some("/x.db")).failed(Failure::input("nope"));
        report.grid = Some(grid());
        report.notes.push("cut".into());
        let back = Report::from_wire(&report.to_wire()).unwrap();
        assert_eq!(back.exit, Exit::Failed);
        assert_eq!(back.error.unwrap().message, "nope");
        assert_eq!(back.grid.unwrap().rows, grid().rows);
        assert_eq!(back.outcome.error.as_deref(), Some("nope"));
        assert_eq!(back.notes, ["cut"]);
    }
    #[test]
    fn results_without_rows_read_as_lines() {
        let read = |data| {
            let mut out = vec![];
            human(&data, &mut out).unwrap();
            String::from_utf8(out).unwrap()
        };
        assert_eq!(read(json!(null)), "");
        assert_eq!(read(json!("plain")), "plain\n");
        assert_eq!(read(json!([1])), "[\n  1\n]\n");
        assert_eq!(
            read(json!({"id": 4, "caller": "agent", "state": null})),
            "caller  agent\nid      4\nstate   —\n"
        );
    }
}
