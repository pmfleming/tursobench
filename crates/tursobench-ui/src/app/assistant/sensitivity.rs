//! Whether a database's records keep SQL and parameter values. A sensitive
//! database (every database, until the user says otherwise) keeps neither
//! in the command-line history, and the app keeps no parameter values in
//! its query history. Making a database sensitive removes what was kept, so
//! the app says how much first and asks.
use super::super::{
    App,
    icons::{self, Icon},
    presentation::{self, Intent},
};
use eframe::egui;

pub(in crate::app) const KEEP_NONE: &str = "Keep no SQL or parameters";
pub(in crate::app) const KEEP_PARAMETERS: &str = "Keep SQL and parameters";
pub(in crate::app) const REMOVE: &str = "Remove and keep none";

/// The canonical path the activity store keys `path` by.
fn canonical(path: &str) -> String {
    std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .unwrap_or_else(|| path.to_owned())
}

impl App {
    /// Query-history entries of `database` that keep parameter values.
    fn kept_parameters(&self, database: &str) -> usize {
        self.preferences
            .query_history
            .iter()
            .filter(|h| h.parameters.is_some() && canonical(&h.database) == database)
            .count()
    }
    /// Forgets the parameter values kept in query history for `database`.
    pub(in crate::app) fn scrub_history_parameters(&mut self, database: &str) {
        let mut changed = false;
        for entry in &mut self.preferences.query_history {
            if entry.parameters.is_some() && canonical(&entry.database) == database {
                entry.parameters = None;
                changed = true;
            }
        }
        if changed {
            self.store.save(&self.preferences);
        }
    }
    /// Parameter values to keep with a query of `database`, if it is not sensitive.
    pub(in crate::app) fn kept_parameters_for(
        &mut self,
        database: &str,
        parameters: &str,
    ) -> Option<String> {
        let empty = matches!(parameters.trim(), "" | "[]" | "{}");
        (!empty && !self.activity.sensitive(&canonical(database))).then(|| parameters.to_owned())
    }

    /// The Records choice in the database's Agent panel.
    pub(in crate::app) fn sensitivity_ui(&mut self, ui: &mut egui::Ui) {
        let Some(database) = self.history_key() else {
            return;
        };
        self.activity.poll();
        let sensitive = self.activity.sensitive(&database);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.strong("Records");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                icons::hint(
                    ui,
                    Icon::History,
                    16.0,
                    "What the command-line history and the query history keep for this database",
                );
            });
        });
        let mut chosen = None;
        for (on, icon, name, detail) in [
            (
                true,
                Icon::Lock,
                KEEP_NONE,
                "Commands keep only what ran and how it ended; queries keep no parameter values",
            ),
            (
                false,
                Icon::Parameters,
                KEEP_PARAMETERS,
                "Commands keep their SQL, parameter values and arguments, so they can be opened again; queries keep their parameter values",
            ),
        ] {
            ui.horizontal(|ui| {
                if icons::control(ui, icon, name, "", sensitive == on, false)
                    .on_hover_text(detail)
                    .clicked()
                    && sensitive != on
                {
                    chosen = Some(on);
                }
                if ui
                    .add(egui::Label::new(name).sense(egui::Sense::click()))
                    .on_hover_text(detail)
                    .clicked()
                    && sensitive != on
                {
                    chosen = Some(on);
                }
            });
        }
        match chosen {
            Some(false) => self.activity.set_sensitive(&database, false),
            Some(true) => self.database.assistant.confirm_sensitive = true,
            None => {}
        }
    }
    /// The question before kept SQL and parameters are removed, wherever it was asked.
    pub(in crate::app) fn sensitivity_dialog(&mut self, ctx: &egui::Context) {
        if !self.database.assistant.confirm_sensitive {
            return;
        }
        match self.history_key() {
            Some(database) => self.confirm_sensitive(ctx, &database),
            None => self.database.assistant.confirm_sensitive = false,
        }
    }

    /// Asks before removing what a database kept; with nothing kept, just switches.
    fn confirm_sensitive(&mut self, ctx: &egui::Context, database: &str) {
        let Some(store) = self.activity.scrub_counts(database) else {
            return;
        };
        let history = self.kept_parameters(database);
        if store.is_empty() && history == 0 {
            self.activity.set_sensitive(database, true);
            self.database.assistant.confirm_sensitive = false;
            return;
        }
        let mut decided = None;
        let mut open = true;
        presentation::dialog(ctx, "Remove stored SQL and parameters?", &mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.label(format!(
                "Keeping none removes, for this database, {} statement{} and {} set{} of parameter values kept by the command-line history, and the parameter values of {} query history entr{}.",
                store.statements,
                if store.statements == 1 { "" } else { "s" },
                store.parameter_sets,
                if store.parameter_sets == 1 { "" } else { "s" },
                history,
                if history == 1 { "y" } else { "ies" },
            ));
            ui.colored_label(ui.visuals().warn_fg_color, "This cannot be undone.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(presentation::action(ui, REMOVE, Intent::Danger)).clicked() {
                    decided = Some(true);
                }
                if ui.add(presentation::action(ui, "Cancel", Intent::Neutral)).clicked() {
                    decided = Some(false);
                }
            });
        });
        if !open {
            decided = Some(false);
        }
        match decided {
            Some(true) => {
                self.activity.set_sensitive(database, true);
                self.scrub_history_parameters(database);
                self.database.assistant.confirm_sensitive = false;
            }
            Some(false) => {
                self.activity.forget_scrub_counts(database);
                self.database.assistant.confirm_sensitive = false;
            }
            None => {}
        }
    }
}
