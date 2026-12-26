//! Discover the actions Rex publishes for the pane, without treating every method as a command.

use super::*;
use crate::command_menu::{Operation, PaneCommand, PanePage};
use rex_core::{
    block_actions,
    session::create::{Creation, Direction, NewLayer, NewSplit, Side},
};

fn opening_commands(list: &Value) -> Vec<PaneCommand> {
    let mut rows = Vec::new();
    for row in list["creators"].as_array().into_iter().flatten() {
        if !row["availability"].is_null() {
            continue;
        }
        for flavor in row["flavors"].as_array().into_iter().flatten() {
            let Some(id) = flavor["flavor"].as_str() else { continue };
            let schema = &flavor["options_schema"];
            if id == session::SHELL_FLAVOR
                || schema == false
                || schema["required"].as_array().is_some_and(|fields| !fields.is_empty())
                || !flavor["ui"].as_array().is_some_and(|ui| ui.iter().any(|kind| kind == "terminal"))
            {
                continue;
            }
            let title = flavor["title"].as_str().unwrap_or(id).trim();
            if title.is_empty() || !title.chars().all(display_text::safe_character) {
                continue;
            }
            for (command, label) in [
                (Command::NewWindow, "New window"),
                (Command::SplitRight, "Split right"),
                (Command::SplitDown, "Split down"),
                (Command::NewFloat, "New float"),
            ] {
                rows.push(PaneCommand {
                    title: format!("{label}: {title}"),
                    id: id.to_owned(),
                    operation: Operation::Open(command),
                });
            }
        }
    }
    rows
}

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
            rows.push(PaneCommand { title: title.to_owned(), id, operation: Operation::Action(action) });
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
            page.commands.extend(opening_commands(&list));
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
        match command.operation {
            Operation::Open(place) => self.open_flavor(connection, page.block, place, command.id),
            Operation::Action(action) => self.run_pane_action(connection, page.block, command.id, action),
        }
    }

    fn open_flavor(&mut self, connection: u64, block: String, place: Command, flavor: String) {
        if self.split_pending.is_some() || self.shell_creates.pending() || self.navigation.holds_input() {
            self.status = Some("Waiting for Rex layout".into());
            return;
        }
        let layout = json!({"block":{"flavor":flavor}});
        let session = self.attachment.session();
        let Some(window) = self.active_window() else { return };
        match place {
            Command::NewWindow => {
                let mut tab = NewWindow::new(session, layout);
                tab.focus = Some(true);
                self.create_flavor(connection, block, ShellKind::Window, tab);
            }
            Command::NewFloat => {
                let Some(window_id) = window["window_id"].as_str() else { return };
                let layer = NewLayer {
                    session_id: session.to_owned(),
                    window_id: Some(window_id.to_owned()),
                    layout,
                    bounds: floats::DEFAULT_BOUNDS,
                    focus: Some(true),
                };
                self.create_flavor(connection, block, ShellKind::Float, layer);
            }
            Command::SplitRight | Command::SplitDown => {
                let direction = if place == Command::SplitRight { Direction::Horizontal } else { Direction::Vertical };
                if !self.placement.split_fits(window, self.pane_area(), &block, direction) {
                    self.status = Some("No room to split. Enlarge the terminal.".into());
                    return;
                }
                let mut split = NewSplit::new(session, layout, direction, Side::After);
                split.anchor_id = Some(block.clone());
                split.focus = Some(true);
                self.create_flavor(connection, block, ShellKind::Split, split);
            }
            _ => unreachable!(),
        }
    }

    fn create_flavor<T: ShellCreate + 'static>(&mut self, connection: u64, block: String, kind: ShellKind, input: T) {
        let Some(action) = self.prepare_creation(connection, kind.refused()) else { return };
        // The chosen layout is complete. Preparing a shell would replace it with the default flavor.
        let create: Creation<T> = action.with(input);
        let answer = create.request_shell_created();
        self.start_pane_create(connection, block, kind, async move { Ok(answer.await?.revision) });
    }

    fn run_pane_action(&mut self, connection: u64, block: String, id: String, action: block_actions::BlockAction) {
        let Ok(info) = self.attachment.control().info_on_connection(connection) else { return };
        let mut payload = json!({"session_id":self.attachment.session(), "block_id":block});
        // On older servers and forwarded panes an ordered action can block the very keys its field needs.
        let host = self.attachment.view().block(&block).and_then(|b| b.host());
        let method = if info.revision < 70 || self.pane_hosts.label(host).is_some() {
            payload["method"] = action.method.into();
            if let Some(args) = action.args {
                payload["args"] = args;
            }
            "block.method"
        } else {
            payload["action"] = id.into();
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
