use serde_json::{Value as Json, json};
use std::{
    borrow::Cow,
    io::{BufWriter, Write},
    path::Path,
};
use tursobench_core::{Column, Table, TableColumn, Value, quote_identifier};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    JsonLines,
    Json,
    Csv,
    Tsv,
    Sql,
    CsvSafe,
    TsvSafe,
    CsvAnnotated,
    TsvAnnotated,
}
impl Format {
    pub const ALL: [Self; 9] = [
        Self::JsonLines,
        Self::Json,
        Self::Csv,
        Self::Tsv,
        Self::Sql,
        Self::CsvSafe,
        Self::TsvSafe,
        Self::CsvAnnotated,
        Self::TsvAnnotated,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::JsonLines => "Typed JSONL",
            Self::Json => "Typed JSON",
            Self::Csv => "CSV",
            Self::CsvSafe => "CSV · spreadsheet protection",
            Self::CsvAnnotated => "Annotated CSV",
            Self::Tsv => "TSV",
            Self::TsvSafe => "TSV · spreadsheet protection",
            Self::TsvAnnotated => "Annotated TSV",
            Self::Sql => "SQL INSERTs",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Self::JsonLines => "jsonl",
            Self::Json => "json",
            Self::Csv | Self::CsvSafe | Self::CsvAnnotated => "csv",
            Self::Tsv | Self::TsvSafe | Self::TsvAnnotated => "tsv",
            Self::Sql => "sql",
        }
    }
}
/// Atomic, new-file-only export. Never reruns SQL or writes the inspected database.
pub fn write_result_as(
    path: &Path,
    format: Format,
    scope: &str,
    columns: &[Column],
    rows: &[Vec<Value>],
    table: &str,
) -> Result<(), String> {
    if path.extension().is_none_or(|e| e != format.extension()) {
        return Err(format!("Choose a NEW .{} file", format.extension()));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(io)?;
    {
        let mut writer = BufWriter::new(&mut temp);
        render(&mut writer, format, scope, columns, rows, table)?;
        writer.flush().map_err(io)?;
    }
    temp.as_file().sync_all().map_err(io)?;
    temp.persist_noclobber(path).map_err(|e| e.to_string())?;
    Ok(())
}
pub fn clipboard(
    format: Format,
    scope: &str,
    columns: &[Column],
    rows: &[Vec<Value>],
    table: &str,
) -> Result<String, String> {
    struct Limited(Vec<u8>);
    impl Write for Limited {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.0.len().saturating_add(bytes.len()) > 2 * 1024 * 1024 {
                return Err(std::io::Error::other(
                    "Clipboard exceeds 2 MiB; export to a file instead",
                ));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Limited(Vec::new());
    render(&mut writer, format, scope, columns, rows, table)?;
    String::from_utf8(writer.0).map_err(|e| e.to_string())
}
fn header(scope: &str, columns: &[Column], count: usize) -> Json {
    json!({"record":"header", "format":"tursobench-typed-jsonl", "version":1, "engine":"turso-0.8.4", "scope":scope, "rows_expected":count, "columns":columns.iter().map(|c| json!({"name":c.name,"declared_type":c.declared_type})).collect::<Vec<_>>()})
}
pub fn render(
    w: &mut impl Write,
    format: Format,
    scope: &str,
    columns: &[Column],
    rows: &[Vec<Value>],
    table: &str,
) -> Result<(), String> {
    if rows
        .iter()
        .flatten()
        .any(|v| matches!(v, Value::Deferred(_)))
    {
        return Err(
            "Result contains deferred cells; save full values or use a complete source export"
                .into(),
        );
    }
    if rows.iter().any(|r| r.len() != columns.len()) {
        return Err("Result column/row widths do not match".into());
    }
    match format {
        Format::JsonLines => {
            line(w, &header(scope, columns, rows.len()))?;
            for row in rows {
                line(
                    w,
                    &json!({"record":"row", "values":row.iter().map(encode).collect::<Vec<_>>()}),
                )?;
            }
            line(w, &json!({"record":"end", "rows":rows.len()}))?;
        }
        Format::Json => {
            w.write_all(b"{\"header\":").map_err(io)?;
            let mut h = header(scope, columns, rows.len());
            h["format"] = json!("tursobench-typed-json");
            serde_json::to_writer(&mut *w, &h).map_err(|e| e.to_string())?;
            w.write_all(b",\"rows\":[").map_err(io)?;
            for (i, row) in rows.iter().enumerate() {
                if i > 0 {
                    w.write_all(b",").map_err(io)?;
                }
                serde_json::to_writer(&mut *w, &row.iter().map(encode).collect::<Vec<_>>())
                    .map_err(|e| e.to_string())?;
            }
            writeln!(w, "],\"end\":{{\"rows\":{}}}}}", rows.len()).map_err(io)?;
        }
        Format::Csv
        | Format::Tsv
        | Format::CsvSafe
        | Format::TsvSafe
        | Format::CsvAnnotated
        | Format::TsvAnnotated => render_delimited(w, format, scope, columns, rows)?,
        Format::Sql => render_sql(w, scope, columns, rows, table)?,
    }
    Ok(())
}
fn render_delimited(
    w: &mut impl Write,
    format: Format,
    scope: &str,
    columns: &[Column],
    rows: &[Vec<Value>],
) -> Result<(), String> {
    let csv = matches!(format, Format::Csv | Format::CsvSafe | Format::CsvAnnotated);
    let delimiter = if csv { "," } else { "\t" };
    let annotated = matches!(format, Format::CsvAnnotated | Format::TsvAnnotated);
    let protect = annotated || matches!(format, Format::CsvSafe | Format::TsvSafe);
    let text = |text: &str| {
        let text = if protect {
            spreadsheet_text(text)
        } else {
            text.into()
        };
        Ok(csv_field(&text))
    };
    if annotated {
        writeln!(w, "# TursoBench scope={} rows={}; NULL=\\N, blobs=X'hex', text formula-safe; skip this metadata line", scope.replace(['\r','\n'], " "), rows.len()).map_err(io)?;
    }
    separated(w, columns.iter().map(|c| text(&c.name)), delimiter)?;
    w.write_all(b"\r\n").map_err(io)?;
    for row in rows {
        let fields = row.iter().map(|value| match value {
            Value::Null => Ok("\\N".into()),
            Value::Text(t) => text(t),
            _ => Ok(csv_field(&cell_text(value))),
        });
        separated(w, fields, delimiter)?;
        w.write_all(b"\r\n").map_err(io)?;
    }
    Ok(())
}
/// A table's rows without its generated columns, which INSERT cannot name.
/// Columns the table does not have are kept.
pub fn insertable(
    table: &Table,
    columns: &[Column],
    rows: &[Vec<Value>],
) -> (Vec<Column>, Vec<Vec<Value>>) {
    let generated = |c: &Column| {
        let found = table.columns.iter().find(|t| t.name == c.name);
        found.is_some_and(TableColumn::generated)
    };
    let kept: Vec<_> = (0..columns.len())
        .filter(|&i| !generated(&columns[i]))
        .collect();
    (
        kept.iter().map(|&i| columns[i].clone()).collect(),
        rows.iter()
            .map(|row| kept.iter().map(|&i| row[i].clone()).collect())
            .collect(),
    )
}
fn render_sql(
    w: &mut impl Write,
    scope: &str,
    columns: &[Column],
    rows: &[Vec<Value>],
    table: &str,
) -> Result<(), String> {
    if table.is_empty() || table.len() > 1024 || columns.is_empty() {
        return Err("SQL export requires a target table and named columns".into());
    }
    let unique: std::collections::BTreeSet<_> =
        columns.iter().map(|c| c.name.to_lowercase()).collect();
    if unique.len() != columns.len() {
        return Err("Duplicate result column names cannot form an unambiguous INSERT".into());
    }
    writeln!(
        w,
        "-- TursoBench scope={} rows={}; target schema must already exist",
        scope.replace(['\r', '\n'], " "),
        rows.len()
    )
    .map_err(io)?;
    let prefix = format!(
        "INSERT INTO {} ({}) VALUES (",
        quote_identifier(table),
        columns
            .iter()
            .map(|c| quote_identifier(&c.name))
            .collect::<Vec<_>>()
            .join(", ")
    );
    for row in rows {
        w.write_all(prefix.as_bytes()).map_err(io)?;
        separated(w, row.iter().map(sql_literal), ", ")?;
        w.write_all(b");\n").map_err(io)?;
    }
    Ok(())
}
fn separated(
    w: &mut impl Write,
    values: impl IntoIterator<Item = Result<String, String>>,
    separator: &str,
) -> Result<(), String> {
    for (i, value) in values.into_iter().enumerate() {
        if i > 0 {
            w.write_all(separator.as_bytes()).map_err(io)?;
        }
        w.write_all(value?.as_bytes()).map_err(io)?;
    }
    Ok(())
}
fn csv_field(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}
fn spreadsheet_text(value: &str) -> Cow<'_, str> {
    if value.trim_start().starts_with(['=', '+', '-', '@']) {
        format!("'{value}").into()
    } else {
        value.into()
    }
}
/// An I/O error as an export message.
fn io(e: std::io::Error) -> String {
    e.to_string()
}
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub fn cell_text(value: &Value) -> String {
    match value {
        Value::Null => "NULL".into(),
        Value::Integer(n) => n.to_string(),
        Value::Real(n) => format!("{n:?}"),
        Value::Text(s) => s.clone(),
        Value::Blob(b) => format!("X'{}'", hex(b)),
        Value::Deferred(_) => value.preview(),
    }
}
pub(crate) fn sql_literal(value: &Value) -> Result<String, String> {
    Ok(match value {
        Value::Null => "NULL".into(),
        Value::Integer(n) => n.to_string(),
        Value::Real(n) if n.is_finite() => {
            crate::sql::checked_real_literal(*n).map_err(|e| e.to_string())?
        }
        Value::Real(_) => {
            return Err("Non-finite reals require typed JSON/JSONL, not SQL export".into());
        }
        Value::Text(s) if s.contains('\0') => format!("CAST(X'{}' AS TEXT)", hex(s.as_bytes())),
        Value::Text(s) => format!("'{}'", s.replace('\'', "''")),
        Value::Blob(b) => format!("X'{}'", hex(b)),
        Value::Deferred(_) => return Err("Cannot export a deferred value as SQL".into()),
    })
}
fn line(writer: &mut impl Write, value: &Json) -> Result<(), String> {
    serde_json::to_writer(&mut *writer, value).map_err(|e| e.to_string())?;
    writer.write_all(b"\n").map_err(io)
}
pub fn bindings_text(values: &[Value]) -> String {
    serde_json::to_string(&values.iter().map(encode).collect::<Vec<_>>()).unwrap_or_default()
}
fn encode(value: &Value) -> Json {
    match value {
        Value::Null => json!({"type":"null"}),
        Value::Integer(n) => json!({"type":"integer","value":n.to_string()}),
        Value::Real(n) => json!({"type":"real","value":n.to_string()}),
        Value::Text(s) => json!({"type":"text","value":s}),
        Value::Blob(b) => json!({"type":"blob","hex":hex(b)}),
        Value::Deferred(v) => json!({"type":"deferred","bytes":v.bytes}),
    }
}
#[cfg(test)]
mod tests {
    use super::{Column, Format, Json, Value, clipboard, json, write_result_as};
    fn columns(n: usize) -> Vec<Column> {
        (0..n)
            .map(|i| Column {
                name: format!("col{i}"),
                declared_type: None,
            })
            .collect()
    }
    #[test]
    fn formats_preserve_types_scope_and_atomic_publication() {
        let dir = tempfile::tempdir().unwrap();
        let rows = vec![vec![
            Value::Text("001".into()),
            Value::Null,
            Value::Blob(vec![0, 255]),
            Value::Real(1.0),
            Value::Text("a'\0b".into()),
        ]];
        let cols = columns(5);
        for (index, format) in Format::ALL.into_iter().enumerate() {
            let path = dir
                .path()
                .join(format!("result-{index}.{}", format.extension()));
            let text = clipboard(format, "table-page", &cols, &rows, "t\"x").unwrap();
            write_result_as(&path, format, "table-page", &cols, &rows, "t\"x").unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
            assert!(write_result_as(&path, format, "other", &[], &[], "t").is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
            if !matches!(
                format,
                Format::Csv | Format::Tsv | Format::CsvSafe | Format::TsvSafe
            ) {
                assert!(text.contains("table-page"));
            }
            match format {
                Format::JsonLines => {
                    let lines: Vec<Json> = text
                        .lines()
                        .map(|l| serde_json::from_str(l).unwrap())
                        .collect();
                    assert_eq!(lines[0]["scope"], "table-page");
                    assert_eq!(lines[1]["values"][0]["value"], "001");
                    assert_eq!(lines[1]["values"][2]["hex"], "00ff");
                    assert_eq!(lines[2], json!({"record":"end", "rows":1}));
                }
                Format::Json => {
                    let data: Json = serde_json::from_str(&text).unwrap();
                    assert_eq!(data["header"]["scope"], "table-page");
                    assert_eq!(data["rows"][0][0]["type"], "text");
                }
                Format::Sql => {
                    assert!(text.contains("\"t\"\"x\""));
                    assert!(text.contains("'001', NULL, X'00ff', 1.0, CAST(X'61270062' AS TEXT)"));
                }
                Format::Csv
                | Format::Tsv
                | Format::CsvSafe
                | Format::TsvSafe
                | Format::CsvAnnotated
                | Format::TsvAnnotated => {
                    let escaped = clipboard(
                        format,
                        "limited-query-result",
                        &columns(3),
                        &[vec![
                            Value::Text("=1+1".into()),
                            Value::Text("a,\"b\n".into()),
                            Value::Null,
                        ]],
                        "",
                    )
                    .unwrap();
                    if matches!(format, Format::CsvAnnotated | Format::TsvAnnotated) {
                        assert!(escaped.contains("limited-query-result"));
                    }
                    let protected = matches!(
                        format,
                        Format::CsvSafe
                            | Format::TsvSafe
                            | Format::CsvAnnotated
                            | Format::TsvAnnotated
                    );
                    assert_eq!(escaped.contains("\"'=1+1\""), protected);
                    assert!(escaped.contains("a,\"\"b\n"));
                    assert!(escaped.contains("\\N"));
                }
            }
        }
        for format in [Format::Json, Format::JsonLines] {
            let text = clipboard(
                format,
                "limited-query-result",
                &columns(2),
                &[vec![Value::Integer(i64::MAX), Value::Real(f64::INFINITY)]],
                "",
            )
            .unwrap();
            assert!(text.contains(&i64::MAX.to_string()));
            assert!(text.contains("inf"));
        }
        assert!(
            write_result_as(
                &dir.path().join("database.db"),
                Format::JsonLines,
                "table-page",
                &[],
                &[],
                "t"
            )
            .is_err()
        );
    }
    #[test]
    fn sql_export_round_trips_through_turso_with_quoted_names_and_nul_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("restore.db");
        crate::test_support::run(async {
            let db = turso::Builder::new_local(path.to_str().unwrap())
                .build()
                .await
                .unwrap();
            let c = db.connect().unwrap();
            c.execute("CREATE TABLE \"t\"\"x\"(col0 INTEGER PRIMARY KEY,col1 REAL,col2 TEXT,col3 BLOB,col4 TEXT) STRICT",()).await.unwrap();
            let expected = vec![
                vec![
                    Value::Integer(i64::MIN),
                    Value::Real(1.0),
                    Value::Text("001".into()),
                    Value::Blob(vec![]),
                    Value::Null,
                ],
                vec![
                    Value::Integer(i64::MAX),
                    Value::Real(-0.0),
                    Value::Text("a'\0λ\n".into()),
                    Value::Blob(vec![0, 255]),
                    Value::Null,
                ],
            ];
            for row in &expected {
                let sql = clipboard(
                    Format::Sql,
                    "table-page",
                    &columns(5),
                    std::slice::from_ref(row),
                    "t\"x",
                )
                .unwrap();
                c.execute(sql, ()).await.unwrap();
            }
            let mut rows = c
                .query("SELECT * FROM \"t\"\"x\" ORDER BY col0", ())
                .await
                .unwrap();
            for expected in expected {
                let row = rows.next().await.unwrap().unwrap();
                for (i, value) in expected.into_iter().enumerate() {
                    let value = match value {
                        Value::Null => turso::Value::Null,
                        Value::Integer(n) => turso::Value::Integer(n),
                        Value::Real(n) => turso::Value::Real(n),
                        Value::Text(s) => turso::Value::Text(s),
                        Value::Blob(b) => turso::Value::Blob(b),
                        Value::Deferred(_) => panic!("Unexpected deferred test value"),
                    };
                    assert_eq!(row.get_value(i).unwrap(), value);
                }
            }
            assert!(rows.next().await.unwrap().is_none());
        });
    }
    #[test]
    fn clipboard_budget_and_failed_export_do_not_publish() {
        assert!(
            clipboard(
                Format::Json,
                "test",
                &columns(1),
                &[vec![Value::Text("x".repeat(3 * 1024 * 1024))]],
                ""
            )
            .is_err()
        );
        let dir = tempfile::tempdir().unwrap();
        let mut duplicates = columns(2);
        duplicates[1].name = duplicates[0].name.to_uppercase();
        for (cols, rows, table) in [
            (columns(1), vec![vec![Value::Real(f64::NAN)]], "t"),
            (columns(1), vec![vec![]], "t"),
            (columns(1), vec![], ""),
            (vec![], vec![], "t"),
            (duplicates, vec![], "t"),
        ] {
            let path = dir.path().join("bad.sql");
            assert!(write_result_as(&path, Format::Sql, "test", &cols, &rows, table).is_err());
            assert!(!path.exists());
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }
}
