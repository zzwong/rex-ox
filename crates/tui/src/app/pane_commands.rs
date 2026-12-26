//! Discover the actions Rex publishes for the pane, without treating every method as a command.

use super::*;
use crate::command_menu::{PaneCommand, PanePage};
use rex_core::block_actions;

fn commands(list: &Value, creator: &str) -> Vec<PaneCommand> {
    let mut rows = Vec::new();
    let Some(row) = list["creators"].as_array().and_then(|rows| rows.iter().find(|row| row["name"] == creator)) else {
        return rows;
    };
    if !row["availability"].is_null() {
        return rows;
    }
    for method in row["api"]["methods"].as_object().into_iter().flat_map(|m| m.values()) {
        for entry in method["actions"].as_array().into_iter().flatten() {
            let Some(name) = entry["name"].as_str() else { continue };
            if entry["no_palette"] == true || name.is_empty() || name.contains('.') {
                continue;
            }
            let id = format!("{creator}.{name}");
            let Some(action) = block_actions::for_key(list, creator, &id) else { continue };
            let Some(title) = action
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().all(display_text::safe_character))
            else {
                continue;
            };
            rows.push(PaneCommand { title: title.to_owned(), id, action });
        }
    }
    rows.sort_by(|a, b| a.title.cmp(&b.title));
    rows
}

impl App {
    pub(super) fn toggle_pane_commands(&mut self, menu: Menu, mut context: CommandContext, target: InputTarget) {
        if menu.pane.is_some() {
            self.overlay = Some(Overlay::Commands { menu: Menu::default(), context });
            return;
        }
        let Some(connection) = context.connection.filter(|&c| target.connection() == Some(c) && self.accepts(c)) else {
            self.connection_changed();
            return;
        };
        let Some(block) = self.focused_block() else {
            self.status = Some("No focused pane.".into());
            return;
        };
        context.layout_epoch = target.layout_epoch();
        self.pane_command_request += 1;
        let request = self.pane_command_request;
        let menu =
            Menu::for_pane(PanePage { request, block, commands: Vec::new(), empty: " Reading pane commands…" });
        self.overlay = Some(Overlay::Commands { menu, context });
        let read = self.attachment.control().request_on_connection(connection, "block_creator.list", json!({}));
        let tx = self.msg_tx.clone();
        self.tasks.spawn(async move {
            let _ = tx.send(AppMsg::PaneCommands { request, list: read.await.ok() });
        });
    }

    pub(super) fn pane_commands_read(&mut self, request: u64, list: Option<Value>) {
        let Some(Overlay::Commands { menu, .. }) = &mut self.overlay else { return };
        let Some(page) = menu.pane.as_mut().filter(|p| p.request == request) else { return };
        page.empty = " Could not read pane commands.";
        if let Some(list) = list {
            let creator = self.attachment.view().block(&page.block).and_then(|b| b.creator()).unwrap_or_default();
            page.commands = commands(&list, creator);
            page.empty = " No pane commands available.";
        }
        self.dirty = true;
    }

    pub(super) fn invalidate_pane_commands(&mut self) {
        if let Some(Overlay::Commands { menu, .. }) = &mut self.overlay
            && let Some(page) = &mut menu.pane
        {
            page.request = 0;
            page.commands.clear();
            page.empty = " Pane commands changed. Open the menu again.";
            menu.invalidate();
            self.dirty = true;
        }
    }

    pub(super) fn run_pane_command(&mut self, menu: Menu, index: usize, context: CommandContext, target: InputTarget) {
        let Some(page) = menu.pane else { return };
        let Some(connection) = context
            .connection
            .filter(|&c| target.connection() == Some(c) && self.current_input_view() == Some(c) && self.accepts(c))
        else {
            self.connection_changed();
            return;
        };
        if context.layout_epoch != Some(self.display.epoch())
            || context.layout_epoch != target.layout_epoch()
            || self.attachment.shown_has_newer_announcement()
            || self.terminal_input_block().as_ref() != Some(&page.block)
            || self.focused_block().as_ref() != Some(&page.block)
            || self.pane_availability(&page.block).is_some()
        {
            self.status = Some("Pane changed. Open the menu again.".into());
            return;
        }
        let Some(command) = page.commands.into_iter().nth(index) else { return };
        self.run_pane_action(connection, page.block, command);
    }

    fn run_pane_action(&mut self, connection: u64, block: String, command: PaneCommand) {
        let Ok(info) = self.attachment.control().info_on_connection(connection) else { return };
        let mut payload = json!({"session_id":self.attachment.session(), "block_id":block});
        // On older servers and forwarded panes an ordered action can block the very keys its field needs.
        let host = self.attachment.view().block(&block).and_then(|b| b.host());
        let method = if info.revision < 70 || self.pane_hosts.label(host).is_some() {
            payload["method"] = command.action.method.into();
            if let Some(args) = command.action.args {
                payload["args"] = args;
            }
            "block.method"
        } else {
            payload["action"] = command.id.into();
            payload["origin"] = "palette".into();
            "client.action"
        };
        let answer = self.attachment.control().request_on_connection(connection, method, payload);
        let tx = self.msg_tx.clone();
        self.tasks.spawn(async move {
            if let Err(error) = answer.await {
                let status = if control::is_outcome_unknown(&error) {
                    "Pane action not confirmed. Check the pane.".into()
                } else if let Some((_, reason)) = control::rpc_error(&error) {
                    reason.chars().filter(|&c| display_text::safe_character(c)).take(256).collect()
                } else {
                    "Could not run pane action.".into()
                };
                let _ = tx.send(AppMsg::PaneActionFailed { connection, block, status });
            }
        });
    }
}
