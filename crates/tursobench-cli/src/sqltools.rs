//! SQL beyond one query: plans, scripts of reads, and offline checks with
//! Turso's own parser.
use crate::{
    args::{Invocation, Usage},
    cells,
    exec::{Outcome, Streamed, bindings, budget, delivery_name, result_report, streamed},
    report::{Grid, Report},
    target::Target,
};
use serde_json::json;
use tursobench_core::{Bindings, Column, ErrorKind, Failure, Value};
use tursobench_db::{Operation, sql};

pub(crate) fn explain(invocation: &Invocation, target: &dyn Target, report: Report) -> Outcome {
    let sql = invocation.get("sql").unwrap_or_default().to_owned();
    let parameters = bindings(invocation)?;
    let bytecode = invocation.flag("bytecode");
    let out = streamed(target.call(Operation::Explain {
        sql,
        parameters,
        bytecode,
    })?)?;
    Ok(result_report(
        report,
        out,
        if bytecode { "bytecode" } else { "query-plan" },
        None,
    ))
}

/// The parameters of one statement out of the script's named set.
fn scoped(parameters: &Bindings, statement: &str, statements: usize) -> Result<Bindings, Usage> {
    match parameters {
        Bindings::Named(values) => Ok(Bindings::Named(
            sql::parameter_names(statement)
                .into_iter()
                .filter_map(|name| values.get(&name).map(|v| (name, v.clone())))
                .collect(),
        )),
        Bindings::Positional(values) if values.is_empty() || statements == 1 => {
            Ok(parameters.clone())
        }
        Bindings::Positional(_) => Err(Usage(
            "A script of several statements takes named parameters (--params '{\":name\": …}')"
                .into(),
        )),
    }
}

pub(crate) fn script(invocation: &Invocation, target: &dyn Target, mut report: Report) -> Outcome {
    let text = invocation.get("sql").unwrap_or_default();
    let statements = sql::script_statements(text)?;
    if statements.len() > 100 {
        return Err(Usage("A script runs at most 100 statements".into()).into());
    }
    // Every statement is checked before the first runs.
    for (i, statement) in statements.iter().enumerate() {
        if let Err(failure) = sql::validate_read(statement) {
            let message = format!(
                "Statement {}: {}. `script` only reads.",
                i + 1,
                failure.message
            );
            return Ok(if failure.kind == ErrorKind::ReadOnly {
                report.refused(message)
            } else {
                report.failed(Failure::input(message))
            });
        }
    }
    let parameters = bindings(invocation)?;
    let budget = budget(invocation)?;
    let mut results = vec![];
    let mut last: Option<Streamed> = None;
    let mut failure = None;
    for statement in &statements {
        let scoped = scoped(&parameters, statement, statements.len())?;
        sql::validate_bindings(statement, &scoped)?;
        let out = streamed(target.call(Operation::Read {
            sql: statement.clone(),
            parameters: scoped,
            budget,
        })?)?;
        let error = out.completion.as_ref().and_then(|c| c.error.clone());
        results.push(json!({
            "sql": statement,
            "columns": crate::exec::columns_json(&out.columns),
            "rows": out.rows.iter().map(|r| r.iter().map(cells::natural).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "row_count": out.rows.len(),
            "delivery": out.completion.as_ref().map(|c| delivery_name(c.delivery)),
            "error": error.as_ref().map(|e| json!({"kind": crate::report::kind_name(e.kind), "message": e.message})),
        }));
        last = Some(out);
        if error.is_some() {
            failure = error;
            break;
        }
    }
    let ran = results.len();
    if let Some(out) = last {
        report = result_report(report, out, "query-result", None);
    }
    report.data = json!({"statements": results, "ran": ran, "of": statements.len()});
    if ran > 1 {
        report
            .notes
            .push("The table, CSV and similar formats show the last statement's rows".into());
    }
    Ok(match failure {
        Some(error) if report.error.is_none() => report.failed(error),
        _ => report,
    })
}

/// `sql check`, `sql split` and `sql params`: no database is opened.
pub(crate) fn offline(invocation: &Invocation) -> Report {
    let text = invocation.get("sql").unwrap_or_default();
    let mut report = Report::new(invocation.command.name, None);
    let statements = match sql::script_statements(text) {
        Ok(s) => s,
        Err(failure) => return report.failed(failure),
    };
    let text_cell = |s: &str| Value::Text(s.into());
    match invocation.command.name {
        "sql split" => {
            report.data = json!({"statements": statements});
            report.grid = Some(Grid {
                columns: vec![Column {
                    name: "statement".into(),
                    declared_type: None,
                }],
                rows: statements.iter().map(|s| vec![text_cell(s)]).collect(),
                table: None,
                scope: "statements".into(),
            });
        }
        "sql params" => {
            let names: Vec<_> = statements
                .iter()
                .flat_map(|s| sql::parameter_names(s))
                .collect();
            let template: serde_json::Map<_, _> = statements
                .iter()
                .flat_map(|s| sql::named_template(s))
                .map(|(name, _)| (name, serde_json::Value::Null))
                .collect();
            report.data = json!({
                "parameters": names,
                "params_template": if template.is_empty() { json!(names.iter().map(|_| serde_json::Value::Null).collect::<Vec<_>>()) } else { json!(template) },
            });
        }
        _ => {
            let checked: Vec<_> = statements
                .iter()
                .map(|s| {
                    let read = sql::validate_read(s);
                    json!({
                        "sql": s,
                        "query_accepts": read.is_ok(),
                        "why_not": read.err().map(|e| e.message),
                        "transaction_control": sql::controls_transaction(s),
                        "parameters": sql::parameter_names(s),
                    })
                })
                .collect();
            report.data = json!({"statements": checked, "count": statements.len()});
        }
    }
    report
}
