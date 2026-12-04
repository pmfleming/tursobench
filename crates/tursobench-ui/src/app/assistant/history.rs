//! The chat's history of what the command-line tool did to this database:
//! sessions newest first, then one session's commands as tool rows. A row's
//! SQL opens with its parameters in a new editor tile without running, as in
//! a live conversation. A sensitive database keeps no SQL, so its rows show
//! only the command and how it ended.
use super::super::{
    App,
    icons::{self, Icon},
    presentation::{self, Intent},
};
use crate::appearance::Tokens;
use eframe::egui;
use tursobench_db::activity::{Action as Record, Session, State};

/// Where the history view is, per workspace conversation.
#[derive(Default)]
pub(in crate::app) struct History {
    pub(in crate::app) open: bool,
    pub(in crate::app) session: Option<i64>,
    /// The workspace path and the canonical path the store keys it by.
    canonical: Option<(String, String)>,
}

/// The name of a row's SQL icon, which opens it unrun.
pub(in crate::app) const OPEN_RECORDED: &str =
    "Open this SQL and its parameters in a new SQL editor tile (not run)";
pub(in crate::app) const SENSITIVE: &str = "Sensitive database: the SQL, parameters and arguments were not kept. Change this in the database's Agent settings.";

pub(super) enum Click {
    Session(i64),
    Back,
    Sql {
        sql: String,
        parameters: Option<String>,
    },
    Copy(String),
}

/// A small lock saying the SQL was not kept, named for screen readers too.
fn lock(ui: &mut egui::Ui) {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
    icons::paint(
        ui.painter(),
        rect,
        Icon::Lock,
        ui.visuals().weak_text_color(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, SENSITIVE));
    response.on_hover_text(SENSITIVE);
}

/// "just now", "5 min ago", "3 h ago", "2 d ago".
fn ago(ms: i64, now: i64) -> String {
    let seconds = (now - ms).max(0) / 1000;
    match seconds {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}
fn when(ms: i64) -> String {
    format!("{} UTC", tursobench_blob::inspect::utc(ms / 1000))
}

/// The icon a command's row shows, as the app's own tools would.
fn command_icon(command: &str) -> Icon {
    match command {
        "query" | "script" | "explain" | "sql check" | "sql split" | "sql params" => Icon::Sql,
        "tables" | "info" | "find" => Icon::Database,
        "describe" | "ddl" | "relationships" => Icon::Structure,
        "rows" | "row" | "refs" => Icon::Data,
        "count" => Icon::Count,
        "profile" => Icon::Profile,
        "check" | "doctor" => Icon::Checks,
        "schema diff" | "migrate" => Icon::Compare,
        "value" => Icon::Contents,
        "export" => Icon::Export,
        "import" | "import preview" => Icon::Import,
        "edit" => Icon::EditCells,
        "checkpoint" | "backup" => Icon::Transfer,
        _ => Icon::Command,
    }
}
fn state_color(ui: &egui::Ui, state: State) -> egui::Color32 {
    let tokens = Tokens::of(ui.ctx());
    match state {
        State::Running => tokens.muted,
        State::Pending => tokens.pending,
        State::Done => tokens.primary,
        State::Failed | State::Rejected | State::Expired | State::Interrupted => {
            ui.visuals().error_fg_color
        }
    }
}
fn state_label(state: State) -> &'static str {
    match state {
        State::Running => "running",
        State::Pending => "waiting for approval",
        State::Done => "done",
        State::Failed => "failed",
        State::Rejected => "rejected",
        State::Expired => "approval expired",
        State::Interrupted => "interrupted",
    }
}
/// The first line of `sql`, shortened.
fn first_line(sql: &str) -> String {
    let line = sql.trim().lines().next().unwrap_or("").trim();
    let mut short: String = line.chars().take(40).collect();
    if short.len() < line.len() || sql.trim().lines().nth(1).is_some() {
        short.push('…');
    }
    short
}
/// A command's arguments as `name value` pairs, when they were kept.
fn arguments(record: &Record) -> String {
    let Some(text) = &record.arguments else {
        return String::new();
    };
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str(text) else {
        return String::new();
    };
    map.iter()
        .filter(|(k, _)| k.as_str() != "sql")
        .flat_map(|(k, v)| {
            v.as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
                .map(move |v| format!("{k} {v}"))
        })
        .collect::<Vec<_>>()
        .join(" · ")
}
/// Rows, changes, completeness, time and error, as one line.
fn outcome(record: &Record) -> String {
    let o = &record.outcome;
    let mut parts = vec![];
    if let Some(rows) = o.rows {
        parts.push(format!("{rows} row{}", if rows == 1 { "" } else { "s" }));
    }
    if let Some(changed) = o.changed.filter(|n| *n > 0) {
        parts.push(format!("{changed} changed"));
    }
    if let Some(delivery) = o.delivery.as_deref().filter(|d| *d != "complete") {
        parts.push(delivery.into());
    }
    if let Some(ms) = o.elapsed_ms {
        parts.push(format!("{ms} ms"));
    }
    match (&o.error, &o.error_kind) {
        (Some(error), _) => parts.push(error.clone()),
        (None, Some(kind)) => parts.push(format!("error: {kind}")),
        _ => {}
    }
    parts.join(" · ")
}

impl App {
    /// The canonical path the activity store keys this workspace's database by,
    /// without caching it.
    #[cfg_attr(test, allow(dead_code))]
    pub(in crate::app) fn history_key(&self) -> Option<String> {
        let path = self.assistant_database()?;
        std::fs::canonicalize(path)
            .ok()?
            .to_str()
            .map(str::to_owned)
    }
    /// This database's sessions as last read, for the captures.
    #[cfg_attr(test, allow(dead_code))]
    pub(in crate::app) fn history_sessions(&mut self) -> Vec<Session> {
        self.history_key()
            .and_then(|database| self.activity.sessions(&database).map(<[Session]>::to_vec))
            .unwrap_or_default()
    }
    /// The canonical path the activity store keys this workspace's database by.
    fn history_database(&mut self) -> Option<String> {
        let path = self.assistant_database()?;
        let history = &mut self.database.assistant.history;
        if history.canonical.as_ref().is_none_or(|(p, _)| *p != path) {
            let canonical = std::fs::canonicalize(&path)
                .ok()
                .and_then(|p| p.to_str().map(str::to_owned))
                .unwrap_or_else(|| path.clone());
            history.canonical = Some((path, canonical));
        }
        history.canonical.as_ref().map(|(_, c)| c.clone())
    }

    /// The history in place of the conversation and its input.
    pub(super) fn assistant_history(&mut self, ui: &mut egui::Ui) {
        self.activity.poll();
        let Some(database) = self.history_database() else {
            icons::empty_state(
                ui,
                Icon::History,
                "Open a database to see what the command-line tool did to it",
            );
            return;
        };
        if let Some(error) = self.activity.error.clone() {
            presentation::notice(
                ui,
                Icon::Warning,
                Intent::Danger,
                &format!("Activity store: {error}"),
            );
        }
        let now = tursobench_db::activity::now_ms();
        let session = self.database.assistant.history.session;
        let clicks = egui::ScrollArea::vertical()
            .id_salt("assistant-history")
            .auto_shrink([false, false])
            .show(ui, |ui| match session {
                None => {
                    let sessions = self.activity.sessions(&database).map(<[Session]>::to_vec);
                    sessions_ui(ui, sessions.as_deref(), now, self.activity.available())
                }
                Some(id) => {
                    let summary = self
                        .activity
                        .sessions(&database)
                        .and_then(|s| s.iter().find(|s| s.id == id).cloned());
                    let records = self.activity.actions(id).map(<[Record]>::to_vec);
                    let sensitive = self.activity.sensitive(&database);
                    session_ui(ui, summary.as_ref(), records.as_deref(), sensitive, now)
                }
            })
            .inner;
        for click in clicks {
            match click {
                Click::Session(id) => self.database.assistant.history.session = Some(id),
                Click::Back => self.database.assistant.history.session = None,
                Click::Sql { sql, parameters } => {
                    self.load_sql_window(sql);
                    if let Some(parameters) = parameters {
                        self.database.document.params = parameters;
                    }
                }
                Click::Copy(text) => ui.ctx().copy_text(text),
            }
        }
    }
}

fn sessions_ui(
    ui: &mut egui::Ui,
    sessions: Option<&[Session]>,
    now: i64,
    available: bool,
) -> Vec<Click> {
    let mut clicks = vec![];
    let Some(sessions) = sessions.filter(|s| !s.is_empty()) else {
        if available && sessions.is_none() {
            ui.spinner();
        } else {
            icons::empty_state(
                ui,
                Icon::History,
                "Nothing yet. Commands that tursobench-cli runs on this database appear here, grouped by the program that ran them",
            );
        }
        return clicks;
    };
    let tokens = Tokens::of(ui.ctx());
    for session in sessions {
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::click());
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!(
                "{} · {} command{} · started {} · last {}",
                session.caller,
                session.actions,
                if session.actions == 1 { "" } else { "s" },
                when(session.started_ms),
                when(session.last_ms)
            ));
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("Session {}", session.caller),
            )
        });
        if response.hovered() {
            ui.painter().rect_filled(rect, 6.0, tokens.raised_hover);
        }
        let inner = rect.shrink2(egui::vec2(6.0, 0.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let (icon, _) = child.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
        icons::paint(child.painter(), icon, Icon::Command, tokens.primary);
        child.add(egui::Label::new(egui::RichText::new(&session.caller).strong()).truncate());
        child.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.weak(ago(session.last_ms, now));
            if session.open > 0 {
                ui.spinner();
            }
            if session.failed > 0 {
                ui.colored_label(ui.visuals().error_fg_color, format!("{}", session.failed))
                    .on_hover_text("Failed, rejected, expired or interrupted");
                icons::hint(
                    ui,
                    Icon::Warning,
                    14.0,
                    "Failed, rejected, expired or interrupted",
                );
            }
            ui.weak(format!("{}", session.actions))
                .on_hover_text("Commands");
        });
        if response.clicked() {
            clicks.push(Click::Session(session.id));
        }
    }
    clicks
}

fn session_ui(
    ui: &mut egui::Ui,
    session: Option<&Session>,
    records: Option<&[Record]>,
    sensitive: bool,
    now: i64,
) -> Vec<Click> {
    let mut clicks = vec![];
    ui.horizontal(|ui| {
        if icons::control(ui, Icon::Back, "Back to sessions", "", false, false).clicked() {
            clicks.push(Click::Back);
        }
        if let Some(session) = session {
            ui.add(egui::Label::new(egui::RichText::new(&session.caller).strong()).truncate())
                .on_hover_text(format!("Started {}", when(session.started_ms)));
            ui.weak(ago(session.last_ms, now));
        }
        if sensitive {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), lock);
        }
    });
    ui.add_space(4.0);
    let Some(records) = records else {
        ui.spinner();
        return clicks;
    };
    for (index, record) in records.iter().enumerate() {
        ui.push_id(("recorded", record.id, index), |ui| {
            record_ui(ui, record, &mut clicks)
        });
        ui.add_space(4.0);
    }
    clicks
}

/// One command, like a live tool call: its icon in the colour of how it
/// ended, a summary, and its SQL, parameters and outcome folded below.
fn record_ui(ui: &mut egui::Ui, record: &Record, clicks: &mut Vec<Click>) {
    let color = state_color(ui, record.state);
    let state = state_label(record.state);
    let sql = record.sql.clone().filter(|s| !s.trim().is_empty());
    let arguments = arguments(record);
    let summary = match &sql {
        Some(sql) => egui::RichText::new(first_line(sql)).monospace().small(),
        None if arguments.is_empty() => egui::RichText::new(&record.command).small(),
        None => egui::RichText::new(format!("{} · {arguments}", record.command)).small(),
    };
    ui.horizontal(|ui| {
        let opens = sql.is_some();
        let sense = if opens {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), sense);
        let shown = if response.hovered() && opens {
            ui.visuals().strong_text_color()
        } else {
            color
        };
        icons::paint(ui.painter(), rect, command_icon(&record.command), shown);
        if opens {
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, OPEN_RECORDED));
            let response = response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!("{OPEN_RECORDED} · {state}"));
            if response.clicked()
                && let Some(sql) = &sql
            {
                clicks.push(Click::Sql {
                    sql: sql.trim().to_owned(),
                    parameters: record.parameters.clone(),
                });
            }
        } else {
            response.on_hover_text(format!("{} · {state}", record.command));
        }
        // Markers come before the summary, which a long statement can fill.
        if matches!(record.state, State::Running | State::Pending) {
            ui.spinner();
        }
        if record.write {
            icons::hint(ui, Icon::Edit, 14.0, "A write");
        }
        if record.attached {
            icons::hint(
                ui,
                Icon::Desktop,
                14.0,
                "Run by this app on its open session",
            );
        }
        if sql.is_none() && record.arguments.is_none() {
            lock(ui);
        }
        egui::CollapsingHeader::new(summary)
            .id_salt("record")
            .default_open(false)
            .show(ui, |ui| details(ui, record, sql.as_deref(), clicks));
    });
}

fn details(ui: &mut egui::Ui, record: &Record, sql: Option<&str>, clicks: &mut Vec<Click>) {
    let tokens = Tokens::of(ui.ctx());
    if let Some(sql) = sql {
        egui::Frame::new()
            .fill(tokens.raised)
            .corner_radius(6)
            .inner_margin(6.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        if icons::control(ui, Icon::Copy, "Copy", "", false, false).clicked() {
                            clicks.push(Click::Copy(sql.to_owned()));
                        }
                        if icons::control(ui, Icon::Sql, OPEN_RECORDED, "", false, false).clicked()
                        {
                            clicks.push(Click::Sql {
                                sql: sql.trim().to_owned(),
                                parameters: record.parameters.clone(),
                            });
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(sql).monospace().small())
                                    .wrap(),
                            );
                        });
                    });
                });
            });
    }
    if let Some(parameters) = &record.parameters {
        ui.horizontal(|ui| {
            icons::hint(ui, Icon::Parameters, 14.0, "Parameter values");
            ui.add(egui::Label::new(egui::RichText::new(parameters).monospace().small()).wrap());
        });
    }
    let line = outcome(record);
    ui.horizontal(|ui| {
        ui.weak(state_label(record.state))
            .on_hover_text(when(record.started_ms));
        if !line.is_empty() {
            ui.add(egui::Label::new(egui::RichText::new(line).small().weak()).wrap());
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_read_as_people_say_them() {
        let now = 10_000_000;
        assert_eq!(super::ago(now - 5_000, now), "just now");
        assert_eq!(super::ago(now - 125_000, now), "2 min ago");
        assert_eq!(super::ago(now - 7_200_000, now), "2 h ago");
        assert_eq!(super::ago(now + 1_000, now), "just now");
    }
}
