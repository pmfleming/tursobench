use super::{
    App,
    document::Document as Editor,
    icons::{self, Icon},
    tiling::Kind,
};
use crate::recovery::Document;
use eframe::egui;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct State {
    observed: Vec<Document>,
    revisions: Vec<(u64, u64)>,
    changed: Option<Instant>,
    cleared: bool,
}
/// A workspace's SQL editors, the focused one among them, in recovery order.
fn editors<'a>(documents: &'a BTreeMap<u64, Editor>, focused: &'a Editor) -> Vec<&'a Editor> {
    let mut editors: Vec<_> = documents
        .values()
        .chain(std::iter::once(focused))
        .filter(|d| d.kind == Kind::Sql && d.migration.is_none())
        .collect();
    // Focus changes move documents between owners, not their recovery order.
    editors.sort_by_key(|d| d.id);
    editors
}
fn revisions(editors: &[&Editor]) -> Vec<(u64, u64)> {
    editors.iter().map(|d| (d.id, d.sql_revision)).collect()
}
/// Each editor's SQL and cursor, as recovery saves them.
fn saved(editors: &[&Editor]) -> Vec<Document> {
    editors
        .iter()
        .map(|d| Document {
            id: d.id,
            sql: d.sql.clone(),
            selection: {
                let n = d.sql.chars().count();
                d.tools.selection.start.min(n)..d.tools.selection.end.min(n)
            },
        })
        .collect()
}
impl App {
    fn recovery_views(&self) -> Vec<&Editor> {
        editors(&self.database.documents, &self.database.document)
    }
    fn recovery_unchanged(&self) -> bool {
        let documents = self.recovery_views();
        let recovery = &self.database.recovery;
        documents.len() == recovery.observed.len()
            && documents
                .iter()
                .zip(&recovery.observed)
                .all(|(current, saved)| {
                    current.id == saved.id
                        && current.sql == saved.sql
                        && (recovery.cleared || current.tools.selection == saved.selection)
                })
    }
    pub(super) fn poll_recovery(&mut self, ctx: &egui::Context) {
        self.recovery_store.poll();
        if !self.database.ready || !self.preferences.sql_recovery {
            return;
        }
        let current = revisions(&self.recovery_views());
        if current != self.database.recovery.revisions {
            self.database.recovery.revisions = current;
            self.database.recovery.changed = Some(Instant::now());
        }
        if let Some(changed) = self.database.recovery.changed {
            let remaining = Duration::from_secs(1).saturating_sub(changed.elapsed());
            if remaining.is_zero() {
                self.save_recovery();
            } else {
                ctx.request_repaint_after(remaining);
            }
        }
    }
    pub(super) fn save_recovery(&mut self) {
        if !self.database.ready
            || !self.preferences.sql_recovery
            || self.database.tools.database_scope.is_empty()
        {
            return;
        }
        self.database.recovery.revisions = revisions(&self.recovery_views());
        self.database.recovery.changed = None;
        if self.recovery_unchanged()
            && (self.database.recovery.cleared || self.recovery_store.error.is_none())
        {
            return;
        }
        let docs = saved(&self.recovery_views());
        self.database.recovery.cleared = false;
        self.database.recovery.observed.clone_from(&docs);
        self.recovery_store
            .save(self.database.tools.database_scope.clone(), docs);
    }
    pub(super) fn restore_sql(&mut self) {
        if self.preferences.sql_recovery {
            let focus = self.database.workspace.focused;
            let active = self.database.workspace.active;
            let expanded = self.database.workspace.expanded;
            let minimized = self.database.workspace.minimized.clone();
            let visible = self.database.workspace.visible.clone();
            let docs = self
                .recovery_store
                .documents(&self.database.tools.database_scope);
            let mut sql_ids: Vec<_> = self
                .window_ids()
                .into_iter()
                .filter(|id| self.document_ref(*id).is_some_and(|d| d.kind == Kind::Sql))
                .collect();
            sql_ids.sort_unstable();
            for (index, saved) in docs.into_iter().enumerate() {
                let id = sql_ids
                    .get(index)
                    .copied()
                    .or_else(|| self.create_window(Kind::Sql, None, None, true));
                if let Some(id) = id {
                    self.switch_document(id);
                    self.database.document.set_sql(saved.sql);
                    self.database.document.tools.selection = saved.selection.clone();
                    self.database.document.restore_cursor = Some(saved.selection);
                }
            }
            self.switch_document(focus);
            self.database.workspace.focused = focus;
            self.database.workspace.active = active;
            self.database.workspace.expanded = expanded;
            self.database.workspace.minimized = minimized;
            self.database.workspace.visible.extend(visible);
        }
        self.database.recovery.observed = saved(&self.recovery_views());
        self.database.recovery.revisions = revisions(&self.recovery_views());
        self.database.recovery.changed = None;
    }
    pub(super) fn recovery_settings(&mut self, ui: &mut egui::Ui) {
        if crate::app::presentation::checkbox(
            ui,
            &mut self.preferences.sql_recovery,
            "Recover SQL documents",
        )
        .changed()
        {
            self.store.save(&self.preferences);
            self.database.recovery.observed.clear();
            self.database.recovery.revisions = revisions(&self.recovery_views());
            self.database.recovery.changed = self.preferences.sql_recovery.then(Instant::now);
            self.database.recovery.cleared = false;
        }
        ui.small("SQL text may contain sensitive literals. Bindings and results are not saved.");
        if ui.button("Clear saved SQL recovery").clicked() {
            self.recovery_store.clear();
            self.recovery_forgotten(None);
        }
        if let Some(scope) = self.recovery_databases(ui) {
            self.recovery_store.forget(&scope);
            self.recovery_forgotten(Some(&scope));
        }
        if let Some(error) = &self.recovery_store.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
    }
    /// Each database with saved SQL, by file name and editor count, with a
    /// button to remove it; returns the database whose button was clicked.
    fn recovery_databases(&self, ui: &mut egui::Ui) -> Option<String> {
        let mut removed = None;
        for (scope, count) in self.recovery_store.databases() {
            ui.push_id(scope, |ui| {
                ui.horizontal(|ui| {
                    let name = std::path::Path::new(scope)
                        .file_name()
                        .map_or(scope.into(), |n| n.to_string_lossy());
                    let size = egui::vec2(16.0, 16.0);
                    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    let color = ui.visuals().weak_text_color();
                    icons::paint(ui.painter(), rect, Icon::Database, color);
                    ui.label(format!("{name} · {count}"))
                        .on_hover_text(format!("{scope}\n{count} SQL editors saved"));
                    let label = format!("Remove saved SQL for {name}");
                    if icons::button(ui, Icon::Trash, &label, "").clicked() {
                        removed = Some(scope.to_owned());
                    }
                });
            });
        }
        removed
    }
    /// Recovery was cleared for `scope`, or every database: its editors as they
    /// stand are not saved again until they change.
    fn recovery_forgotten(&mut self, scope: Option<&str>) {
        for database in std::iter::once(&mut self.database).chain(self.parked.values_mut()) {
            if scope.is_some_and(|s| s != database.tools.database_scope) {
                continue;
            }
            database.recovery.cleared = true;
            database.recovery.changed = None;
            let editors = editors(&database.documents, &database.document);
            database.recovery.observed = saved(&editors);
            database.recovery.revisions = revisions(&editors);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{App, Duration, Instant, Kind, egui};
    /// An app with a ready SQL editor whose recovery is saved under `scope`.
    fn editing(scope: &str) -> (egui::Context, App) {
        let (ctx, mut app) = crate::app::test_ui::app();
        app.database.tools.database_scope = scope.into();
        app.initialize_workspace();
        app.database.ready = true;
        app.open_sql_window(false);
        (ctx, app)
    }
    /// Wait for the worker to acknowledge `count` saved editors.
    fn wait_saved(app: &mut App, count: usize) {
        let until = Instant::now() + Duration::from_secs(5);
        while app
            .recovery_store
            .documents(&app.database.tools.database_scope)
            .len()
            < count
        {
            assert!(Instant::now() < until);
            app.recovery_store.poll();
            std::thread::yield_now();
        }
    }
    #[test]
    fn idle_cursor_and_focus_changes_do_not_schedule_sql_snapshots() {
        let (ctx, mut app) = editing("/tmp/recovery-revisions.db");
        let editor = app.database.document.id;
        app.database.document.set_sql("SELECT 'λ'".into());
        app.save_recovery();
        for _ in 0..3 {
            app.poll_recovery(&ctx);
            assert!(app.database.recovery.changed.is_none());
        }
        app.database.document.tools.selection = 2..4;
        app.poll_recovery(&ctx);
        assert!(app.database.recovery.changed.is_none());
        // Cursor recovery is still flushed on explicit save (switch/close).
        assert!(!app.recovery_unchanged());
        app.save_recovery();
        assert!(app.recovery_unchanged());
        let before = super::revisions(&app.recovery_views());
        app.focus_pane(Kind::Map);
        app.poll_recovery(&ctx);
        assert_eq!(super::revisions(&app.recovery_views()), before);
        assert!(app.database.recovery.changed.is_none());
        app.switch_document(editor);
        app.database.recovery.cleared = true;
        app.database.document.tools.selection = 0..0;
        assert!(
            app.recovery_unchanged(),
            "cursor changes must not undo Clear recovery"
        );
        app.database.document.set_sql("SELECT 'changed'".into());
        app.poll_recovery(&ctx);
        assert!(app.database.recovery.changed.is_some());
        app.database.recovery.changed = Some(Instant::now() - Duration::from_secs(2));
        app.poll_recovery(&ctx);
        assert!(app.database.recovery.changed.is_none());
        assert!(!app.database.recovery.cleared);
        assert_eq!(app.database.recovery.observed[0].sql, "SELECT 'changed'");
        app.open_sql_window(true);
        app.poll_recovery(&ctx);
        assert!(
            app.database.recovery.changed.is_some(),
            "new editors must be recovered"
        );
    }
    #[test]
    fn restoring_multiple_editors_preserves_order_when_the_last_editor_is_focused() {
        let (ctx, mut app) = editing("/tmp/recovery-order.db");
        let first = app.database.document.id;
        app.database.document.set_sql("SELECT 'first'".into());
        app.open_sql_window(true);
        let second = app.database.document.id;
        app.database.document.set_sql("SELECT 'second'".into());
        app.save_recovery();
        wait_saved(&mut app, 2);
        app.database.document.set_sql(String::new());
        app.database
            .documents
            .get_mut(&first)
            .unwrap()
            .set_sql(String::new());
        app.restore_sql();
        assert_eq!(app.document_ref(first).unwrap().sql, "SELECT 'first'");
        assert_eq!(app.document_ref(second).unwrap().sql, "SELECT 'second'");
        app.poll_recovery(&ctx);
        assert!(app.database.recovery.changed.is_none());
    }
    #[test]
    fn recovery_restores_only_sql_and_cursor_without_execution() {
        let (ctx, mut app) = editing("/tmp/recovery-test.db");
        app.database.document.sql = "SELECT :secret, 'λ'".into();
        app.database.document.params = "{\":secret\":123}".into();
        app.database.document.tools.selection = 2..5;
        app.database.document.migration =
            Some(std::sync::Arc::new(tursobench_core::SchemaSnapshot {
                version: 0,
                objects: vec![],
            }));
        assert!(
            super::saved(&app.recovery_views())
                .iter()
                .all(|d| d.sql != app.database.document.sql)
        );
        app.database.document.migration = None;
        app.save_recovery();
        wait_saved(&mut app, 1);
        app.database.documents.clear();
        app.database.document = Default::default();
        app.database.workspace = Default::default();
        app.initialize_workspace();
        app.restore_sql();
        app.open_sql_window(false);
        assert_eq!(app.database.document.sql, "SELECT :secret, 'λ'");
        assert_eq!(app.database.document.restore_cursor, Some(2..5));
        assert_eq!(app.database.document.params, "[]");
        assert!(app.database.document.active.is_none());
        assert!(app.database.session.is_none());
        assert!(!app.database.writable);
        app.recovery_store.clear();
        app.database.recovery.cleared = true;
        app.database.recovery.observed = super::saved(&app.recovery_views());
        app.save_recovery();
        app.poll_recovery(&ctx);
    }
    #[test]
    fn settings_remove_one_database_without_saving_it_again() {
        let (ctx, mut app) = editing("/tmp/recovery-remove.db");
        app.database.document.set_sql("SELECT 'kept'".into());
        app.save_recovery();
        wait_saved(&mut app, 1);
        use crate::app::test_ui::{control, pointer, render};
        let size = egui::vec2(480.0, 320.0);
        let name = "Remove saved SQL for recovery-remove.db";
        let output = render(&ctx, size, vec![], |ui| app.recovery_settings(ui));
        let pos = control(&output, name).center();
        for pressed in [true, false] {
            render(&ctx, size, pointer(pos, pressed), |ui| {
                app.recovery_settings(ui);
            });
        }
        let until = Instant::now() + Duration::from_secs(5);
        while app.recovery_store.databases().next().is_some() {
            assert!(Instant::now() < until);
            app.recovery_store.poll();
            std::thread::yield_now();
        }
        // The unchanged editor is not saved back until it changes.
        assert!(app.database.recovery.cleared);
        app.save_recovery();
        assert!(app.recovery_store.databases().next().is_none());
        app.database.document.set_sql("SELECT 'again'".into());
        app.save_recovery();
        wait_saved(&mut app, 1);
    }
}
