//! Imports, exports and maintenance: each refuses to run after an unconfirmed
//! outcome and reports the editor's transaction state afterwards.
use super::{Output, Worker};
use crate::{connection::limit, sql, transfers};
use std::path::{Path, PathBuf};
use tursobench_core::{
    Access, Bindings, Browse, ColumnKind, Completion, ConnectionSettings, ErrorKind, EventKind,
    Failure, ImportFormat, ImportSpec, InputKind, TableColumn, Ticket, TransactionState,
    TransferOutcome,
};

pub(super) fn preview_import(
    path: &Path,
    format: ImportFormat,
    kinds: Vec<InputKind>,
    null_marker: String,
) -> Result<EventKind, Failure> {
    crate::imports::preview(path, format, kinds, null_marker).map(EventKind::ImportPreview)
}
/// Publishes the copy `prepare_backup` readied, once every connection has closed.
pub(super) async fn publish_backup(
    output: &Output,
    (request, destination): (Ticket, PathBuf),
    source: &Path,
    settings: ConnectionSettings,
    cleanup: &Result<(), Failure>,
    admission: &mut crate::access::Admission,
) {
    let outcome =
        transfers::publish_backup(source, &destination, settings, cleanup, admission).await;
    output.finish(request, EventKind::TransferFinished(outcome));
}

impl Worker<'_> {
    pub(super) async fn export(
        &mut self,
        ticket: Ticket,
        path: PathBuf,
        text: String,
        parameters: Bindings,
        editor: bool,
    ) -> Result<EventKind, Failure> {
        self.output.wanted(ticket)?;
        sql::validate_coordinated(&text)?;
        let effect = sql::effect(&text);
        if effect.writes() {
            self.settled("reopen before executing writes")?;
        }
        if self.access == Access::ReadOnly {
            sql::validate_readonly(&text)?;
        }
        let (connection, scope) = if editor {
            (self.editor, "complete-query-result")
        } else {
            (self.browse, "complete-table")
        };
        // An export is asked for by name and can be cancelled, so even a long
        // read is not held to the limit on ordinary reads.
        limit(connection, self.settings.write_timeout_ms)?;
        let running =
            self.output
                .discard
                .interruptible(ticket.request, connection, sql::stop(&text));
        let result = match self.output.wanted(ticket) {
            Ok(()) => {
                let cancel = || self.output.discarded(ticket);
                transfers::export(connection, &path, &text, parameters, scope, cancel).await
            }
            Err(e) => Err(e),
        };
        drop(running);
        let cancel = self.output.cancel(ticket);
        limit(connection, self.settings.query_timeout_ms)?;
        let mut outcome = result?;
        outcome.error = outcome
            .error
            .map(|e| cancel.explained(e, "Export cancelled; its statement changed nothing"));
        if editor {
            let completion = Completion {
                rows_seen: outcome.rows,
                changed: outcome.changed,
                error: outcome.error.clone().filter(|_| !outcome.executed),
                ..Completion::new(outcome.transaction)
            };
            self.note_completion(ticket, effect, &completion);
        }
        outcome.transaction = self.transaction();
        Ok(EventKind::TransferFinished(outcome))
    }
    pub(super) async fn export_table(
        &mut self,
        ticket: Ticket,
        path: PathBuf,
        mut spec: Browse,
    ) -> Result<EventKind, Failure> {
        spec.offset = 0;
        spec.options.cursor = None;
        spec.options.reverse = false;
        let (table, mut text, parameters) =
            crate::browse::page(self.browse, &self.tables, spec).await?;
        let end = text
            .rfind(" LIMIT ")
            .ok_or_else(|| Failure::input("Invalid controlled export query"))?;
        text.truncate(end);
        let event = self
            .export(ticket, path, text, parameters.into(), false)
            .await?;
        let lossy = |c: &&TableColumn| c.kind == ColumnKind::Derived;
        Ok(match (event, table.columns.iter().find(lossy)) {
            (EventKind::TransferFinished(mut outcome), Some(column)) => {
                outcome.message.push_str(&format!(
                    ". Column “{}” is exported as shown; its type has its own DECODE, so an import may store other values",
                    column.name
                ));
                EventKind::TransferFinished(outcome)
            }
            (event, _) => event,
        })
    }
    pub(super) async fn import(
        &mut self,
        ticket: Ticket,
        spec: ImportSpec,
    ) -> Result<EventKind, Failure> {
        self.output.wanted(ticket)?;
        self.settled("reopen before importing")?;
        if self.access != Access::ReadWrite || self.transaction() != TransactionState::Autocommit {
            return Err(Failure::input(
                "Import requires write access and editor autocommit",
            ));
        }
        let cancel = self.output.cancel(ticket);
        let outcome = crate::imports::import(self.db, spec, self.settings, cancel).await?;
        let unknown = outcome.transaction == TransactionState::Unknown;
        self.uncertain |= unknown;
        if outcome.changed > 0 || unknown {
            self.output.invalidated(ticket, false);
        }
        Ok(EventKind::TransferFinished(outcome))
    }
    pub(super) async fn checkpoint(&self, ticket: Ticket) -> Result<EventKind, Failure> {
        self.output.wanted(ticket)?;
        self.settled("reopen before maintenance")?;
        if self.access != Access::ReadWrite {
            return Err(Failure::input("Checkpoint requires write access"));
        }
        self.checkpointed().await?;
        Ok(EventKind::TransferFinished(TransferOutcome {
            rows: 0,
            changed: 0,
            transaction: self.transaction(),
            error: None,
            message: "Checkpoint completed".into(),
            executed: false,
        }))
    }
    /// Checkpoints so the closed main file is complete; the session loop
    /// publishes the copy once every connection has closed.
    pub(super) async fn prepare_backup(
        &self,
        ticket: Ticket,
        destination: &Path,
    ) -> Result<(), Failure> {
        self.output.wanted(ticket)?;
        if self.uncertain {
            return Err(Failure {
                kind: ErrorKind::Unknown,
                message: "Prior outcome UNKNOWN; reopen and inspect before maintenance".into(),
            });
        }
        if self.access != Access::ReadWrite {
            return Err(Failure {
                kind: ErrorKind::ReadOnly,
                message: "Backup-and-close requires write access for an explicit checkpoint".into(),
            });
        }
        if destination.exists() {
            return Err(Failure::input("Backup destination already exists"));
        }
        self.checkpointed().await
    }
    async fn checkpointed(&self) -> Result<(), Failure> {
        limit(self.editor, self.settings.write_timeout_ms)?;
        let result = transfers::checkpoint(self.editor).await;
        result.and(limit(self.editor, self.settings.query_timeout_ms))
    }
}
