//! What Turso's custom column types let the application do with a column.
use crate::connection::{failure, text_column};
use std::collections::HashMap;
use turso::Connection;
use turso_parser::ast::{Cmd, CreateTypeBody, Expr, Stmt};
use tursobench_core::{ColumnKind, Failure, TableColumn};

/// The types a STRICT table stores without a type definition.
const NATIVE: [&str; 6] = ["INT", "INTEGER", "REAL", "TEXT", "BLOB", "ANY"];
/// Built-in types whose decoder changes a value, always reversibly.
const REVERSIBLE: [&str; 4] = ["uuid", "boolean", "jsonb", "numeric"];
/// Other names of built-in types, which the engine leaves out of its list.
const ALIASES: [(&str, &str); 3] = [
    ("bool", "boolean"),
    ("int2", "smallint"),
    ("int8", "bigint"),
];

fn native(declared: &str) -> bool {
    NATIVE
        .iter()
        .any(|n| n.eq_ignore_ascii_case(declared.trim()))
}
/// The lowercase name of a declared type, without its parameters.
fn type_name(declared: &str) -> String {
    let name = declared.split('(').next().unwrap_or_default();
    let name = name.trim().to_ascii_lowercase();
    match ALIASES.iter().find(|(alias, _)| *alias == name) {
        Some((_, target)) => (*target).into(),
        None => name,
    }
}
enum Definition {
    Type(ColumnKind),
    /// A restriction of another type.
    Domain(String),
}
fn definition(name: &str, sql: &str) -> Definition {
    let body = match crate::sql::first_command(sql) {
        Some(Cmd::Stmt(Stmt::CreateType { body, .. })) => body,
        Some(Cmd::Stmt(Stmt::CreateDomain { base_type, .. })) => {
            return Definition::Domain(base_type);
        }
        _ => return Definition::Type(ColumnKind::Composite),
    };
    let CreateTypeBody::CustomType {
        decode, operators, ..
    } = body
    else {
        return Definition::Type(ColumnKind::Composite);
    };
    let as_stored = match decode.as_deref() {
        None => true,
        Some(Expr::Id(shown)) => shown.as_str().eq_ignore_ascii_case("value"),
        Some(_) => false,
    };
    if !as_stored && !REVERSIBLE.contains(&name) {
        return Definition::Type(ColumnKind::Derived);
    }
    Definition::Type(match operators.iter().find(|o| o.op == "<") {
        Some(less) if less.func_name.is_some() => ColumnKind::Computed,
        Some(_) => ColumnKind::Ordered,
        // Shown as stored, so it compares like its base type.
        None if decode.is_none() => ColumnKind::Ordered,
        None => ColumnKind::Unordered,
    })
}
/// The kind of a column declared as `declared`.
fn kind(definitions: &HashMap<String, Definition>, declared: &str) -> ColumnKind {
    if declared.trim_end().ends_with(']') {
        return ColumnKind::Composite;
    }
    match definitions.get(&type_name(declared)) {
        None => ColumnKind::Composite,
        Some(Definition::Type(kind)) => *kind,
        // The engine refuses to order a domain, whatever it restricts.
        Some(Definition::Domain(base)) if native(base) => ColumnKind::Unordered,
        Some(Definition::Domain(base)) => match kind(definitions, base) {
            unwritable @ (ColumnKind::Composite | ColumnKind::Derived) => unwritable,
            _ => ColumnKind::Unordered,
        },
    }
}
/// Records how each column of a STRICT table compares. A type the engine does
/// not define leaves its column uneditable rather than guessed at.
pub(crate) async fn classify(c: &Connection, columns: &mut [TableColumn]) -> Result<(), Failure> {
    if columns.iter().all(|c| native(&c.declared_type)) {
        return Ok(());
    }
    let mut definitions = HashMap::new();
    let mut rows = c
        .query("SELECT name, sql FROM sqlite_turso_types", ())
        .await
        .map_err(failure)?;
    while let Some(row) = rows.next().await.map_err(failure)? {
        let name = type_name(&text_column(&row, 0, "type name")?);
        let definition = definition(&name, &text_column(&row, 1, "type definition")?);
        definitions.insert(name, definition);
    }
    for column in columns.iter_mut().filter(|c| !native(&c.declared_type)) {
        column.kind = kind(&definitions, &column.declared_type);
    }
    Ok(())
}
