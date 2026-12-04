//! Which command exposes each operation the database layer offers, or why
//! none does. The match has no wildcard arm, so adding an operation to the
//! database layer fails to compile here until someone decides.
use tursobench_db::Operation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    Commands(&'static [&'static str]),
    Withheld(&'static str),
}

pub fn coverage(operation: &Operation) -> Coverage {
    use Coverage::{Commands, Withheld};
    match operation {
        Operation::Read { .. } => Commands(&["query", "script", "info"]),
        Operation::Schema => Commands(&["tables", "info"]),
        Operation::Inspect(_) => Commands(&[
            "describe", "rows", "row", "refs", "count", "value", "export",
        ]),
        Operation::Definition(_) => Commands(&["describe", "ddl"]),
        Operation::Diagram => Commands(&["relationships", "refs"]),
        Operation::CaptureSchema => Commands(&["schema diff"]),
        Operation::Browse(_) => Commands(&["rows"]),
        Operation::Lookup { .. } => Commands(&["row", "refs", "value"]),
        Operation::References { .. }
        | Operation::ReferenceCount { .. }
        | Operation::Peek { .. } => Commands(&["refs"]),
        Operation::Count(_) | Operation::CountFiltered(_) => Commands(&["count"]),
        Operation::Profile(_) => Commands(&["profile"]),
        Operation::Diagnostic(_) => Commands(&["info", "doctor"]),
        Operation::Explain { .. } => Commands(&["explain"]),
        Operation::ReadValue { .. }
        | Operation::LoadValue { .. }
        | Operation::FindValue { .. }
        | Operation::SaveValue { .. } => Commands(&["value"]),
        Operation::ExportTable { .. } | Operation::ExportQuery { .. } => Commands(&["export"]),
        Operation::PreviewImport { .. } => Commands(&["import preview"]),
        Operation::Script { .. } | Operation::Migration { .. } => {
            Withheld("A write: not offered until writes wait for a person's approval")
        }
        Operation::CommitEdits(_)
        | Operation::Import(_)
        | Operation::Checkpoint
        | Operation::BackupAndClose(_) => {
            Withheld("A write: not offered until writes wait for a person's approval")
        }
        Operation::Execute { .. } | Operation::ExecuteBound { .. } => Withheld(
            "Runs on the editor's connection, which can hold the user's manual transaction; the CLI reads on its own query_only lane instead",
        ),
        Operation::Admin(_) => Withheld(
            "Changes settings of the app's editor connection only, which mean nothing to a command that opens its own",
        ),
        Operation::Assistant { .. } => Withheld(
            "The in-app agent's lane, with its sharing limits; the CLI has its own read lane",
        ),
        Operation::Close => Withheld("Internal: every command closes the session it opened"),
    }
}

/// One operation of each kind, named, for `help --json` and the tests.
pub fn every() -> Vec<(&'static str, Coverage)> {
    use std::path::PathBuf;
    use tursobench_core::{
        Bindings, Browse, Budget, DraftBatch, ForeignKey, ImportFormat, ImportSpec, Table,
    };
    use tursobench_db::{Diagnostic, profile};
    let browse = || Browse {
        options: Default::default(),
        table: String::new(),
        offset: 0,
        sort: None,
        descending: false,
        filters: vec![],
    };
    let key = || ForeignKey {
        id: 0,
        target: String::new(),
        columns: vec![],
        on_update: String::new(),
        on_delete: String::new(),
    };
    let bindings = || Bindings::Positional(vec![]);
    let (reply, _) = std::sync::mpsc::sync_channel(1);
    let operations = vec![
        (
            "Read",
            Operation::Read {
                sql: String::new(),
                parameters: bindings(),
                budget: Budget::default(),
            },
        ),
        ("Schema", Operation::Schema),
        ("Inspect", Operation::Inspect(String::new())),
        ("Definition", Operation::Definition(String::new())),
        ("Diagram", Operation::Diagram),
        ("CaptureSchema", Operation::CaptureSchema),
        ("Browse", Operation::Browse(browse())),
        (
            "Lookup",
            Operation::Lookup {
                table: String::new(),
                keys: vec![],
            },
        ),
        (
            "References",
            Operation::References {
                table: String::new(),
                key: key(),
                values: vec![],
            },
        ),
        (
            "ReferenceCount",
            Operation::ReferenceCount {
                table: String::new(),
                key: key(),
                values: vec![],
            },
        ),
        (
            "Peek",
            Operation::Peek {
                table: String::new(),
                key: key(),
                values: vec![],
            },
        ),
        ("Count", Operation::Count(String::new())),
        ("CountFiltered", Operation::CountFiltered(browse())),
        (
            "Profile",
            Operation::Profile(profile::Request {
                table: String::new(),
                column: None,
                sample_rows: None,
            }),
        ),
        ("Diagnostic", Operation::Diagnostic(Diagnostic::Integrity)),
        (
            "Explain",
            Operation::Explain {
                sql: String::new(),
                parameters: bindings(),
                bytecode: false,
            },
        ),
        (
            "ReadValue",
            Operation::ReadValue {
                handle: 0,
                offset: 0,
                bytes: 0,
            },
        ),
        ("LoadValue", Operation::LoadValue { handle: 0 }),
        (
            "FindValue",
            Operation::FindValue {
                handle: 0,
                needle: vec![],
                from: 0,
            },
        ),
        (
            "SaveValue",
            Operation::SaveValue {
                handle: 0,
                path: PathBuf::new(),
            },
        ),
        (
            "ExportTable",
            Operation::ExportTable {
                path: PathBuf::new(),
                spec: browse(),
            },
        ),
        (
            "ExportQuery",
            Operation::ExportQuery {
                path: PathBuf::new(),
                sql: String::new(),
                parameters: bindings(),
            },
        ),
        (
            "PreviewImport",
            Operation::PreviewImport {
                path: PathBuf::new(),
                format: ImportFormat::Csv,
                kinds: vec![],
                null_marker: String::new(),
            },
        ),
        (
            "Script",
            Operation::Script {
                sql: String::new(),
                parameters: bindings(),
                atomic: true,
                budget: Budget::default(),
            },
        ),
        (
            "Migration",
            Operation::Migration {
                sql: String::new(),
                expected: std::sync::Arc::new(tursobench_core::SchemaSnapshot {
                    version: 0,
                    objects: vec![],
                }),
            },
        ),
        (
            "CommitEdits",
            Operation::CommitEdits(DraftBatch {
                table: Table {
                    name: String::new(),
                    columns: vec![],
                    is_table: true,
                    has_rowid: true,
                    binary_collations: true,
                },
                edits: vec![],
            }),
        ),
        (
            "Import",
            Operation::Import(ImportSpec {
                source_columns: vec![],
                path: PathBuf::new(),
                table: String::new(),
                format: ImportFormat::Csv,
                mapping: vec![],
                kinds: vec![],
                null_marker: String::new(),
                atomic: true,
            }),
        ),
        ("Checkpoint", Operation::Checkpoint),
        ("BackupAndClose", Operation::BackupAndClose(PathBuf::new())),
        (
            "Execute",
            Operation::Execute {
                sql: String::new(),
                parameters: vec![],
                budget: Budget::default(),
            },
        ),
        (
            "ExecuteBound",
            Operation::ExecuteBound {
                sql: String::new(),
                parameters: bindings(),
                budget: Budget::default(),
            },
        ),
        ("Admin", Operation::Admin(None)),
        (
            "Assistant",
            Operation::Assistant {
                tool: tursobench_db::assistant::Tool::ListTables,
                reply,
            },
        ),
        ("Close", Operation::Close),
    ];
    operations
        .iter()
        .map(|(name, op)| (*name, coverage(op)))
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_command_named_exists() {
        for (operation, coverage) in super::every() {
            if let super::Coverage::Commands(commands) = coverage {
                for command in commands {
                    assert!(
                        crate::spec::find(command).is_some(),
                        "{operation}: no command {command}"
                    );
                }
            }
        }
    }
}
