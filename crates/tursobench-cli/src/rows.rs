//! Rows: pages with filters and sorting, one row by key, the rows around it
//! through foreign keys, counts and column profiles.
use crate::{
    args::{Invocation, Usage},
    cells,
    exec::{Outcome, Step, result_report, single, streamed, succeeded},
    report::{Grid, Report},
    target::Target,
};
use serde_json::{Map, Value as Json, json};
use tursobench_core::{
    Browse, BrowseOptions, Column, ColumnKind, EventKind, Failure, Filter, FilterExpr, FilterOp,
    ForeignKey, Inspection, Table, Value,
};
use tursobench_db::{Operation, profile};

pub(crate) fn inspect(target: &dyn Target, name: &str) -> Result<Inspection, Failure> {
    match target
        .call(Operation::Inspect(name.into()))?
        .into_iter()
        .last()
    {
        Some(EventKind::Inspection(i)) => Ok(i),
        Some(EventKind::Failed(f)) => Err(f),
        other => Err(Failure::input(format!("Unexpected answer {other:?}"))),
    }
}

/// A column's position, matched exactly, then ignoring ASCII case.
pub(crate) fn column(table: &Table, name: &str) -> Result<usize, Usage> {
    let names = || table.columns.iter().map(|c| c.name.as_str());
    names()
        .position(|c| c == name)
        .or_else(|| names().position(|c| c.eq_ignore_ascii_case(name)))
        .ok_or_else(|| {
            Usage(format!(
                "{} has no column `{name}`; it has {}",
                table.name,
                names().collect::<Vec<_>>().join(", ")
            ))
        })
}

/// JSON when it parses as a JSON scalar or a tagged value, otherwise text.
pub(crate) fn value(text: &str) -> Result<Value, Usage> {
    match serde_json::from_str::<Json>(text) {
        Ok(
            json @ (Json::Null
            | Json::Bool(_)
            | Json::Number(_)
            | Json::String(_)
            | Json::Object(_)),
        ) => Value::from_input(json).map_err(|e| Usage(format!("`{text}`: {}", e.message))),
        _ => Ok(Value::Text(text.into())),
    }
}

/// One `--where`: `column<op>value`, `column:null` or `column:notnull`.
fn condition(table: &Table, text: &str) -> Result<FilterExpr, Usage> {
    for (suffix, op) in [
        (":notnull", FilterOp::IsNotNull),
        (":null", FilterOp::IsNull),
    ] {
        if let Some(name) = text.strip_suffix(suffix) {
            let column = column(table, name.trim())?;
            return Ok(FilterExpr::Compare(Filter {
                column,
                op,
                value: Value::Null,
            }));
        }
    }
    let operators = [
        ("!=", FilterOp::NotEqual),
        ("<=", FilterOp::LessOrEqual),
        (">=", FilterOp::GreaterOrEqual),
        ("=", FilterOp::Equal),
        ("<", FilterOp::Less),
        (">", FilterOp::Greater),
        ("~", FilterOp::Contains),
    ];
    let found = operators
        .iter()
        .filter_map(|(symbol, op)| text.find(symbol).map(|at| (at, *symbol, *op)))
        .min_by_key(|(at, symbol, _)| (*at, std::cmp::Reverse(symbol.len())));
    let Some((at, symbol, op)) = found else {
        return Err(Usage(format!(
            "--where `{text}`: write column=value (or != < > <= >= ~, column:null, column:notnull)"
        )));
    };
    let column = column(table, text[..at].trim())?;
    let text = &text[at + symbol.len()..];
    let mut value = value(text)?;
    if table.columns[column].kind == ColumnKind::Computed && matches!(value, Value::Real(_)) {
        // The digits as written, which a REAL would round.
        value = Value::Text(text.trim().into());
    }
    Ok(FilterExpr::Compare(Filter { column, op, value }))
}
fn membership(table: &Table, text: &str) -> Result<FilterExpr, Usage> {
    let (name, list) = text
        .split_once('=')
        .ok_or_else(|| Usage(format!("--in `{text}`: write column=[values]")))?;
    let column = column(table, name.trim())?;
    let Ok(Json::Array(items)) = serde_json::from_str::<Json>(list) else {
        return Err(Usage(format!(
            "--in `{text}`: the values must be a JSON array"
        )));
    };
    let values = items
        .into_iter()
        .map(Value::from_input)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| Usage(format!("--in `{text}`: {}", e.message)))?;
    Ok(FilterExpr::In { column, values })
}
fn predicate(invocation: &Invocation, table: &Table) -> Result<Option<Box<FilterExpr>>, Usage> {
    let mut parts = vec![];
    for text in invocation.all("where") {
        parts.push(condition(table, text)?);
    }
    for text in invocation.all("in") {
        parts.push(membership(table, text)?);
    }
    Ok((!parts.is_empty()).then(|| Box::new(FilterExpr::All(parts))))
}
/// A browse of `table` with the line's filters and order, from the first row.
pub(crate) fn browse(invocation: &Invocation, table: &Table) -> Result<Browse, Usage> {
    let mut order = vec![];
    for text in invocation.all("sort") {
        let (name, descending) = match text.strip_prefix('-') {
            Some(name) => (name, true),
            None => (text.as_str(), false),
        };
        order.push((column(table, name)?, descending));
    }
    let (sort, descending) = order.first().map_or((None, false), |&(c, d)| (Some(c), d));
    Ok(Browse {
        options: BrowseOptions {
            sorts: order.into_iter().skip(1).collect(),
            predicate: predicate(invocation, table)?,
            ..Default::default()
        },
        table: table.name.clone(),
        offset: 0,
        sort,
        descending,
        filters: vec![],
    })
}
fn keys(invocation: &Invocation, table: &Table) -> Result<Vec<(String, Value)>, Usage> {
    invocation
        .all("key")
        .iter()
        .map(|text| {
            let (name, raw) = text
                .split_once('=')
                .ok_or_else(|| Usage(format!("--key `{text}`: write column=value")))?;
            let index = column(table, name.trim())?;
            Ok((table.columns[index].name.clone(), value(raw)?))
        })
        .collect()
}
/// A row as an object of natural cells.
pub(crate) fn object(columns: &[Column], row: &[Value]) -> Json {
    Json::Object(
        columns
            .iter()
            .zip(row)
            .map(|(c, v)| (c.name.clone(), cells::natural(v)))
            .collect::<Map<_, _>>(),
    )
}
fn table_event(other: &[EventKind]) -> Option<&Table> {
    other.iter().find_map(|e| match e {
        EventKind::Table(t) => Some(t),
        _ => None,
    })
}

/// What a page token must match: the same table, filters and order.
fn signature(invocation: &Invocation) -> Json {
    json!([
        invocation.all("where"),
        invocation.all("in"),
        invocation.all("sort")
    ])
}
fn token(table: &str, invocation: &Invocation, offset: usize, cursor: Option<&[Value]>) -> String {
    let body = json!({
        "t": table,
        "s": signature(invocation),
        "o": offset,
        "c": cursor.map(|values| values.iter().map(cells::typed).collect::<Vec<_>>()),
    });
    cells::hex(body.to_string().as_bytes())
}
/// The offset and seek row a token continues from.
fn resume(
    invocation: &Invocation,
    table: &str,
    text: &str,
) -> Result<(usize, Option<Vec<Value>>), Usage> {
    let bad = || Usage("--after: not a page token from `rows`".into());
    let bytes = tursobench_blob::encode::parse_hex(text).ok_or_else(bad)?;
    let body: Json = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    if body["t"].as_str() != Some(table) || body["s"] != signature(invocation) {
        return Err(Usage(
            "--after: that token belongs to another table, filter or order".into(),
        ));
    }
    let offset = body["o"].as_u64().ok_or_else(bad)? as usize;
    let cursor = match &body["c"] {
        Json::Array(cells) => Some(
            cells
                .iter()
                .map(cells::from_typed)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| bad())?,
        ),
        _ => None,
    };
    Ok((offset, cursor))
}

pub(crate) fn rows(invocation: &Invocation, target: &dyn Target, report: Report) -> Outcome {
    let name = invocation.get("table").unwrap_or_default();
    let table = inspect(target, name)?.table;
    let mut spec = browse(invocation, &table)?;
    let page = invocation.size("rows", 1..=1000)?;
    let mut offset = invocation.size("offset", 0..=i64::MAX)?;
    if let Some(text) = invocation.get("after") {
        let (resumed, cursor) = resume(invocation, &table.name, text)?;
        offset = resumed;
        spec.options.cursor = cursor;
    }
    spec.offset = if spec.options.cursor.is_some() {
        0
    } else {
        offset
    };
    spec.options.page_rows = page;
    spec.options.page_bytes = 4 * 1024 * 1024;
    let order = spec.order(&table);
    let seekable = spec.seekable(&table);
    let mut out = streamed(target.call(Operation::Browse(spec))?)?;
    let shown = table_event(&out.other).cloned().unwrap_or(table);
    let more = out.completion.as_ref().and_then(|c| c.page_has_more) == Some(true);
    let next = more.then(|| {
        let last = out.rows.last();
        let cursor = last
            .filter(|row| {
                seekable
                    && order
                        .iter()
                        .all(|&(i, _)| !matches!(row.get(i), Some(Value::Deferred(_)) | None))
            })
            .map(|row| {
                let mut values = vec![Value::Null; shown.columns.len()];
                for &(i, _) in &order {
                    values[i] = row[i].clone();
                }
                values
            });
        token(
            &shown.name,
            invocation,
            offset + out.rows.len(),
            cursor.as_deref(),
        )
    });
    if let Some(list) = invocation.get("columns") {
        let wanted = list
            .split(',')
            .map(|name| {
                out.columns
                    .iter()
                    .position(|c| c.name == name.trim())
                    .ok_or_else(|| Usage(format!("--columns: no column `{}`", name.trim())))
            })
            .collect::<Result<Vec<_>, _>>()?;
        out.columns = wanted.iter().map(|&i| out.columns[i].clone()).collect();
        out.rows = out
            .rows
            .iter()
            .map(|r| wanted.iter().map(|&i| r[i].clone()).collect())
            .collect();
    }
    if invocation.get("format") == Some("sql") {
        (out.columns, out.rows) =
            tursobench_db::export::insertable(&shown, &out.columns, &out.rows);
    }
    let mut report = result_report(report, out, "table-page", Some(&shown.name));
    report.data["offset"] = json!(offset);
    report.data["next_page"] = json!(next);
    report.notes.retain(|n| n != "More rows follow");
    if next.is_some() {
        report
            .notes
            .push("There may be more rows; pass next_page to --after".into());
    }
    Ok(report)
}

/// A row and the columns it was read with.
type FoundRow = (Vec<Column>, Vec<Value>);
/// The row `--key` names, with the columns it was read with.
fn lookup(
    invocation: &Invocation,
    target: &dyn Target,
    table: &Table,
) -> Result<Option<FoundRow>, Step> {
    let keys = keys(invocation, table)?;
    let out = succeeded(target.call(Operation::Lookup {
        table: table.name.clone(),
        keys,
    })?)?;
    Ok(out.rows.into_iter().next().map(|row| (out.columns, row)))
}
fn not_found(invocation: &Invocation, table: &str) -> Failure {
    Failure::input(format!(
        "No row in {table} with {}",
        invocation.all("key").join(", ")
    ))
}

pub(crate) fn row(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let table = inspect(target, invocation.get("table").unwrap_or_default())?.table;
    let Some((mut columns, row)) = lookup(invocation, target, &table)? else {
        return Err(not_found(invocation, &table.name).into());
    };
    report.data = json!({"table": table.name, "row": object(&columns, &row)});
    report.outcome.rows = Some(1);
    let mut rows = vec![row];
    if invocation.get("format") == Some("sql") {
        (columns, rows) = tursobench_db::export::insertable(&table, &columns, &rows);
    }
    report.grid = Some(Grid {
        columns,
        rows,
        table: Some(table.name),
        scope: "single-retained-row".into(),
    });
    Ok(report)
}

/// The parent columns a foreign key names, in order; an omitted list means
/// the parent's primary key.
fn parent_columns(key: &ForeignKey, parent: &Table) -> Vec<String> {
    let mut primary: Vec<_> = parent
        .columns
        .iter()
        .filter(|c| c.primary_key > 0)
        .collect();
    primary.sort_by_key(|c| c.primary_key);
    key.columns
        .iter()
        .enumerate()
        .map(|(i, (_, to))| {
            to.clone()
                .or_else(|| primary.get(i).map(|c| c.name.clone()))
                .unwrap_or_default()
        })
        .collect()
}

pub(crate) fn refs(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let limit = invocation.size("rows", 0..=100)?;
    let inspection = inspect(target, invocation.get("table").unwrap_or_default())?;
    let table = &inspection.table;
    let Some((columns, row)) = lookup(invocation, target, table)? else {
        return Err(not_found(invocation, &table.name).into());
    };
    let cell = |name: &str| {
        columns
            .iter()
            .position(|c| c.name == name)
            .map(|i| row[i].clone())
    };
    let mut grid = vec![];
    let mut refers_to = vec![];
    for key in &inspection.foreign_keys {
        let values: Vec<Value> = key
            .columns
            .iter()
            .map(|(from, _)| cell(from).unwrap_or(Value::Null))
            .collect();
        let parent = if values.contains(&Value::Null) {
            None
        } else {
            let out = succeeded(target.call(Operation::Peek {
                table: table.name.clone(),
                key: key.clone(),
                values: values.clone(),
            })?)?;
            out.rows.first().map(|r| object(&out.columns, r))
        };
        grid.push(vec![
            Value::Text("refers to".into()),
            Value::Text(key.target.clone()),
            Value::Text(
                key.columns
                    .iter()
                    .map(|(f, _)| f.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            Value::Integer(i64::from(parent.is_some())),
        ]);
        refers_to.push(json!({
            "table": key.target,
            "columns": key.columns.iter().map(|(from, to)| json!({"from": from, "to": to})).collect::<Vec<_>>(),
            "row": parent,
        }));
    }
    let diagram = match target.call(Operation::Diagram)?.into_iter().last() {
        Some(EventKind::Diagram(d)) => d,
        Some(EventKind::Failed(f)) => return Err(f.into()),
        other => return Err(Failure::input(format!("Unexpected answer {other:?}")).into()),
    };
    let mut referred_by = vec![];
    for child in diagram.tables.iter().filter_map(|t| t.inspection.as_ref()) {
        for key in child
            .foreign_keys
            .iter()
            .filter(|k| k.target.eq_ignore_ascii_case(&table.name))
        {
            let values: Vec<Value> = parent_columns(key, table)
                .iter()
                .map(|c| cell(c).unwrap_or(Value::Null))
                .collect();
            let call = |operation| succeeded(target.call(operation)?);
            let count = call(Operation::ReferenceCount {
                table: child.table.name.clone(),
                key: key.clone(),
                values: values.clone(),
            })?;
            let count = match count.rows.first().and_then(|r| r.first()) {
                Some(Value::Integer(n)) => *n,
                _ => 0,
            };
            let rows = if limit > 0 && count > 0 {
                let out = call(Operation::References {
                    table: child.table.name.clone(),
                    key: key.clone(),
                    values,
                })?;
                out.rows
                    .iter()
                    .take(limit)
                    .map(|r| object(&out.columns, r))
                    .collect::<Vec<_>>()
            } else {
                vec![]
            };
            grid.push(vec![
                Value::Text("referred to by".into()),
                Value::Text(child.table.name.clone()),
                Value::Text(
                    key.columns
                        .iter()
                        .map(|(f, _)| f.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
                Value::Integer(count),
            ]);
            referred_by.push(json!({
                "table": child.table.name,
                "columns": key.columns.iter().map(|(from, to)| json!({"from": from, "to": to})).collect::<Vec<_>>(),
                "count": count,
                "rows": rows,
            }));
        }
    }
    if diagram.limited {
        report.notes.push(
            "The schema is larger than one read covers; some referring tables may be missing"
                .into(),
        );
    }
    report.data = json!({
        "table": table.name,
        "row": object(&columns, &row),
        "refers_to": refers_to,
        "referred_by": referred_by,
    });
    report.grid = Some(Grid {
        columns: ["direction", "table", "columns", "rows"]
            .map(|n| Column {
                name: n.into(),
                declared_type: None,
            })
            .to_vec(),
        rows: grid,
        table: None,
        scope: "relationships".into(),
    });
    Ok(report)
}

pub(crate) fn count(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let table = inspect(target, invocation.get("table").unwrap_or_default())?.table;
    let spec = browse(invocation, &table)?;
    let operation = if spec.options.predicate.is_some() {
        Operation::CountFiltered(spec)
    } else {
        Operation::Count(table.name.clone())
    };
    let count = match single(target, operation)? {
        Some(Value::Integer(n)) => n,
        other => return Err(Failure::input(format!("Unexpected count {other:?}")).into()),
    };
    report.data = json!({"table": table.name, "count": count, "filtered": invocation.given("where") || invocation.given("in")});
    report.outcome.rows = Some(1);
    Ok(report)
}

pub(crate) fn profile(invocation: &Invocation, target: &dyn Target, report: Report) -> Outcome {
    let table = invocation.get("table").unwrap_or_default().to_owned();
    let sample_rows = invocation
        .given("sample")
        .then(|| invocation.size("sample", 1..=100_000))
        .transpose()?;
    let request = profile::Request {
        table: table.clone(),
        column: invocation.get("column").map(str::to_owned),
        sample_rows,
    };
    let out = streamed(target.call(Operation::Profile(request))?)?;
    Ok(result_report(report, out, "profile", Some(&table)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tursobench_core::TableColumn;
    fn table() -> Table {
        let column = |name: &str| TableColumn {
            name: name.into(),
            declared_type: String::new(),
            not_null: false,
            primary_key: 0,
            hidden: 0,
            default_sql: None,
            kind: Default::default(),
        };
        Table {
            name: "t".into(),
            columns: vec![column("id"), column("Status"), column("a<b")],
            is_table: true,
            has_rowid: true,
            binary_collations: true,
        }
    }
    fn compare(text: &str) -> (usize, FilterOp, Value) {
        match condition(&table(), text).unwrap() {
            FilterExpr::Compare(f) => (f.column, f.op, f.value),
            other => panic!("{other:?}"),
        }
    }
    #[test]
    fn filters_read_as_written() {
        assert_eq!(
            compare("status=open"),
            (1, FilterOp::Equal, Value::Text("open".into()))
        );
        assert_eq!(
            compare("id>=3"),
            (0, FilterOp::GreaterOrEqual, Value::Integer(3))
        );
        assert_eq!(
            compare("id!=\"3\""),
            (0, FilterOp::NotEqual, Value::Text("3".into()))
        );
        assert_eq!(
            compare("status~pen"),
            (1, FilterOp::Contains, Value::Text("pen".into()))
        );
        assert_eq!(compare("status:null").1, FilterOp::IsNull);
        assert_eq!(compare("status:notnull").1, FilterOp::IsNotNull);
        assert_eq!(compare("status=a=b").2, Value::Text("a=b".into()));
        assert!(condition(&table(), "nope=1").is_err());
        assert!(condition(&table(), "status").is_err());
    }
}
