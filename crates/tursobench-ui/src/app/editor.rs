use super::{
    App, View,
    icons::{self, Icon},
};
use eframe::egui;
use tursobench_core::{Bindings, Budget};
use tursobench_db::Operation;

use tursobench_db::sql::{self, TokenStyle};

fn byte_index(text: &str, character: usize) -> usize {
    text.char_indices()
        .nth(character)
        .map_or(text.len(), |(i, _)| i)
}
#[cfg(test)]
#[test]
fn completions_and_highlighting_preserve_unicode_and_quoted_text() {
    use super::test_ui::{control, pointer, render};
    assert_eq!(byte_index("λx", 1), 2);
    for (text, cursor) in [("λ", 1), ("x", 2), (&"x".repeat(65537), 0)] {
        assert!(completion_span(text, cursor).is_none());
    }
    assert_eq!(completion_span("SELECT users", 9), Some(7..12));
    assert_eq!(completion_span("SELECT λ", "SELECT λ".len()), Some(7..9));
    for text in [
        "SELECT 'na",
        "SELECT \"na",
        "SELECT :na",
        "-- comment",
        "/* unfinished",
        "# 'unfinished",
    ] {
        assert!(completion_span(text, text.len()).is_none());
    }
    let text = "SELECT 'λ;'; -- comment\nSELECT :id";
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        assert_eq!(highlighted(ui, text, 800.0).text(), text);
    });
    output.textures_delta.clear();
    ctx.enable_accesskit();
    let mut app = App::new(&ctx);
    app.database.document.ui.params_open = true;
    let draw = |app: &mut App, events| {
        render(&ctx, egui::vec2(800.0, 500.0), events, |ui| {
            app.editor_ui(ui)
        })
    };
    for sql in ["SELECT :id, @name, :id", "SELECT ?1", "SELECT 1"] {
        app.database.document.sql = sql.into();
        draw(&mut app, vec![]);
        let output = draw(&mut app, vec![]);
        let pos = control(&output, "Generate NULL bindings").center();
        for pressed in [true, false] {
            draw(&mut app, pointer(pos, pressed));
        }
        if sql.contains('?') {
            assert!(app.database.status.contains("Positional parameters"));
        } else {
            let Bindings::Named(values) =
                Bindings::parse_json(&app.database.document.params).unwrap()
            else {
                panic!("Expected named bindings")
            };
            assert_eq!(values, sql::named_template(sql));
        }
    }
}
#[cfg(test)]
#[test]
fn completion_replaces_the_word_at_the_cursor_with_a_cached_schema_name() {
    use super::test_ui::{app, control, pointer, render, texts};
    let (ctx, mut app) = app();
    let draw = |app: &mut App, events| {
        render(&ctx, egui::vec2(800.0, 500.0), events, |ui| {
            app.editor_ui(ui)
        })
    };
    app.database.schema = vec![tursobench_core::SchemaObject {
        kind: "table".into(),
        name: "users".into(),
        table: "users".into(),
        ddl: None,
    }];
    app.database.document.tools.complete = true;
    app.database.document.sql = "SELECT 'na".into();
    app.database.document.tools.selection = 10..10;
    let output = draw(&mut app, vec![]);
    assert!(texts(&output).any(|t| t.galley.job.text.starts_with("Completion unavailable")));
    app.database.document.sql = "SELECT * FROM us".into();
    app.database.document.tools.selection = 16..16;
    draw(&mut app, vec![]);
    let pos = control(&draw(&mut app, vec![]), "\"users\"").center();
    for pressed in [true, false] {
        draw(&mut app, pointer(pos, pressed));
    }
    assert_eq!(app.database.document.sql, "SELECT * FROM \"users\"");
    assert_eq!(app.database.document.tools.selection, 21..21);
    assert!(!app.database.document.tools.complete);
}
fn completion_span(text: &str, cursor: usize) -> Option<std::ops::Range<usize>> {
    if text.len() > 64 * 1024 || cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    for token in sql::tokens(text) {
        if token.range.start < cursor && token.range.end >= cursor {
            let raw = &text[token.range.clone()];
            if matches!(
                token.style,
                TokenStyle::String
                    | TokenStyle::Comment
                    | TokenStyle::Parameter
                    | TokenStyle::Invalid
            ) || raw.starts_with(['\'', '"', '`', '['])
            {
                return None;
            }
        }
    }
    let start = text[..cursor]
        .char_indices()
        .rev()
        .find(|(_, c)| !c.is_alphanumeric() && *c != '_')
        .map_or(0, |(i, c)| i + c.len_utf8());
    let end = cursor
        + text[cursor..]
            .char_indices()
            .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
            .last()
            .map_or(0, |(i, c)| i + c.len_utf8());
    Some(start..end)
}
pub(super) fn highlighted(ui: &egui::Ui, text: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    let plain = ui.visuals().text_color();
    if text.len() > 64 * 1024 {
        job.append(
            text,
            0.0,
            egui::TextFormat {
                font_id: crate::appearance::monospace(ui.ctx(), 14.0),
                color: plain,
                ..Default::default()
            },
        );
    } else {
        for token in sql::tokens(text) {
            let color = match token.style {
                TokenStyle::Keyword => ui.visuals().hyperlink_color,
                TokenStyle::String | TokenStyle::Number => {
                    crate::appearance::Tokens::of(ui.ctx()).relationship
                }
                TokenStyle::Parameter => ui.visuals().warn_fg_color,
                TokenStyle::Comment => ui.visuals().weak_text_color(),
                _ => plain,
            };
            job.append(
                &text[token.range],
                0.0,
                egui::TextFormat {
                    font_id: crate::appearance::monospace(ui.ctx(), 14.0),
                    color,
                    italics: token.style == TokenStyle::Comment,
                    ..Default::default()
                },
            );
        }
    }
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}
pub(super) fn sql_view(ui: &mut egui::Ui, mut ddl: &str) {
    let mut layouter = |ui: &egui::Ui, buffer: &dyn egui::TextBuffer, width| {
        highlighted(ui, buffer.as_str(), width)
    };
    ui.add(super::results::code_editor(&mut ddl, ui.available_width(), 3).layouter(&mut layouter));
}

impl App {
    pub(super) fn run_transaction(&mut self, sql: &str) {
        self.submit(
            Operation::Execute {
                sql: sql.into(),
                parameters: vec![],
                budget: Budget::default(),
            },
            View::Query,
        );
    }
    pub(super) fn run_text(&mut self, text: String, explain: Option<bool>) {
        let migration = self.database.document.migration.clone();
        if self.has_drafts() || self.database.commit_ticket.is_some() {
            self.database.status = "Commit or discard drafts first".into();
            return;
        }
        let parameters = match Bindings::parse_json(&self.database.document.params) {
            Ok(parameters) => parameters,
            Err(e) => {
                self.database.status = format!("Typed bindings: {e}");
                return;
            }
        };
        let sql = text.clone();
        let operation = match (explain, migration.clone()) {
            (Some(bytecode), _) => Operation::Explain {
                sql,
                parameters,
                bytecode,
            },
            (None, Some(expected)) => Operation::Migration { sql, expected },
            (None, None) => Operation::ExecuteBound {
                sql,
                parameters,
                budget: Budget {
                    rows: self.limits().row_limit,
                    ..Default::default()
                },
            },
        };
        if self.database.workspace.enabled && !self.open_result_tile() {
            return;
        }
        self.database.document.migration = migration.clone();
        let view = explain.map_or(View::Query, |_| View::Explain);
        let Some(ticket) = self.submit(operation, view) else {
            return;
        };
        if let Some(bytecode) = explain {
            self.database.document.explain = super::explain::State {
                sql: text.clone(),
                bytecode,
                raw: false,
            };
        }
        let history_sql = match explain {
            Some(true) => format!("EXPLAIN {text}"),
            Some(false) => format!("EXPLAIN QUERY PLAN {text}"),
            None => text,
        };
        // Restoring SQL text from history must not lose a migration guard.
        if migration.is_none() {
            self.database.tools.pending_history.insert(
                ticket.request,
                (
                    self.database.tools.database_scope.clone(),
                    history_sql,
                    self.database.document.params.clone(),
                ),
            );
        }
        self.database.document.table = None;
        self.database.document.browse = None;
        self.database.document.tools.related = None;
    }
    /// Results go to a Result tile of their own, linked to the SQL that ran,
    /// which keeps a copy of that SQL. Returns whether the tile opened.
    fn open_result_tile(&mut self) -> bool {
        if let Some(previous) = self.navigation_entry() {
            self.database.tools.result_return = Some(previous);
        }
        let document = &self.database.document;
        let source = if document.kind == super::tiling::Kind::Result {
            document.source.unwrap_or(document.id)
        } else {
            document.id
        };
        let sql = document.sql.clone();
        let params = document.params.clone();
        if self
            .create_window(super::tiling::Kind::Result, None, Some(source), false)
            .is_none()
        {
            return false;
        }
        self.database.document.set_sql(sql);
        self.database.document.params = params;
        true
    }
    pub(super) fn run_current(&mut self, explain: Option<bool>) {
        match self.current_text() {
            Ok(text) => self.run_text(text, explain),
            Err(e) => self.database.status = e.to_string(),
        }
    }
    pub(super) fn current_text(&self) -> Result<String, tursobench_core::Failure> {
        let start = byte_index(
            &self.database.document.sql,
            self.database.document.tools.selection.start,
        );
        let end = byte_index(
            &self.database.document.sql,
            self.database.document.tools.selection.end,
        );
        sql::selection_or_statement(&self.database.document.sql, start..end)
    }

    pub(super) fn run_all(&mut self, atomic: bool) {
        if !self.action_enabled(super::ribbon::Action::RunAll) {
            return;
        }
        if self.database.document.migration.is_some() {
            self.run_text(self.database.document.sql.clone(), None);
            return;
        }
        match Bindings::parse_json(&self.database.document.params) {
            Ok(parameters) => {
                let text = self.database.document.sql.clone();
                let operation = Operation::Script {
                    sql: text.clone(),
                    parameters,
                    atomic,
                    budget: Budget {
                        rows: self.limits().row_limit,
                        ..Default::default()
                    },
                };
                if let Some(ticket) = self.submit(operation, View::Query) {
                    self.database.tools.pending_history.insert(
                        ticket.request,
                        (
                            self.database.tools.database_scope.clone(),
                            text,
                            self.database.document.params.clone(),
                        ),
                    );
                }
            }
            Err(e) => self.database.status = e.to_string(),
        }
    }
    pub(super) fn run_all_menu(&mut self, ui: &mut egui::Ui) -> egui::Response {
        let enabled = self.action_enabled(super::ribbon::Action::RunAll);
        let response = ui
            .add_enabled_ui(enabled, |ui| {
                icons::ribbon_button(ui, Icon::RunAll, "Run all", "", None)
            })
            .inner;
        egui::Popup::menu(&response).show(|ui| {
            for (label, atomic) in [
                ("Run statements · stop on error", false),
                ("Run as one atomic transaction", true),
            ] {
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                    self.run_all(atomic);
                    ui.close();
                }
            }
        });
        response
    }
    /// The editor's height: its tile less the bindings row in the workspace,
    /// otherwise a share of the window.
    fn editor_height(&self, ui: &egui::Ui) -> f32 {
        if !self.database.workspace.enabled {
            return (ui.ctx().content_rect().height() * 0.35).clamp(100.0, 400.0);
        }
        let bindings = if self.database.document.ui.params_open {
            120.0
        } else {
            8.0
        };
        (ui.available_height() - bindings).max(24.0)
    }
    pub(super) fn editor_ui(&mut self, ui: &mut egui::Ui) {
        if self.database.document.migration.is_some() {
            ui.label("Guarded migration · Run all is atomic · target schema must match the comparison · session-only draft");
        }
        let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, width: f32| {
            highlighted(ui, text.as_str(), width)
        };
        let output = egui::ScrollArea::vertical()
            .id_salt("sql-editor-scroll")
            .max_height(self.editor_height(ui))
            .show(ui, |ui| {
                let empty_size =
                    if self.database.workspace.enabled && self.database.document.sql.is_empty() {
                        ui.available_rect_before_wrap()
                            .intersect(ui.clip_rect())
                            .size()
                    } else {
                        egui::Vec2::ZERO
                    };
                super::results::code_editor(&mut self.database.document.sql, f32::INFINITY, 5)
                    .id_salt("sql-editor")
                    .min_size(empty_size)
                    .layouter(&mut layouter)
                    .show(ui)
            })
            .inner;
        if output.response.changed() {
            self.database.document.sql_changed();
        }
        if self.database.document.sql.is_empty() && !output.response.has_focus() {
            icons::empty_state_at(
                ui,
                output.response.rect.intersect(ui.clip_rect()),
                Icon::Sql,
                "Write SQL · Ctrl Enter to run",
            );
        }
        highlight_caret_line(ui, &output);
        self.database.document.tools.sql_focus = Some(output.response.id);
        if let Some(range) = self.database.document.restore_cursor.take() {
            let mut state = output.state.clone();
            let [start, end] = [range.start, range.end].map(egui::text::CCursor::new);
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(start, end)));
            state.store(ui.ctx(), output.response.id);
        } else if let Some(cursor) = output.cursor_range {
            let range = cursor.as_sorted_char_range();
            self.database.document.tools.selection = range.start.0..range.end.0;
        }
        if self.database.document.ui.params_open {
            self.bindings_ui(ui);
        }
        if self.database.document.tools.complete {
            self.completion_ui(ui, output.response.id);
        }
    }
    fn bindings_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Typed bindings (JSON):");ui.add(egui::TextEdit::singleline(&mut self.database.document.params).desired_width(ui.available_width().min(420.0)));
            if ui.button("Generate NULL bindings").clicked(){
                let names=sql::parameter_names(&self.database.document.sql);
                if names.iter().any(|n|n.starts_with('?')) {self.database.status="Positional parameters use an array ordered by slot: [{\"type\":\"Null\"}, ...]".into();}
                else {self.database.document.params=serde_json::to_string(&sql::named_template(&self.database.document.sql)).unwrap_or_default();}
            }
        });
        ui.small("?1: [{\"type\":\"Integer\",\"value\":42}]    :id: {\":id\":{\"type\":\"Integer\",\"value\":42}}. Values are never interpolated or persisted.");
    }
    /// Tables and views of the schema, with the columns of those the map or
    /// this document has inspected.
    fn completion_catalog(&self) -> tursobench_db::completion::Catalog {
        let mut catalog = tursobench_db::completion::Catalog::new();
        for object in &self.database.schema {
            if object.kind == "table" || object.kind == "view" {
                catalog.entry(object.name.clone()).or_default();
            }
        }
        let graph = self.database.ui.diagram.data.iter().flat_map(|g| &g.tables);
        let inspected = graph.filter_map(|t| t.inspection.as_ref());
        for info in inspected.chain(&self.database.document.tools.inspection) {
            let columns = info.table.columns.iter().map(|c| c.name.clone());
            catalog.insert(info.table.name.clone(), columns.collect());
        }
        catalog
    }
    fn completion_ui(&mut self, ui: &mut egui::Ui, editor_id: egui::Id) {
        let sql = &self.database.document.sql;
        let cursor = byte_index(sql, self.database.document.tools.selection.end);
        let Some(span) = completion_span(sql, cursor) else {
            ui.small("Completion unavailable here: quoted/comment/parameter text, a lexical error, or a buffer above 64 KiB.");
            return;
        };
        let catalog = self.completion_catalog();
        let candidates = tursobench_db::completion::candidates(sql, cursor, span.start, &catalog);
        ui.small("Context completions from cached schema: aliases, qualified columns and CTEs. Unknown expressions remain unresolved.");
        ui.horizontal_wrapped(|ui| {
            for candidate in candidates.into_iter().take(30) {
                if ui.button(candidate.as_str()).clicked() {
                    self.complete(ui, editor_id, span.clone(), &candidate);
                }
            }
        });
    }
    /// Replace `span` with `candidate` and put the editor's cursor after it.
    fn complete(
        &mut self,
        ui: &egui::Ui,
        editor_id: egui::Id,
        span: std::ops::Range<usize>,
        candidate: &str,
    ) {
        let document = &mut self.database.document;
        let position = document.sql[..span.start].chars().count() + candidate.chars().count();
        document.sql.replace_range(span, candidate);
        document.sql_changed();
        document.tools.selection = position..position;
        document.tools.complete = false;
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), editor_id) {
            let cursor = egui::text::CCursor::new(position);
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
            state.store(ui.ctx(), editor_id);
            ui.memory_mut(|m| m.request_focus(editor_id));
        }
    }
}
/// Tint the line that holds the caret of the focused editor.
fn highlight_caret_line(ui: &egui::Ui, output: &egui::text_edit::TextEditOutput) {
    let Some(cursor) = output.cursor_range.filter(|_| output.response.has_focus()) else {
        return;
    };
    let caret = output.galley.pos_from_cursor(cursor.primary);
    let rect = output.response.rect;
    let top = output.galley_pos.y + caret.top();
    let line = egui::Rect::from_x_y_ranges(rect.x_range(), top..=top + caret.height());
    let color = crate::appearance::Tokens::of(ui.ctx()).primary;
    ui.painter()
        .with_clip_rect(rect.intersect(ui.clip_rect()))
        .rect_filled(line, 0.0, color.gamma_multiply(0.06));
}
