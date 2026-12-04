//! Cards for the writes the command-line tool is waiting to run on this
//! database: what would run and who asked, with Approve and Reject. A
//! decision here is recorded in the activity store, where the waiting
//! command (or the app, when it holds the database) picks it up. An approved
//! write runs once, and only as shown.
use super::super::{
    App,
    icons::{self, Icon},
    presentation::{self, Intent},
};
use crate::appearance::Tokens;
use eframe::egui;
use serde_json::Value as Json;
use tursobench_db::activity::Approval;

pub(in crate::app) const APPROVE: &str = "Approve this write";
pub(in crate::app) const REJECT: &str = "Reject this write";
pub(in crate::app) const REOPEN: &str = "Reopen read/write";

enum Click {
    Decide(i64, bool),
    Reopen,
}

/// The parts of a request a person reads before deciding.
struct Shown {
    sql: Option<String>,
    parameters: Option<String>,
    details: Vec<(String, String)>,
}
fn shown(approval: &Approval) -> Shown {
    let request: Json = approval
        .request
        .as_deref()
        .and_then(|r| serde_json::from_str(r).ok())
        .unwrap_or(Json::Null);
    let summary = &request["summary"];
    let text = |v: &Json| match v {
        Json::String(s) => s.clone(),
        other => other.to_string(),
    };
    Shown {
        sql: summary["sql"].as_str().map(str::to_owned),
        parameters: (!summary["parameters"].is_null()).then(|| summary["parameters"].to_string()),
        details: [
            "file",
            "table",
            "map",
            "types",
            "all_or_nothing",
            "destination",
            "problem",
        ]
        .into_iter()
        .filter(|k| !summary[*k].is_null() && summary[*k] != Json::Array(vec![]))
        .map(|k| (k.replace('_', " "), text(&summary[k])))
        .collect(),
    }
}

impl App {
    /// Pending writes on this workspace's database, above the conversation.
    pub(super) fn approval_cards(&mut self, ui: &mut egui::Ui) {
        self.activity.poll();
        let Some(database) = self.history_key() else {
            return;
        };
        // A card goes as soon as its decision is recorded.
        let pending: Vec<_> = self
            .activity
            .pending(&database)
            .into_iter()
            .filter(|a| !matches!(self.activity.decision(a.id), Some(Ok(()))))
            .collect();
        if pending.is_empty() {
            return;
        }
        let writable = self.database.writable;
        let mut clicks = vec![];
        egui::ScrollArea::vertical()
            .id_salt("approval-cards")
            .max_height(ui.available_height() * 0.6)
            .show(ui, |ui| {
                for approval in &pending {
                    let outcome = self.activity.decision(approval.id).cloned();
                    ui.push_id(("approval", approval.id), |ui| {
                        card(ui, approval, writable, outcome.as_ref(), &mut clicks);
                    });
                    ui.add_space(6.0);
                }
            });
        for click in clicks {
            match click {
                Click::Decide(id, approve) => self.activity.decide(id, approve),
                Click::Reopen => self.database.ui.access_dialog = true,
            }
        }
        ui.separator();
    }
}

fn card(
    ui: &mut egui::Ui,
    approval: &Approval,
    writable: bool,
    outcome: Option<&Result<(), String>>,
    clicks: &mut Vec<Click>,
) {
    let tokens = Tokens::of(ui.ctx());
    let shown = shown(approval);
    let pending = presentation::intent_color(ui, Intent::Pending);
    egui::Frame::new()
        .fill(pending.gamma_multiply(0.08))
        .stroke(egui::Stroke::new(1.0, pending.gamma_multiply(0.5)))
        .corner_radius(8)
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                icons::paint(ui.painter(), rect, Icon::Edit, pending);
                ui.add(egui::Label::new(egui::RichText::new(format!("{} asks to {}", approval.caller, approval.command)).strong()).truncate())
                    .on_hover_text(format!(
                        "Request #{} · expires in {} min · approve here or with `tursobench-cli approvals approve {}` in a terminal",
                        approval.id,
                        ((approval.expires_ms - tursobench_db::activity::now_ms()) / 60_000).max(0),
                        approval.id
                    ));
            });
            if let Some(sql) = &shown.sql {
                egui::Frame::new().fill(tokens.raised).corner_radius(6).inner_margin(6.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Label::new(egui::RichText::new(sql).monospace().small()).wrap());
                });
            }
            if let Some(parameters) = &shown.parameters {
                ui.horizontal(|ui| {
                    icons::hint(ui, Icon::Parameters, 14.0, "Parameter values");
                    ui.add(egui::Label::new(egui::RichText::new(parameters).monospace().small()).wrap());
                });
            }
            for (name, value) in &shown.details {
                ui.horizontal(|ui| {
                    ui.weak(name);
                    ui.add(egui::Label::new(egui::RichText::new(value).small()).wrap());
                });
            }
            if !writable {
                ui.horizontal(|ui| {
                    icons::hint(ui, Icon::Lock, 14.0, "This database is open read-only here");
                    ui.add(egui::Label::new(egui::RichText::new("Open read-only: an approved write runs once it is reopened read/write").small().weak()).wrap());
                });
            }
            if let Some(Err(error)) = outcome {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add(presentation::action(ui, "Approve", Intent::Primary)).on_hover_text(APPROVE).clicked() {
                    clicks.push(Click::Decide(approval.id, true));
                }
                if ui.add(presentation::action(ui, "Reject", Intent::Danger)).on_hover_text(REJECT).clicked() {
                    clicks.push(Click::Decide(approval.id, false));
                }
                if !writable && ui.add(presentation::action(ui, "Reopen read/write", Intent::Neutral)).on_hover_text(REOPEN).clicked() {
                    clicks.push(Click::Reopen);
                }
            });
        });
}
