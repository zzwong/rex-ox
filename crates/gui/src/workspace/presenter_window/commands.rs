//! Shortcuts in a presenter may only use addresses from that surface.

use std::collections::HashMap;

use gpui_kit::{AnyElement, Context, KeyDownEvent, Modifiers, Window, div, prelude::*};
use rex_core::session::create::Direction;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{Presenter, PresenterWindow, ResolvedScope, SurfaceKey, SurfaceTarget, Token, Workspace};
use crate::{
    find::FindDirection,
    hints::{KeyHints, next_key_rows_in},
    keybind::{KeyPress, PressBinding},
    keys,
    server_keymap::{KeyState, Outcome},
    workspace::{
        Command, Ordered,
        image_paste::PasteContent,
        pane_focus::{FocusCall, FocusCompletion, FocusView, command_direction},
        terminal_keys,
    },
};

#[derive(Default)]
pub(super) struct Shortcuts {
    keymap: KeyState,
    generation: u64,
    pub(super) hints: Option<KeyHints>,
    repeat: Option<(u32, Repeat)>,
    pane_keys: HashMap<u32, PanePress>,
}

enum Repeat {
    Command(Command),
    Block,
}

enum Shortcut {
    Pane,
    App(PressBinding),
    Block { action: String, args: Option<Value> },
}

enum PanePress {
    Scoped,
    Ordinary(Modifiers),
}

impl Shortcuts {
    pub(super) fn clear(&mut self) {
        self.hints = None;
        self.keymap.pending.clear();
        self.keymap.clear_repeat();
        self.repeat = None;
    }

    pub(super) fn release(&mut self, code: u32) {
        self.pane_keys.remove(&code);
        self.repeat.take_if(|(pressed, _)| *pressed == code);
    }

    pub(super) fn pane_press(&mut self, code: u32, event: &KeyDownEvent) {
        self.pane_keys.entry(code).or_insert(PanePress::Ordinary(event.keystroke.modifiers));
    }

    fn held(&self, ws: &Workspace, code: Option<u32>, mods: Modifiers) -> Option<Shortcut> {
        if let Some(press) = code.and_then(|code| self.pane_keys.get(&code)) {
            // Only an unchanged, locally pressed ordinary key can finish a pending sequence.
            if matches!(press, PanePress::Ordinary(original) if *original == mods) && !self.keymap.pending.is_empty() {
                return None;
            }
            return Some(Shortcut::Pane);
        }
        let pressed = self.repeat.as_ref().filter(|(pressed, _)| Some(*pressed) == code);
        Some(match pressed {
            Some((_, Repeat::Command(cmd))) => Shortcut::App(PressBinding::Command(cmd.clone())),
            Some((_, Repeat::Block))
                if let Some(map) = &ws.server_keymap
                    && let Outcome::Run { action, args, .. } = map.held(&self.keymap, |_| false) =>
            {
                Shortcut::Block { action, args }
            }
            _ => Shortcut::App(PressBinding::Reserved),
        })
    }

    pub(super) fn sync_keymap(&mut self, ws: &Workspace) {
        if self.generation != ws.presenter_windows.keymap_generation {
            self.generation = ws.presenter_windows.keymap_generation;
            self.clear();
        }
    }

    fn show_hints(&mut self, ws: &Workspace, token: Token) {
        let Some(map) = &ws.server_keymap else { return };
        let Some(scope) = ws.presenters.scope(token) else { return };
        let active = ws.presenters.is_active();
        let keys = next_key_rows_in(map, &self.keymap, &ws.actions, |binding| {
            if map.block_actions.contains(&binding.action) {
                return active;
            }
            let cmd = if binding.local {
                crate::keybind::command(&binding.action)
            } else {
                ws.actions.command(&binding.action, binding.args.as_ref())
            };
            match cmd {
                Some(Command::ShowKeyHints) => true,
                Some(Command::RestoreTabWindow(tab)) => restores_scope(scope, tab.as_deref()),
                _ if !active => false,
                Some(Command::OpenPalette) => ws.waiting_surface() == Some(SurfaceKey::Presenter(token)),
                Some(Command::Zoom | Command::CloseCurrentTab | Command::CloseSession) => {
                    matches!(scope, super::Scope::Tab(_))
                }
                Some(cmd) => layer_command_allowed(&cmd),
                None => false,
            }
        });
        let typed = self.keymap.pending.iter().map(|press| press.hint()).collect();
        self.hints = Some(KeyHints { at: std::time::Instant::now(), typed, keys });
    }

    fn resolve(&mut self, ws: &Workspace, ev: &KeyDownEvent, pane: Option<Token>) -> Shortcut {
        self.sync_keymap(ws);
        let code = terminal_keys::down_code();
        if ev.is_held
            && let Some(held) = self.held(ws, code, ev.keystroke.modifiers)
        {
            return held;
        }
        self.repeat = None;
        let physical = keys::current_physical();
        let Some(press) = KeyPress::new(&ev.keystroke, physical) else {
            return Shortcut::App(PressBinding::Unbound);
        };
        let typed = self.keymap.pending.clone();
        // Even a binding that the presenter won't run must not leak to the PTY.
        let outcome = ws.server_keymap.as_ref().map(|map| {
            let scoped = !ev.is_held
                && ws.matches_focused_block(map, ev, physical, || {
                    let token = pane?;
                    ws.named_directional_block(SurfaceKey::Presenter(token)).or_else(|| ws.presenter_input_block(token))
                });
            map.resolve_with_scope(&mut self.keymap, &press, scoped, |name| ws.actions.performs(name))
        });
        let binding = match outcome {
            Some(Outcome::Run { action, .. }) if action == crate::hints::SHOW_KEY_HINTS => {
                if !ev.is_held
                    && let Some(token) = pane
                {
                    self.keymap.pending = typed;
                    self.show_hints(ws, token);
                }
                return Shortcut::App(PressBinding::Reserved);
            }
            Some(Outcome::Scoped) => {
                if let Some(code) = code {
                    self.pane_keys.insert(code, PanePress::Scoped);
                }
                return Shortcut::Pane;
            }
            Some(Outcome::Run { action, args, .. }) => {
                if let Some(cmd) = ws.actions.command(&action, args.as_ref()) {
                    PressBinding::Command(cmd)
                } else if !ev.is_held
                    && ws.server_keymap.as_ref().is_some_and(|map| map.block_actions.contains(&action))
                {
                    return Shortcut::Block { action, args };
                } else {
                    PressBinding::Reserved
                }
            }
            Some(Outcome::Pass) | None => ws.keys.lookup_press(&press),
            _ => PressBinding::Reserved,
        };
        if let PressBinding::Command(cmd) = &binding
            && crate::commands::repeats(cmd)
        {
            self.repeat = code.map(|code| (code, Repeat::Command(cmd.clone())));
        }
        Shortcut::App(binding)
    }
}

pub(super) struct PendingFocus {
    connection: u64,
    revision: watch::Receiver<Option<FocusView>>,
}

impl PendingFocus {
    pub(super) fn waits_for_view(&self, ws: &Workspace) -> bool {
        self.connection == ws.accepted_epoch()
            && match *self.revision.borrow() {
                Some(FocusView::Confirmed(at) | FocusView::Unanswered(at)) => ws.view_floor() < at,
                None => self.revision.has_changed().is_ok(),
            }
    }
}

impl PresenterWindow {
    /// A recognized shortcut is consumed even if it is disallowed or its target disappeared.
    pub(super) fn shortcut(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(owner) = self.owner.upgrade() else { return true };
        let key = SurfaceKey::Presenter(self.token);
        let mut restore = false;
        let dismissed = !ev.is_held
            && !crate::workspace::keyboard::is_modifier(&ev.keystroke.key)
            && self.shortcuts.hints.take().is_some();
        let used = owner.update(cx, |ws, cx| {
            // A menu key must not start a sequence that outlives the menu.
            if ws.surface_for(key).is_some_and(|surface| surface.menu.is_some())
                && ws.with_surface_in(key, window, |ws, window| ws.context_menu_key(ev, window, cx)).unwrap_or(true)
            {
                self.shortcuts.clear();
                return true;
            }
            let pane = self.focus.is_focused(window).then_some(self.token);
            let binding = match self.shortcuts.resolve(ws, ev, pane) {
                Shortcut::Pane => return false,
                Shortcut::App(binding) => binding,
                Shortcut::Block { action, args } => {
                    ws.with_surface_in(key, window, |ws, window| {
                        if ws.run_pane_shortcut(&action, args.as_ref(), ev.is_held, window, cx) && !ev.is_held {
                            self.last_pane_key = None;
                            self.shortcuts.repeat = terminal_keys::down_code().map(|code| (code, Repeat::Block));
                        }
                    });
                    return true;
                }
            };
            if binding == PressBinding::Command(Command::OpenPalette) && ws.waiting_surface() == Some(key) {
                if !ev.is_held {
                    ws.with_surface_in(key, window, |ws, window| {
                        ws.with_question_palette(cx, |ws, cx| ws.open_waiting_question(window, cx));
                    });
                }
                return true;
            }
            if let PressBinding::Command(Command::RestoreTabWindow(tab)) = &binding {
                restore = ws.presenters.scope(self.token).is_some_and(|scope| restores_scope(scope, tab.as_deref()));
                return true;
            }
            let allow_image = matches!(binding, PressBinding::Command(Command::Paste))
                && ws.paste_key_intent(KeyPress::new(&ev.keystroke, keys::current_physical()).as_ref())
                    == crate::workspace::SwitchIntent::Chosen;
            ws.with_surface_in(key, window, |ws, window| {
                if !ws.surface.focus.is_focused(window) {
                    return ws.presenter_editor_key(binding, ev, window, cx);
                }
                match binding {
                    PressBinding::Command(cmd) => {
                        ws.presenter_command(self.token, cmd, None, allow_image, Some(window), cx)
                    }
                    PressBinding::Reserved => {}
                    PressBinding::Unbound => return ws.pane_menu_shortcut(ev, window, cx),
                }
                true
            })
            .unwrap_or(true)
        });
        if restore {
            self.restore(window, cx);
        } else if used || dismissed {
            cx.notify();
        }
        used
    }
}

fn restores_scope(scope: &super::Scope, tab: Option<&str>) -> bool {
    match scope {
        super::Scope::Tab(id) => tab.is_none_or(|tab| tab == id),
        super::Scope::Layer { .. } => tab.is_none(),
    }
}

fn layer_command_allowed(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::Paste
            | Command::Copy
            | Command::CopyPaneId
            | Command::SelectAll
            | Command::Find
            | Command::FindNext(_)
            | Command::ScrollPage(_)
            | Command::ScrollEdge(_)
            | Command::ScrollLines(_)
            | Command::ScrollPages(_)
            | Command::PromptJump(_)
            | Command::ClearTerminal
            | Command::ResetTerminal
            | Command::RenamePane
            | Command::ClosePane
            | Command::SplitRight
            | Command::SplitDown
            | Command::Focus(_)
            | Command::FocusNoWrap(_)
            | Command::FloatPane
            | Command::MinimizePane
    )
}

impl Workspace {
    pub(crate) fn pane_window_menu_command(
        &mut self,
        token: Token,
        block: &str,
        cmd: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_layer_stage()
            && let Some(target) = self.surface_target(Presenter::Window(token), block)
        {
            self.presenter_command(token, cmd, Some(target), true, Some(window), cx);
        }
    }

    pub(crate) fn scroll_to_bottom_on(&mut self, block: &str, window: &mut Window, cx: &mut Context<Self>) {
        let cmd = Command::ScrollEdge(false);
        match self.surface.key {
            SurfaceKey::Main => {
                // A newly admitted layout can hide the pane before the next paint.
                if self.surface_presents(Presenter::Main, block) {
                    self.command_on(block, cmd, window, cx);
                }
            }
            SurfaceKey::Presenter(token) => {
                // An absent target would fall back to the presenter's focused pane.
                let Some(target) = self.presented_block_target(Presenter::Window(token), block) else { return };
                self.presenter_command(token, cmd, Some(target), false, Some(window), cx);
                self.redraw_entered_stage(cx);
            }
        }
    }

    fn presenter_command(
        &mut self,
        token: Token,
        cmd: Command,
        target: Option<SurfaceTarget>,
        allow_image: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let direction = command_direction(&cmd);
        if matches!(cmd, Command::Focus(_) | Command::FocusNoWrap(_)) && direction.is_none() {
            return;
        }
        let surface = SurfaceKey::Presenter(token);
        if cmd == Command::Paste {
            if self.refuse_during_directional_hold(surface, crate::workspace::directional_hold::PASTE_NOT_SENT, cx) {
                cx.notify();
                return;
            }
        } else {
            self.end_directional_hold(surface);
        }
        if cmd == Command::Paste && target.is_none() && self.reject_unpainted_presenter_input(token, cx) {
            return;
        }
        let hold_pending = direction.is_some() && self.directional_hold_pending(surface, cx);
        let view = self.snapshot();
        let Some(scope) = self.presenters.scope(token).and_then(|scope| scope.resolve_in(view)) else { return };
        let (tab, loan) = match scope {
            ResolvedScope::Tab(tab) => (tab, None),
            ResolvedScope::Layer { tab, layer, layout } => {
                if !layer_command_allowed(&cmd) {
                    return;
                }
                (tab, Some((layer, layout)))
            }
        };
        match cmd {
            Command::CloseCurrentTab | Command::CloseSession => {
                let Some(connection) = self.presented_close_connection(token, tab) else { return };
                let (session, tab) = (self.shown_id().to_owned(), tab.to_owned());
                if cmd == Command::CloseSession {
                    self.close_session_from_presenter(session, tab, connection);
                } else {
                    self.queue_presented_tab_close(&session, &tab, connection);
                }
                cx.notify();
                return;
            }
            _ => {}
        }
        let target = if loan.is_some() && matches!(cmd, Command::Focus(_) | Command::FocusNoWrap(_)) {
            // Relative focus starts at Rex's focus, not at a previous local click.
            if self.presenter_windows.pending_focus.get(&token).is_some_and(|focus| focus.waits_for_view(self)) {
                return;
            }
            // Until the last move settles, Rex's focus is its origin too, so another request would repeat it.
            if hold_pending {
                return;
            }
            let block = view.window(tab).and_then(|tab| tab.focused_block_id());
            block
                .filter(|block| self.server_stage_focus_matches(tab, block))
                .and_then(|block| self.presented_block_target(Presenter::Window(token), block))
        } else {
            target.or_else(|| self.presenter_command_target(token))
        };
        let Some(target) = target else { return };
        let block = target.block.as_str();
        let session = target.session.as_str();
        if !target.is_current(self) {
            return;
        }
        match cmd {
            Command::Paste => self.paste_on_surface(target, PasteContent::Clipboard { allow_image }, cx),
            Command::CopyPaneId => return self.copy_block_id(target.block, cx),
            Command::Copy => {
                if let Some(text) = self.terminals.get(block).and_then(|t| t.pane.selection_text()) {
                    super::super::clipboard::write_explicit_clipboard(text.clone(), cx);
                    cx.write_to_primary(gpui_kit::ClipboardItem::new_string(text));
                }
            }
            Command::SelectAll => {
                if let Some(mut t) = self.terminals.present(block)
                    && t.select_all()
                {
                    t.refresh();
                }
            }
            Command::Find | Command::FindNext(_) => {
                if let Command::FindNext(next) = cmd
                    && self.active_find().is_some_and(|f| f.block == block)
                {
                    self.find_step(FindDirection::from_next(next), cx);
                } else if let Some(window) = window {
                    self.open_pane_find(block.to_owned(), None, window, cx);
                }
            }
            Command::ScrollPage(_)
            | Command::ScrollEdge(_)
            | Command::ScrollLines(_)
            | Command::ScrollPages(_)
            | Command::PromptJump(_) => {
                self.reset_pane_scroll(block);
                let Some(mut term) = self.terminals.present(block) else { return };
                term.clear_fraction();
                match cmd {
                    Command::ScrollPage(up) => term.scroll_page(up),
                    Command::ScrollEdge(top) => term.scroll_edge(top),
                    Command::ScrollLines(count) => term.scroll_rows(count as isize),
                    Command::ScrollPages(thousandths) => term.scroll_pages(thousandths),
                    _ => {
                        term.jump_prompt(matches!(cmd, Command::PromptJump(true)));
                    }
                }
                term.refresh();
            }
            Command::RenamePane => {
                if let Some(window) = window {
                    self.start_rename(crate::rename::Target::Pane(block.into()), window, cx);
                }
            }
            Command::ClosePane => {
                if self.is_layer_stage() {
                    self.queue_pane_window_close(target);
                } else {
                    self.queue_presenter_pane_close(target.connection, block);
                }
            }
            Command::ClearTerminal | Command::ResetTerminal => {
                match self.terminal_method(cmd == Command::ClearTerminal, block) {
                    Ok(method) => {
                        let Some(mut term) = self.terminals.present(block) else { return };
                        term.clear_selection();
                        self.presenter_mutation(
                            token,
                            &target,
                            "block.method",
                            json!({
                                "session_id": session, "block_id": block, "method": method, "args": {},
                            }),
                            false,
                        );
                    }
                    Err(why) => self.pane_window_notice(token, why, false),
                }
            }
            Command::SplitRight | Command::SplitDown => {
                let vertical = cmd == Command::SplitDown;
                if self.can_split_block(block, vertical) {
                    self.queue_presenter_split(
                        &target,
                        if vertical { Direction::Vertical } else { Direction::Horizontal },
                        token,
                    );
                }
            }
            Command::Zoom => self.presenter_mutation(
                token,
                &target,
                "session.zoom_block",
                json!({
                    "session_id": session, "block_id": block,
                }),
                true,
            ),
            Command::FloatPane => {
                if loan.is_some() || self.floating_layer_id(block).is_some() {
                    if let Some(anchor) = self
                        .tiled_anchor(block)
                        .filter(|anchor| loan.is_some() || self.surface_presents(Presenter::Window(token), anchor))
                    {
                        self.queue_presenter_dock(token, &target, anchor);
                    }
                } else {
                    self.presenter_mutation(
                        token,
                        &target,
                        "session.float_block",
                        json!({
                            "session_id": session, "block_id": block, "bounds": super::super::float_tab::FLOAT_BOUNDS,
                        }),
                        true,
                    );
                }
            }
            Command::MinimizePane => {
                if loan.is_some() {
                    self.queue_pane_window_minimize(token, &target);
                } else if let Some(layer) = self.floating_layer_id(block) {
                    self.presenter_mutation(
                        token,
                        &target,
                        "session.set_layer_state",
                        json!({
                            "session_id": session, "layer_id": layer, "state": "minimized",
                        }),
                        true,
                    );
                }
            }
            Command::Focus(_) | Command::FocusNoWrap(_) => {
                let Some((direction, wrap)) = direction else { return };
                if self.announced_after(session, self.view_floor()) {
                    return;
                }
                let Some(tab) = view.window(tab) else { return };
                let recent = self.presenters.recent_panes(token);
                if let Some(next) = self.directional_pane(tab, block, direction, wrap, &recent).map(str::to_owned) {
                    self.focus_directional_presented_pane(&next);
                }
            }
            // Mode changes and unreviewed commands, including synthetic Send Key, never run here.
            _ => return,
        }
        cx.notify();
    }

    pub(in crate::workspace) fn perform_on_presented_pane(
        &mut self,
        cmd: &Command,
        block: &str,
        cx: &mut Context<Self>,
    ) -> Option<Result<(), crate::remote::Refusal>> {
        let view = self.snapshot();
        let tab = view.window_of(block)?.id()?;
        let loan = self.lent_pane_presenter(block);
        let token = loan.or_else(|| self.presented_tab(tab))?;
        let refused = |message| Some(Err(crate::remote::Refusal::new(crate::remote::Code::Refused, message)));
        if !matches!(
            cmd,
            Command::ClosePane
                | Command::SplitRight
                | Command::SplitDown
                | Command::Zoom
                | Command::FloatPane
                | Command::MinimizePane
                | Command::SelectAll
                | Command::ScrollPage(_)
                | Command::ScrollEdge(_)
                | Command::ScrollLines(_)
                | Command::ScrollPages(_)
                | Command::PromptJump(_)
        ) || (loan.is_some() && !layer_command_allowed(cmd))
        {
            return refused(if loan.is_some() {
                "That command isn’t available in the pane window. Restore the pane to the main window first."
            } else {
                "That command isn’t available in the tab window. Restore the tab to the main window first."
            });
        }
        let Some(target) = self.surface_target(Presenter::Window(token), block) else {
            return refused("That pane isn’t available in its window.");
        };
        if self
            .with_surface(SurfaceKey::Presenter(token), |ws| {
                ws.presenter_command(token, cmd.clone(), Some(target), false, None, cx);
                ws.redraw_entered_stage(cx);
            })
            .is_some()
        {
            Some(Ok(()))
        } else {
            refused("The tab window closed before it could act.")
        }
    }

    fn presenter_editor_key(
        &mut self,
        binding: PressBinding,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.stage_rename().is_some() && ev.keystroke.key == "escape" {
            self.finish_rename(false, window, cx);
            return true;
        }
        if self.surface.find.is_some() {
            if let PressBinding::Command(Command::FindNext(next)) = binding {
                self.find_step(FindDirection::from_next(next), cx);
                return true;
            }
            if matches!(binding, PressBinding::Unbound | PressBinding::Command(Command::Paste))
                && (matches!(ev.keystroke.key.as_str(), "escape" | "up" | "down")
                    || binding == PressBinding::Command(Command::Paste))
            {
                self.find_key(ev, window, cx);
                return true;
            }
        }
        !matches!(
            binding,
            PressBinding::Unbound | PressBinding::Command(Command::Copy | Command::Paste | Command::SelectAll)
        )
    }

    pub(crate) fn finish_presenter_rename(&mut self, block: &str, label: &str, scope: &crate::rename::RenameScope) {
        let SurfaceKey::Presenter(token) = self.surface.key else { return };
        if !matches!(scope, crate::rename::RenameScope::Presenter(Some(scope)) if scope.is_current(self)) {
            return;
        }
        let Some(target) = self.surface_target(Presenter::Window(token), block) else { return };
        self.presenter_mutation(
            token,
            &target,
            "session.set_block_label",
            json!({
                "session_id": target.session, "block_id": block, "label": label,
            }),
            false,
        );
    }

    pub(super) fn presenter_overlays(
        &mut self,
        window: &mut Window,
        typing: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = self.theme.clone();
        let stage = self.surface.stage_area;
        // Overlays are positioned relative to the stage below the presenter title strip.
        use gpui_kit::{point, px, size};
        let insets = crate::stage::pane_area_insets(self.settings.toolbar_layout, self.settings.pane_style);
        let origin = stage.origin - point(px(insets.left), px(insets.top));
        let viewport =
            size(stage.size.width + px(insets.left + insets.right), stage.size.height + px(insets.top + insets.bottom));
        let mut animating = false;
        let needs_selection = match &self.surface.presenter_pane_focus {
            Some(focus) => focus.needs_reselection,
            None => self.is_layer_stage() && self.surface.initial_layer_pane.is_none(),
        };
        let reselect = needs_selection.then(|| {
            div()
                .absolute()
                .bottom(px(8.))
                .left(px(8.))
                .p(px(6.))
                .rounded(px(4.))
                .bg(crate::theme::color(theme.raised))
                .child("Select a pane to resume typing.")
                .into_any_element()
        });
        let now = std::time::Instant::now();
        // The overlay fields need a surface that matches the component theme's contrast ink.
        let interface = self.high_contrast.then(|| self.interface_theme());
        let overlay_theme = interface.as_ref().unwrap_or(&theme);
        let menu = self.context_menu_overlay(overlay_theme, origin, viewport, now, &mut animating, cx);
        let notice = self.pane_window_notice_overlay(window, cx);
        let mut overlays: Vec<_> = self
            .pane_rename_overlay(overlay_theme, origin, viewport, cx)
            .into_iter()
            .chain(self.find_overlay(overlay_theme, origin, now, &mut animating, viewport, window, cx))
            .chain(reselect)
            .chain(notice)
            .chain(menu)
            .collect();
        if self.has_waiting_question() || self.surface.question_card.is_some() || self.surface.question_pause.is_some()
        {
            self.with_question_palette(cx, |ws, cx| {
                ws.settle_surface_question(typing, window, cx);
                if ws.has_script_question_card() {
                    overlays.extend(ws.palette_overlay_in(overlay_theme, now, &mut animating, viewport, window, cx));
                } else if let Some(chip) = ws.question_chip(overlay_theme, viewport.width.as_f32(), window, cx) {
                    overlays.push(chip.absolute().top(px(8.)).right(px(8.)).into_any_element());
                }
            });
        }
        if animating {
            window.request_animation_frame();
        }
        overlays
    }

    pub(super) fn pane_window_notice_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::theme::color;
        use gpui_kit::{InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px};

        let text = self.surface.pane_window_notice?;
        let key = self.surface.key;
        let inset = px(8.0);
        let max_height =
            (crate::chrome::content_frame(window).size.height - px(crate::chrome::TITLE_H) - inset).max(px(0.0));
        let text_height = (max_height - 2.0 * (inset + px(1.0))).max(px(0.0));
        Some(
            crate::bounds::watching(
                div()
                    .absolute()
                    .top(inset)
                    .left(inset)
                    .right(inset)
                    .max_h(max_height)
                    .occlude()
                    .flex()
                    .items_center()
                    .when(max_height < px(80.0), |d| d.items_start())
                    .gap(inset)
                    .p(inset)
                    .border_1()
                    .border_color(color(self.theme.danger))
                    .rounded(px(6.))
                    .bg(color(self.theme.raised))
                    .text_color(color(self.theme.text))
                    .child(div().flex_1().min_w_0().max_h(text_height).overflow_hidden().child(text))
                    .child(crate::bounds::watching(
                        div()
                            .id("pane-window-notice-dismiss")
                            .debug_selector(|| "pane-window-notice-dismiss".into())
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .child("Dismiss")
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                ws.with_surface(key, |ws| ws.surface.pane_window_notice = None);
                                cx.notify();
                            })),
                        "pane-window-notice-dismiss",
                    )),
                "pane-window-notice",
            )
            .into_any_element(),
        )
    }

    pub(in crate::workspace) fn presenter_command_target(&self, token: Token) -> Option<SurfaceTarget> {
        let block = self.presenter_input_block(token)?;
        self.surface_target(Presenter::Window(token), block)
    }

    pub(in crate::workspace) fn expect_tab_window_focus(
        &mut self,
        token: Token,
        target: &SurfaceTarget,
    ) -> FocusCompletion {
        let (reply, revision) = watch::channel(None);
        self.presenter_windows.pending_focus.insert(token, PendingFocus { connection: target.connection, revision });
        FocusCompletion {
            reply,
            from_revision: self.view_floor(),
            may_focus: None,
            tab_pick: None,
            read: Some((self.incarnation(), target.connection, target.session.clone())),
            _ordered_until_view: None,
            failure_notice: None,
            surface: None,
            directional: false,
            hold: None,
        }
    }

    pub(super) fn presenter_mutation(
        &mut self,
        token: Token,
        target: &SurfaceTarget,
        method: &'static str,
        payload: Value,
        changes_focus: bool,
    ) {
        if self.is_layer_stage() && self.announced_after(&target.session, self.view_floor()) {
            return;
        }
        let Some(tx) = self.ordered_tx.clone() else { return };
        let completed = changes_focus.then(|| self.expect_tab_window_focus(token, target));
        let (sent, _) = tokio::sync::oneshot::channel();
        let _ = tx.send(Ordered::Focus {
            connection: target.connection,
            call: FocusCall::mutation(method, payload),
            sent,
            completed,
            ignore_missing: false,
            error_notice: Some("Rex couldn’t confirm the command. Check the tab before trying again."),
        });
    }
}
