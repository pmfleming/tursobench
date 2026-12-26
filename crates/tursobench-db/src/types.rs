//! What Turso's custom column types let the application do with a column.
use crate::connection::{failure, text_column};
use std::collections::HashMap;
use turso::Connection;
use turso_parser::ast::{Cmd, CreateTypeBody, Stmt};
use tursobench_core::{ColumnKind, Failure, TableColumn};

/// The types a STRICT table stores without a type definition.
const NATIVE: [&str; 6] = ["INT", "INTEGER", "REAL", "TEXT", "BLOB", "ANY"];

/// The lowercase name of a declared type, without its parameters.
fn type_name(declared: &str) -> String {
    let name = declared.split('(').next().unwrap_or_default();
    name.trim().to_ascii_lowercase()
}
fn kind(definition: &str) -> ColumnKind {
    let Some(Cmd::Stmt(Stmt::CreateType { body, .. })) = crate::sql::first_command(definition)
    else {
        // A domain, which does not say how the type under it compares.
        return ColumnKind::Unordered;
    };
    let CreateTypeBody::CustomType {
        decode, operators, ..
    } = body
    else {
        return ColumnKind::Composite;
    };
    match operators.iter().find(|o| o.op == "<") {
        Some(less) if less.func_name.is_some() => ColumnKind::Computed,
        Some(_) => ColumnKind::Ordered,
        // Shown as stored, so it compares like its base type.
        None if decode.is_none() => ColumnKind::Ordered,
        None => ColumnKind::Unordered,
    }
}
/// Records how each column of a STRICT table compares. A type the engine does
/// not define leaves its column uneditable rather than guessed at.
pub(crate) async fn classify(c: &Connection, columns: &mut [TableColumn]) -> Result<(), Failure> {
    let native = |declared: &str| {
        NATIVE
            .iter()
            .any(|n| n.eq_ignore_ascii_case(declared.trim()))
    };
    if columns.iter().all(|c| native(&c.declared_type)) {
        return Ok(());
    }
    let mut kinds = HashMap::new();
    let mut rows = c
        .query("SELECT name, sql FROM sqlite_turso_types", ())
        .await
        .map_err(failure)?;
    while let Some(row) = rows.next().await.map_err(failure)? {
        let name = type_name(&text_column(&row, 0, "type name")?);
        kinds.insert(name, kind(&text_column(&row, 1, "type definition")?));
    }
    for column in columns.iter_mut().filter(|c| !native(&c.declared_type)) {
        column.kind = if column.declared_type.trim_end().ends_with(']') {
            ColumnKind::Composite
        } else {
            let name = type_name(&column.declared_type);
            kinds.get(&name).copied().unwrap_or(ColumnKind::Composite)
        };
    }
    Ok(())
}
