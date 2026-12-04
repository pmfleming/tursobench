//! Opt-in assistant captures. The conversation is a seeded visual fixture: no
//! agent runs and nothing leaves the machine.
use super::{App, Smoke};
use crate::app::assistant::Entry;
use crate::assistant_tools::Sharing;
use crate::storage::Provider;
use eframe::egui;
use serde_json::json;
use tursobench_assistant::account::{SignIn, Status};

const SCENES: &[&str] = &[
    "assistant-consent.png",
    "assistant-conversation.png",
    "assistant-without-sidebar.png",
    "assistant-light.png",
    "panels-hidden.png",
    "assistant-settings.png",
    "assistant-privacy.png",
    "assistant-expanded.png",
    "assistant-model-picker.png",
    "tiles-moved.png",
    "tiles-folded.png",
    "assistant-history.png",
    "assistant-history-session.png",
    "assistant-approval.png",
    "assistant-sensitive.png",
];

impl App {
    pub(super) fn smoke_assistant(&mut self, ctx: &egui::Context, smoke: &mut Smoke) -> bool {
        match smoke.stage {
            90 => {
                self.prepare_assistant_scene(ctx, smoke.scene);
                smoke.capture_frames = 0;
                smoke.stage = 91;
            }
            91 => smoke.capture_after(ctx, 20, SCENES[smoke.scene], 92),
            92 if smoke.capture_pending.is_none() => {
                smoke.scene += 1;
                if smoke.scene == SCENES.len() {
                    self.settings.open = false;
                    self.close();
                    smoke.stage = 93;
                } else {
                    smoke.stage = 90;
                }
            }
            93 if self.database.session.is_none() => {
                eprintln!(
                    "ASSISTANT VISUAL SMOKE PASSED: {} scenes; elapsed {:?}",
                    SCENES.len(),
                    smoke.start.elapsed()
                );
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return true;
            }
            _ => {}
        }
        false
    }

    fn prepare_assistant_scene(&mut self, ctx: &egui::Context, scene: usize) {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(1366.0, 768.0)));
        self.preferences.appearance = Some(crate::appearance::Mode::Dark);
        self.preferences.panels.sidebar = true;
        self.set_assistant_shown(true);
        match scene {
            0 => {}
            1 => {
                self.set_assistant_sharing(Sharing::Limited);
                self.seed_assistant_conversation();
            }
            2 => self.preferences.panels.sidebar = false,
            3 => {
                self.preferences.panels.sidebar = false;
                self.preferences.appearance = Some(crate::appearance::Mode::Light);
            }
            4 => {
                self.preferences.panels.sidebar = false;
                self.set_assistant_shown(false);
            }
            5 => {
                for (provider, state, version) in [
                    (Provider::Claude, SignIn::SignedIn, "Claude Code · example"),
                    (Provider::Codex, SignIn::SignedIn, "Codex · example"),
                    (
                        Provider::Antigravity,
                        SignIn::SignedOut,
                        "Antigravity · example",
                    ),
                    (Provider::Copilot, SignIn::Missing, ""),
                ] {
                    self.accounts.rows.entry(provider).or_default().status = Some(Status {
                        state,
                        version: Some(version.into()),
                        ..Default::default()
                    });
                }
                self.open_assistant_settings();
            }
            6 => {
                self.preferences.assistant.provider = Provider::Codex;
                self.open_assistant_privacy();
            }
            7 => {
                self.settings.open = false;
                self.preferences.assistant.provider = Provider::Claude;
                if !self.assistant_expanded() {
                    self.toggle_assistant_expanded();
                }
            }
            9 => {
                // Structure joins the left column; SQL starts a column on the right.
                use crate::app::tiling::{Kind, Target};
                egui::Popup::close_all(ctx);
                self.reset_layout();
                self.move_tile(
                    Kind::Structure,
                    Target::Slot {
                        column: 0,
                        index: 1,
                    },
                );
                self.move_tile(Kind::Sql, Target::NewColumn);
                self.focus_pane(Kind::Data);
            }
            10 => {
                // Any column folds to a line; here the one holding Record.
                self.toggle_column(1);
            }
            11 => {
                egui::Popup::close_all(ctx);
                self.reset_layout();
                self.seed_history();
                self.database.assistant.history.open = true;
                self.database.assistant.history.session = None;
            }
            12 => {
                let newest = self.history_sessions().first().map(|s| s.id);
                self.database.assistant.history.session = newest;
            }
            // The capture script asked for a write through the CLI.
            13 => self.database.assistant.history.open = false,
            14 => self.database.assistant.confirm_sensitive = true,
            _ => {
                if self.assistant_expanded() {
                    self.toggle_assistant_expanded();
                }
                self.preferences
                    .assistant
                    .models
                    .insert(Provider::Claude, "opus".into());
                self.preferences
                    .assistant
                    .efforts
                    .insert(Provider::Claude, "high".into());
                self.preferences.assistant.favourite_models.clear();
                self.toggle_favourite_model(Provider::Claude, "opus");
                self.open_model_menu(ctx);
            }
        }
    }

    /// The capture script ran the real CLI on the sample (a sensitive
    /// database, so those rows keep no SQL); this adds a session recorded
    /// after marking it not sensitive, so its SQL shows.
    fn seed_history(&mut self) {
        use tursobench_db::activity::{Caller, NewAction, Outcome, State, Store, process_start};
        let (Some(database), Ok(store)) = (self.history_key(), Store::open_default()) else {
            return;
        };
        let _ = store.set_sensitive(&database, false);
        let pid = std::process::id();
        let caller = Caller {
            key: "capture:codex".into(),
            process: "capture:codex".into(),
            label: "codex".into(),
            pid,
            start: process_start(pid).unwrap_or(0),
            sid: None,
            tty: None,
        };
        let record = |command,
                      sql: Option<&str>,
                      parameters: Option<&str>,
                      arguments: &str,
                      state,
                      outcome: Outcome| {
            let action = NewAction {
                database: &database,
                command,
                sql,
                parameters,
                arguments: Some(arguments),
                ..Default::default()
            };
            if let Ok(id) = store.begin(&action, &caller, false) {
                let _ = store.finish(id, state, &outcome);
            }
        };
        let rows = |rows, ms| Outcome {
            rows: Some(rows),
            elapsed_ms: Some(ms),
            delivery: Some("complete".into()),
            ..Default::default()
        };
        record(
            "tables",
            None,
            None,
            r#"{"kind":["table"]}"#,
            State::Done,
            rows(3, 1),
        );
        record(
            "describe",
            None,
            None,
            r#"{"name":["items"]}"#,
            State::Done,
            Outcome::default(),
        );
        record(
            "query",
            Some(
                "SELECT status, count(*) AS n\nFROM items WHERE project_id = ?\nGROUP BY status ORDER BY n DESC",
            ),
            Some(r#"[{"type":"Integer","value":1}]"#),
            "{}",
            State::Done,
            rows(4, 2),
        );
        record(
            "query",
            Some("UPDATE items SET status = 'pending' WHERE status = 'blocked'"),
            None,
            "{}",
            State::Failed,
            Outcome { error_kind: Some("read_only".into()), error: Some("This statement can change the database; it needs an approved write. `query` only reads.".into()), ..Default::default() },
        );
    }

    fn seed_assistant_conversation(&mut self) {
        const UPDATE: &str =
            "UPDATE items SET status = 'pending'\nWHERE status = 'blocked' AND project_id = 1;";
        let conversation = &mut self.database.assistant;
        let tool = |id: &str, name: &str, input, result: &str| Entry::Tool {
            id: id.into(),
            name: name.into(),
            input,
            result: Some((true, result.into())),
        };
        conversation.entries = vec![
            Entry::User("Which projects have the most blocked items?".into()),
            tool("1", "list_tables", json!({}), r#"{"objects":[...]}"#),
            tool("2", "describe_table", json!({"name": "items"}), "{}"),
            tool(
                "3",
                "run_query",
                json!({"sql": "SELECT p.title, count(*) AS blocked\nFROM items i JOIN projects p ON p.id = i.project_id\nWHERE i.status = 'blocked' GROUP BY p.title ORDER BY blocked DESC"}),
                r#"{"columns":["title","blocked"],"rows":[["Launch",84],["Search",83],["Workbench",83]]}"#,
            ),
            Entry::Reply(
                "**Launch** has the most blocked items (84), then Search and Workbench \
                 (83 each).\n\n```sql\nSELECT p.title, count(*) AS blocked\nFROM items i\n\
                 JOIN projects p ON p.id = i.project_id\nWHERE i.status = 'blocked'\n\
                 GROUP BY p.title\nORDER BY blocked DESC;\n```\n\nThe \
                 `items_project_status` index covers this filter."
                    .into(),
            ),
            Entry::User("Mark Launch's blocked items as pending".into()),
            tool(
                "4",
                "propose_sql",
                json!({"sql": UPDATE}),
                "Opened in a new SQL editor tile.",
            ),
        ];
        self.open_assistant_proposal(UPDATE.into());
        self.database.assistant.entries.push(Entry::Reply(
            "I opened an `UPDATE` in a new SQL editor tile. It has not been run; review it \
             and run it if it looks right."
                .into(),
        ));
    }
}
