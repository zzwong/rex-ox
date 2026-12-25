use std::{collections::HashMap, sync::Arc, time::Instant};

use ghostty_vt::key::KittyKeyFlags;
use gpui_kit::{Context, Modifiers};
use rex_core::{
    input::{DeferredFocusKey, KeyHold, PhysicalKey, QueuedKeyTarget},
    keys::RexKey,
};

use super::{
    Ordered, Workspace, directional_hold::DirectionalPress, group_undo_input::UndoInput, pane_focus::FocusReply,
    presenter_window::surface_target::SurfaceTarget, switching::ReconnectInput,
};
use crate::term::Term;

fn reports_key_releases(term: &Term) -> bool {
    term.pane.terminal().is_some_and(|terminal| {
        terminal.kitty_keyboard_flags().is_ok_and(|flags| flags.contains(KittyKeyFlags::REPORT_EVENTS))
    })
}

pub(super) struct HeldKey {
    input: Option<KeyHold>,
    surface: Option<SurfaceTarget>,
    pub(super) directional_press: Option<DirectionalPress>,
    name: String,
    unshifted: u32,
}

impl HeldKey {
    pub(super) fn repeat(&self, key: &RexKey, prefix: &[String], ordered: bool) -> Option<DeferredFocusKey> {
        let input = self.input.as_ref()?;
        if ordered {
            input.repeat_ordered(key.to_json(), prefix)
        } else {
            input.repeat(key.to_json(), prefix);
            None
        }
    }

    fn release_key(&self, mods: Modifiers) -> RexKey {
        RexKey {
            key: self.name.clone(),
            unshifted: self.unshifted,
            shift: mods.shift,
            ctrl: mods.control,
            alt: mods.alt,
            sup: mods.platform,
            action: "release",
            ..RexKey::default()
        }
    }

    pub(super) fn release_surface(self, ws: &Workspace, mods: Modifiers) {
        if self.surface.as_ref().is_some_and(|target| target.can_release(ws)) {
            let release = self.release_key(mods);
            if let Some(input) = self.input {
                input.release(release.to_json());
            }
        }
    }
}

pub(super) type HeldKeys = HashMap<u32, HeldKey>;

pub(super) enum QuickKey {
    Down(RexKey, Option<PhysicalKey>),
    Up(u32, Modifiers),
}

impl QuickKey {
    fn holds(keys: &[Self], code: u32) -> bool {
        keys.iter()
            .rev()
            .find_map(|event| match event {
                Self::Down(_, Some(key)) if key.code == code => Some(true),
                Self::Up(key, _) if *key == code => Some(false),
                _ => None,
            })
            .unwrap_or(false)
    }
}

impl Workspace {
    pub(super) fn replay_quick_keys(
        &mut self,
        keys: Vec<QuickKey>,
        expected: Option<(String, Option<String>)>,
        cx: &mut Context<Self>,
    ) {
        if expected.is_some_and(|(session, tab)| {
            session != self.shown_id() || tab.is_some_and(|tab| self.main_tab_id() != Some(tab.as_str()))
        }) {
            self.toast_wrapped(
                "The Quick Terminal session or tab changed. Keys typed while opening were discarded.",
                true,
            );
            return;
        }
        let Some(target) = self.main_surface_target(cx) else { return };
        for event in keys {
            match event {
                QuickKey::Down(key, physical) => {
                    self.send_main_surface_key(Some(target.clone()), key, &[], physical, cx)
                }
                QuickKey::Up(code, mods) => self.release_presenter_key_code(code, mods),
            }
        }
    }

    fn terminal_key_connection(&self) -> u64 {
        // A resumed client keeps its attachment even before the workspace handles Back.
        let attached = self.last_direct_epoch();
        self.installed_control().map_or(attached, |ctl| {
            let current = ctl.connection();
            if !ctl.same_client_on_connection(attached, current) {
                return attached;
            }
            // An earlier choice can still be queued on the old socket. Keep the key
            // there so TerminalInput refuses it instead of sending to the old focus.
            let accepted = self.accepted_epoch();
            if current != accepted && (self.focus_order.pending(accepted) || self.pending_pane_focus().is_some()) {
                return accepted;
            }
            current
        })
    }

    pub(super) fn send_forwarded_binding(
        &mut self,
        key: RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        captured: Option<Option<SurfaceTarget>>,
        cx: &mut Context<Self>,
    ) {
        if self.reject_pending_tab_move_input(cx) {
            return;
        }
        let press = self.repeat_press(&key, physical).map(|(id, _)| id);
        // Rex may run a binding on its own focus, so it can't wait behind held keys.
        self.end_directional_hold(super::SurfaceKey::Main);
        if !self.main_stage_requires_address() {
            return self.send_key_with_prefix_ordinary(key, prefix, physical, cx);
        }
        if self.refuse_during_directional_hold(super::SurfaceKey::Main, super::directional_hold::KEYS_NOT_SENT, cx) {
            self.clear_repeat_for_press(press);
            return;
        }
        if self.reject_pending_session_input(cx) {
            return;
        }
        if self.main_window_input_pending() {
            self.clear_repeat_for_press(press);
            return;
        }
        if !self.server_focus_matches_main() {
            return;
        }
        let Some(target) = captured.unwrap_or_else(|| self.main_surface_target(cx)).filter(|t| t.is_current(self))
        else {
            return;
        };
        let block = target.block.clone();
        if self.chosen_pane() != Some(&block) {
            return;
        }
        let Some(connection) = self.forward_connection() else { return };
        let Some((tx, input)) = self.ordered_tx.clone().zip(self.input.as_ref()) else { return };
        let (key, answered) = input.defer_binding_key(connection, self.shown_id(), &block, key.to_json(), prefix);
        let mut focus = self.expect_binding_focus();
        focus.surface = self.is_quick_terminal().then_some(target);
        let _ = tx.send(Ordered::BindingKey { key, answered, focus, press });
        self.prepare_terminal_input(&block, cx);
        self.note_pane_key();
        self.ends.typed(&block, Instant::now());
    }

    pub fn send_key(&mut self, key: rex_core::keys::RexKey, cx: &mut Context<Self>) {
        self.send_key_with_prefix(key, &[], None, cx);
    }

    pub(super) fn send_key_with_prefix(
        &mut self,
        key: rex_core::keys::RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) {
        if self.reject_pending_tab_move_input(cx) {
            return;
        }
        let mut held = std::mem::take(&mut self.surface.held_terminal_keys);
        let taken = self.hold_directional_key(super::SurfaceKey::Main, &mut held, &key, prefix, physical, cx);
        self.surface.held_terminal_keys.extend(held);
        if taken {
            return;
        }
        if !self.main_stage_requires_address() {
            return self.send_key_with_prefix_ordinary(key, prefix, physical, cx);
        }
        self.send_presenter_stage_key(key, prefix, physical, cx);
    }

    fn send_presenter_stage_key(
        &mut self,
        key: RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) {
        let target = self.main_surface_target(cx);
        self.send_main_surface_key(target, key, prefix, physical, cx);
    }

    // A title update need not interrupt typing. While a prompt read is in
    // flight, send only to the still-visible pane by name, never by focus.
    fn can_address_painted_key(&self, block: &str) -> bool {
        self.displayed.refreshing_painted_focus() == Some(block)
            && self.chosen_pane() == Some(block)
            && self.pending_pane_focus().is_none()
            && !self.focus_order.pending(self.accepted_epoch())
            && self.can_address_terminal_key(block)
    }

    fn can_address_terminal_key(&self, block: &str) -> bool {
        !self.is_switching()
            && !self.has_chosen_host_switch()
            && !self.session_input_paused()
            && !self.switch_input_waiting()
            && self.terminals.follows(block)
            && !self.terminals.is_suppressed(block)
            && self.term_error(block).is_none()
            && self.surface_target(self.entered_presenter(), block).is_some()
    }

    fn send_key_with_prefix_ordinary(
        &mut self,
        key: rex_core::keys::RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) {
        let Some(gate) = self.ordered_tx.as_ref().map(|tx| tx.undo_input.clone()) else {
            return self.send_ordinary_key(key, prefix, physical, cx);
        };
        gate.admit(|active| {
            // A temporary view can fence unaddressed input without changing this captured address.
            let active = active.filter(|run| run.guards_input(self));
            let repeat = key.action == "repeat";
            if active.as_ref().is_some_and(|run| !run.owns_input(self)) {
                if !self.reject_pending_session_input(cx) {
                    if !repeat
                        && !self.focus_navigation.in_flight()
                        && let Some(reply) =
                            self.pending_pane_focus().filter(|p| p.block.is_some()).and_then(|p| p.pending_reply())
                    {
                        self.send_key_after_focus_on(
                            self.terminal_key_connection(),
                            key,
                            prefix,
                            physical,
                            Some(reply),
                        );
                        self.note_pane_key();
                    } else {
                        self.reject_refreshing_input(cx);
                    }
                }
                return;
            }
            let press = self.key_repeat.as_ref().and_then(|(press, _)| press.undo.as_ref());
            match (active, press.filter(|_| repeat)) {
                (Some(run), prior) if !repeat || prior.is_some_and(|prior| Arc::ptr_eq(&run, prior)) => {
                    self.queue_undo_key(run, key, prefix, physical, cx);
                }
                (None, Some(run))
                    if run.owns_input(self)
                        && run.can_deliver()
                        && !self.displayed.awaiting_view_paint()
                        && run.origin.as_ref().is_some_and(|origin| self.chosen_pane() == Some(&origin.pane)) =>
                {
                    self.queue_undo_key(run.clone(), key, prefix, physical, cx);
                }
                (None, None) => self.send_ordinary_key(key, prefix, physical, cx),
                // A held repeat cannot begin a new press in another pane or run.
                _ => {}
            }
        });
    }

    /// Whether a queued or relative move has yet to name the pane that input follows.
    pub(super) fn input_pane_unnamed(&self) -> bool {
        self.pending_pane_focus().is_some_and(|focus| focus.block.is_none())
            || self.focus_order.pane_input_pending(self.accepted_epoch())
    }

    /// A paste alone also holds a focus receipt, and a submitted key can still be waiting for its answer.
    pub(super) fn focus_key_waiting(&self) -> bool {
        let connection = self.accepted_epoch();
        self.focus_order.pending(connection)
            && self.input.as_ref().is_some_and(|input| input.focus_keys_pending(connection, self.shown_id()))
    }

    /// Whether a grouped Undo Close holds fresh input for the pane it returns to.
    pub(super) fn undo_guards_input(&self) -> bool {
        self.ordered_tx
            .as_ref()
            .is_some_and(|tx| tx.undo_input.admit(|run| run.is_some_and(|run| run.guards_input(self))))
    }

    /// The pane a fresh key goes to now. None while a relative move, a switch or an unpainted view leaves that open.
    pub(super) fn typing_pane(&self) -> Option<&str> {
        if let Some(click) = &self.local_pane_focus
            && self.handed_off_click(click.pending_reply().as_ref()).is_some()
        {
            return click.block.as_deref();
        }
        let block = self.chosen_pane()?;
        let settled = if self.displayed.awaiting_view_paint() {
            self.can_address_painted_key(block)
        } else {
            !self.session_input_paused() && !self.switch_input_waiting() && !self.input_pane_unnamed()
        };
        settled.then_some(block)
    }

    // Confirmation can precede both the last queued key and the first paint of the chosen pane.
    fn clicked_key_focus(&self, pending: Option<&FocusReply>) -> Option<FocusReply> {
        let choice = self.local_pane_focus.as_ref()?;
        let block = choice.block.as_deref()?;
        if self.ordered_tx.is_none() || self.has_presenter_windows() || !self.can_address_terminal_key(block) {
            return None;
        }
        let revision = *choice.revision.borrow();
        match revision {
            None => pending.cloned(),
            Some(super::FocusView::Confirmed(at)) if !self.announced_after(self.shown_id(), at) => {
                let matches =
                    at > self.view_floor() || choice.confirmed_at(self.snapshot(), self.stage_focused_block());
                matches.then(|| pending.unwrap_or(&choice.revision).clone())
            }
            _ => None,
        }
    }

    /// The clicked pane that a key follows while its view or an earlier focus move is still on its way.
    fn handed_off_click(&self, pending: Option<&FocusReply>) -> Option<FocusReply> {
        let handing_off = if self.displayed.awaiting_view_paint() {
            // A confirmed click gives us an address even if drawing its view takes longer than the notice delay.
            self.displayed.prompt_refresh() || (pending.is_none() && !self.displayed.refresh_stalled())
        } else {
            self.focus_order.pane_input_pending(self.accepted_epoch())
        };
        handing_off.then(|| self.clicked_key_focus(pending)).flatten()
    }

    fn send_ordinary_key(
        &mut self,
        key: RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) {
        let reply = self.local_pane_focus.as_ref().and_then(|focus| focus.pending_reply());
        if key.action == "repeat"
            && self.key_repeat.as_ref().is_some_and(|(held, _)| !held.can_repeat_after(reply.as_ref()))
        {
            return;
        }
        if !self.block_calls.typing_idle()
            && !self.has_presenter_windows()
            && let Some(block) = self.typing_pane().map(str::to_owned)
            && let Some(hold) = self.hold_action_key(&block, &key, prefix, physical)
        {
            if let Some((hold, physical)) = hold.zip(physical) {
                self.hold_terminal_key(physical.code, key, hold);
            }
            return;
        }
        let refreshing = self.displayed.awaiting_view_paint();
        if key.action == "press"
            && prefix.is_empty()
            && let Some(focus) = self.handed_off_click(reply.as_ref())
        {
            self.send_key_after_focus_on(self.accepted_epoch(), key, prefix, physical, Some(focus));
            self.note_pane_key();
            return;
        }
        if refreshing {
            let target = self.main_surface_target(cx);
            self.send_main_surface_key(target, key, prefix, physical, cx);
            return;
        }
        if self.reject_pending_session_input(cx) {
            return;
        }
        if self.has_presenter_windows()
            || (key.action == "repeat"
                && physical
                    .and_then(|key| self.surface.held_terminal_keys.get(&key.code))
                    .is_some_and(|held| held.surface.is_some()))
        {
            let target = self.main_surface_target(cx);
            self.send_main_surface_key(target, key, prefix, physical, cx);
            return;
        }
        if self.switch_input_waiting() {
            self.hold_switch_input(ReconnectInput::Key(key, prefix.to_vec(), physical));
            self.note_pane_key();
            return;
        }
        let connection = self.terminal_key_connection();
        let focus = self.pending_pane_focus();
        let focus_queued = self.focus_order.pending(self.accepted_epoch());
        if self.input_pane_unnamed() {
            self.send_key_after_focus_on(connection, key, prefix, physical, reply);
            self.note_pane_key();
            return;
        }
        let pin = focus.is_some() && focus_queued;
        let Some(block) = self.chosen_pane().filter(|b| self.is_terminal_block(b)).map(str::to_owned) else { return };
        self.prepare_terminal_input(&block, cx);
        if let Some(input) = &self.input {
            if !pin && reply.is_some() && self.ordered_tx.is_some() {
                self.send_key_after_focus_on(connection, key, prefix, physical, reply);
            } else if let Some(mut physical) = physical {
                let code = physical.code;
                if key.action == "repeat"
                    && let Some(held) = self.surface.held_terminal_keys.get(&code)
                {
                    held.repeat(&key, prefix, false);
                } else {
                    physical.pair_release &=
                        key.action == "press" && prefix.is_empty() && self.reports_key_releases(&block);
                    if let Some(hold) = input.physical_key_on_connection(
                        self.shown_id(),
                        (connection, &block),
                        key.to_json(),
                        prefix,
                        physical,
                        pin,
                    ) {
                        self.hold_terminal_key(code, key, hold);
                    }
                }
            } else if pin {
                input.key_to_block_on_connection(connection, self.shown_id(), &block, key.to_json(), prefix);
            } else {
                input.focused_key_on_connection(connection, self.shown_id(), &block, key.to_json(), prefix);
            }
            self.note_pane_key();
            self.ends.typed(&block, Instant::now());
        }
    }

    fn queue_undo_key(
        &mut self,
        run: Arc<UndoInput>,
        key: RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) {
        if self.main_stage_requires_address()
            || self.has_presenter_windows()
            || self.surface.key != super::SurfaceKey::Main
        {
            return;
        }
        if self.session_input_paused() || self.has_chosen_host_switch() || self.switch_input_waiting() {
            self.reject_pending_session_input(cx);
            return;
        }
        let Some(input) = &self.input else { return };
        let Some(origin) = run.valid_origin(self) else {
            input.note_waiting_discarded(run.connection);
            return;
        };
        let block = &origin.pane;
        let repeat = key.action == "repeat";
        let held = physical.and_then(|physical| self.surface.held_terminal_keys.get(&physical.code));
        let (deferred, hold) = if repeat && let Some(held) = held {
            (held.repeat(&key, prefix, true), None)
        } else {
            let physical = physical.map(|mut physical| {
                physical.pair_release &= key.action == "press" && prefix.is_empty() && self.reports_key_releases(block);
                physical
            });
            input.key_to_block_after_focus(run.connection, &run.session, block, key.to_json(), prefix, physical)
        };
        if !repeat
            && physical.is_some()
            && let Some((press, _)) = &mut self.key_repeat
        {
            press.undo = Some(run.clone());
        }
        self.queue_key(deferred, None, Some(run.clone()));
        if let Some((hold, physical)) = hold.zip(physical) {
            self.hold_terminal_key(physical.code, key, hold);
        }
        self.prepare_terminal_input(block, cx);
        self.note_pane_key();
        self.ends.typed(block, Instant::now());
    }

    pub(super) fn send_key_after_relative_focus(
        &mut self,
        key: rex_core::keys::RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
    ) {
        if !self.main_stage_requires_address() {
            self.send_key_after_relative_focus_ordinary(key, prefix, physical);
        }
    }

    fn send_key_after_relative_focus_ordinary(
        &mut self,
        key: rex_core::keys::RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
    ) {
        if !self.has_presenter_windows() && !self.displayed.awaiting_view_paint() {
            self.send_key_after_focus_on(self.terminal_key_connection(), key, prefix, physical, None);
        }
    }

    pub(super) fn send_main_surface_key(
        &mut self,
        target: Option<SurfaceTarget>,
        key: RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) {
        if self.reject_pending_tab_move_input(cx)
            || (self.tab_transfers.input == super::transfer_tab::MoveInput::Unconfirmed
                && self.session_input_paused()
                && self.reject_pending_session_input(cx))
        {
            return;
        }
        if target.is_none()
            && self.is_quick_terminal()
            && self.shown_id().is_empty()
            && prefix.is_empty()
            && let Some(pending) = self.pending_attach.as_mut()
            && pending.active_id().is_some()
            && pending.quick_keys.len() < 64
            && (key.action == "press"
                || (key.action == "repeat"
                    && physical.is_some_and(|key| QuickKey::holds(&pending.quick_keys, key.code))))
        {
            pending.quick_keys.push(QuickKey::Down(key, physical));
            return;
        }
        if self.displayed.awaiting_view_paint()
            && (!prefix.is_empty() || !target.as_ref().is_some_and(|t| self.can_address_painted_key(&t.block)))
        {
            self.reject_pending_session_input(cx);
            return;
        }
        if self.main_window_input_pending() {
            return;
        }
        let mut held = std::mem::take(&mut self.surface.held_terminal_keys);
        self.send_surface_key(&mut held, target, key, prefix, physical, cx);
        self.surface.held_terminal_keys = held;
    }

    pub(super) fn send_surface_key(
        &mut self,
        held: &mut HeldKeys,
        target: Option<SurfaceTarget>,
        key: RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) {
        let repeat = key.action == "repeat";
        if !repeat && let Some(physical) = physical {
            held.remove(&physical.code);
        }
        let Some(mut target) = target else { return };
        if !repeat && self.refuse_below_directional_floor(target.surface_key(), super::directional_hold::KEYS_NOT_SENT)
        {
            return;
        }
        let prior = if repeat {
            let Some(prior) = physical.and_then(|key| held.get(&key.code)) else { return };
            let Some(original) = &prior.surface else { return };
            target = original.clone();
            Some(prior)
        } else {
            None
        };
        if !target.is_current(self) {
            return;
        }
        if let Some(input) = self.hold_action_key(&target.block, &key, prefix, physical) {
            if !repeat && let Some(physical) = physical {
                held.insert(
                    physical.code,
                    HeldKey {
                        input,
                        surface: Some(target),
                        directional_press: None,
                        name: key.key,
                        unshifted: key.unshifted,
                    },
                );
            }
            return;
        }
        self.prepare_addressed_terminal_input(&target, cx);
        let Some(input) = &self.input else { return };
        if let Some(prior) = prior.filter(|prior| prior.input.is_some()) {
            prior.repeat(&key, prefix, false);
        } else if let Some(mut physical) = physical {
            // Quick Terminal can replay presses before the follower's first snapshot.
            // Keep the physical pair until the pane can tell us it doesn't need releases.
            let unknown_mode =
                self.is_quick_terminal() && self.terminals.get(&target.block).is_none_or(|term| !term.pane.ready());
            physical.pair_release &=
                !repeat && prefix.is_empty() && (unknown_mode || self.reports_key_releases(&target.block));
            let hold = input.physical_key_on_connection(
                &target.session,
                (target.connection, &target.block),
                key.to_json(),
                prefix,
                physical,
                true,
            );
            if !repeat {
                held.insert(
                    physical.code,
                    HeldKey {
                        input: hold,
                        name: key.key,
                        unshifted: key.unshifted,
                        surface: Some(target.clone()),
                        directional_press: None,
                    },
                );
            }
        } else {
            input.key_to_block_on_connection(target.connection, &target.session, &target.block, key.to_json(), prefix);
        }
        self.note_pane_key();
        self.ends.typed(&target.block, Instant::now());
    }

    fn send_key_after_focus_on(
        &mut self,
        connection: u64,
        key: RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        focus: Option<FocusReply>,
    ) {
        if key.action == "press"
            && let Some(reply) = &focus
            && let Some((repeat, _)) = &mut self.key_repeat
        {
            repeat.focus = Some(reply.clone());
        }
        let block = self
            .local_pane_focus
            .as_ref()
            .filter(|choice| focus.is_some() && !choice.unanswered())
            .and_then(|choice| choice.block.as_deref());
        if key.action == "repeat"
            && let Some(held) = physical.and_then(|physical| self.surface.held_terminal_keys.get(&physical.code))
        {
            let deferred = held.repeat(
                &key,
                prefix,
                focus.is_some() || self.focus_order.pane_input_pending(self.accepted_epoch()),
            );
            let focus = match deferred.as_ref().and_then(|key| key.target(connection, self.shown_id())) {
                Some(QueuedKeyTarget::Pane(target)) if Some(target) != block => None,
                _ => focus,
            };
            self.queue_key_after_focus(deferred, focus);
            return;
        }
        let Some(input) = &self.input else { return };
        let defer = self.ordered_tx.is_some()
            && connection == self.accepted_epoch()
            && (focus.is_some() || self.focus_order.pending(connection));
        let physical = physical.map(|mut physical| {
            // For a relative choice any pane could receive the press.
            physical.pair_release &= key.action == "press"
                && prefix.is_empty()
                && block.map_or_else(
                    || self.terminals.iter().any(|(_, term)| reports_key_releases(term)),
                    |pane| self.reports_key_releases(pane),
                );
            physical
        });
        let (deferred, hold) = if let Some(block) = block.filter(|_| defer) {
            input.key_to_block_after_focus(connection, self.shown_id(), block, key.to_json(), prefix, physical)
        } else {
            input.key_after_focus(connection, self.shown_id(), key.to_json(), prefix, physical, defer)
        };
        self.queue_key_after_focus(deferred, focus);
        if let Some((hold, physical)) = hold.zip(physical) {
            self.hold_terminal_key(physical.code, key, hold);
        }
    }

    pub(super) fn queue_ordered_key(&mut self, key: Option<rex_core::input::DeferredFocusKey>) {
        self.queue_key_after_focus(key, None);
    }

    fn queue_key_after_focus(&mut self, key: Option<DeferredFocusKey>, focus: Option<FocusReply>) {
        self.queue_key(key, focus, None);
    }

    fn queue_key(&mut self, key: Option<DeferredFocusKey>, focus: Option<FocusReply>, undo: Option<Arc<UndoInput>>) {
        if let Some((key, worker)) = key.zip(self.ordered_tx.as_ref()) {
            // Later keys must stay behind this choice even when its pane is already named.
            let sent = if focus.is_some() || undo.is_some() {
                self.focus_order.track_pane_input(self.accepted_epoch())
            } else {
                self.focus_order.track(self.accepted_epoch())
            };
            let _queued = worker.send(Ordered::KeyAfterFocus { key, focus, undo, sent, discard: Default::default() });
            #[cfg(feature = "terminal-bench")]
            if _queued.is_ok() {
                crate::terminal_bench::handoff_input("ordered", "key");
            }
        }
    }

    pub(super) fn retain_addressed_main_keys(&mut self) {
        // Keep the original address until key-up, even if the key can no longer be repeated.
        self.surface.held_terminal_keys.retain(|_, key| key.surface.is_some());
    }

    pub(super) fn addressed_key_held(&self) -> bool {
        down_code().and_then(|code| self.surface.held_terminal_keys.get(&code)).is_some_and(|key| key.surface.is_some())
    }

    pub(super) fn retain_key_releases(&mut self, connection: Option<u64>) {
        self.for_each_surface(|ws| {
            ws.surface.held_terminal_keys.retain(|_, held| {
                held.surface
                    .as_ref()
                    .map(|target| target.connection)
                    .or_else(|| held.input.as_ref().map(KeyHold::connection))
                    == connection
                    && connection.is_some()
            });
        });
    }

    pub(crate) fn forget_held_terminal_key(&mut self) {
        if let Some(code) = down_code() {
            self.surface.held_terminal_keys.remove(&code);
        }
    }

    pub(crate) fn release_terminal_key(&mut self) {
        if !self.main_stage_requires_address() {
            return self.release_terminal_key_ordinary();
        }
        let Some((code, mods)) = up_info() else { return };
        self.release_presenter_key_code(code, mods);
    }

    fn release_terminal_key_ordinary(&mut self) {
        let Some((code, mods)) = up_info() else { return };
        if !self.has_presenter_windows()
            && !self.surface.held_terminal_keys.contains_key(&code)
            && self.switches.reconnect_input.is_some()
        {
            self.hold_switch_input(super::switching::ReconnectInput::Release(code, mods));
            return;
        }
        self.release_terminal_key_code(code, mods);
    }

    pub(super) fn release_terminal_key_code(&mut self, code: u32, mods: Modifiers) {
        if !self.main_stage_requires_address() {
            return self.release_terminal_key_code_ordinary(code, mods);
        }
        self.release_presenter_key_code(code, mods);
    }

    fn release_presenter_key_code(&mut self, code: u32, mods: Modifiers) {
        // Even a full buffer must take the one matching release for each held key.
        if let Some(pending) = &mut self.pending_attach
            && QuickKey::holds(&pending.quick_keys, code)
        {
            pending.quick_keys.push(QuickKey::Up(code, mods));
            return;
        }
        if self.hold_directional_release(super::SurfaceKey::Main, code, mods) {
            return;
        }
        let Some(held) = self.surface.held_terminal_keys.remove(&code) else { return };
        held.release_surface(self, mods);
    }

    fn release_terminal_key_code_ordinary(&mut self, code: u32, mods: Modifiers) {
        let Some(held) = self.surface.held_terminal_keys.remove(&code) else { return };
        if self.has_presenter_windows() || held.surface.is_some() {
            held.release_surface(self, mods);
            return;
        }
        let release = held.release_key(mods);
        let Some(input) = held.input else { return };
        let submit = |ws: &mut Self, fenced| {
            let ordered = ws.focus_order.pane_input_pending(ws.accepted_epoch());
            let release = release.to_json();
            if fenced {
                let release = input.release_for_focus_change(release, ordered);
                ws.queue_ordered_key(release);
            } else if ordered {
                let release = input.release_ordered(release);
                ws.queue_ordered_key(release);
            } else {
                input.release(release);
            }
        };
        if let Some(gate) = self.ordered_tx.as_ref().map(|tx| tx.undo_input.clone()) {
            gate.admit(|run| {
                let fenced = run.is_some_and(|run| run.guards_input(self));
                submit(self, fenced);
            });
        } else {
            submit(self, false);
        }
    }

    pub(super) fn reports_key_releases(&self, block: &str) -> bool {
        self.terminals.get(block).is_some_and(reports_key_releases)
    }

    pub(super) fn hold_terminal_key(&mut self, code: u32, key: RexKey, input: KeyHold) {
        self.surface.held_terminal_keys.insert(
            code,
            HeldKey {
                input: Some(input),
                surface: None,
                name: key.key,
                unshifted: key.unshifted,
                directional_press: None,
            },
        );
    }
}

pub(super) fn down_code() -> Option<u32> {
    #[cfg(test)]
    if let Some(code) = TEST_DOWN.get() {
        return Some(code);
    }
    gpui_linux::last_key_code()
}

pub(super) fn up_info() -> Option<(u32, Modifiers)> {
    #[cfg(test)]
    if let Some(up) = TEST_UP.get() {
        return Some(up);
    }
    gpui_linux::key_up_info()
}

// Headless dispatch has GPUI key events but no XKB metadata from a compositor.
#[cfg(test)]
thread_local! {
    pub(super) static TEST_DOWN: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    pub(super) static TEST_UP: std::cell::Cell<Option<(u32, Modifiers)>> = const { std::cell::Cell::new(None) };
}
