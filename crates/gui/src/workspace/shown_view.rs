//! Reading and installing the shown session view.

use std::{collections::HashSet, time::Instant};

use gpui_kit::{Window, prelude::*};
use rex_core::session;
use serde_json::{Value, json};

use crate::drag_resize::DragUpdate;

use super::{Drag, EmptyPreedit, KeyRepeat, Msg, SurfaceKey, Workspace, WorkspaceRole};

impl Workspace {
    pub(super) fn on_front_view(&mut self, view: Value, cx: &mut Context<Self>) {
        self.on_view(view);
        self.badge_front_changed(cx);
    }

    pub(crate) fn note_view_painted(&mut self, focus: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.surface.key;
        let fenced = self.displayed.awaiting_view_paint();
        let frame = match key {
            SurfaceKey::Main => {
                let frame = self.displayed.painted(focus);
                if frame.is_none() {
                    self.retire_painted_undo_return();
                }
                frame
            }
            SurfaceKey::Presenter(_) => {
                // Tab windows need paint history even if a local choice temporarily owns input.
                if self.is_layer_stage() {
                    return;
                }
                let painted = &mut self.surface.presenter_painted_focus;
                painted.change(focus.as_deref(), false);
                painted.submit(focus)
            }
        };
        let Some(frame) = frame else {
            if fenced && !self.displayed.awaiting_view_paint() {
                self.reconcile_ordinary_pane_focus(self.view_floor());
                self.wake_directional_holds();
            }
            return;
        };
        // GPUI can draw synchronously before dispatching a key. The
        // first frame callback can still precede presentation of that draw.
        cx.on_next_frame(window, move |_, window, cx| {
            cx.on_next_frame(window, move |ws, window, cx| {
                ws.with_surface_in(key, window, |ws, _| match key {
                    SurfaceKey::Main => {
                        ws.displayed.finish_focus_frame(frame);
                        ws.retire_painted_undo_return();
                        ws.wake_directional_holds();
                        ws.settle_file_drag(cx);
                    }
                    SurfaceKey::Presenter(_) => {
                        ws.surface.presenter_painted_focus.finish(frame);
                        ws.wake_directional_holds();
                    }
                });
            });
        });
    }

    fn retire_painted_undo_return(&self) {
        if let Some(tx) = &self.ordered_tx {
            tx.undo_input.retire_returned(self);
        }
    }

    pub(super) fn refresh_announced_view(&mut self) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let Some(read) = self.displayed.begin_refresh() else { return };
        if let Some(input) = &self.input {
            input.invalidate_unaddressed_keys();
        }
        let (tx, session, connection) = (self.msg_tx.clone(), self.shown_id().to_owned(), self.accepted_epoch());
        let control_id = self.incarnation();
        self.rt.spawn(async move {
            let reply = read.run(&ctl, connection, &session).await;
            let _ = tx.send(Msg::Refreshed { control_id, connection, session, reply });
        });
    }

    pub(crate) fn refresh_view(&self) {
        self.read_shown_view(None);
    }

    pub(super) fn read_shown_view(&self, drag: Option<DragUpdate>) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let (tx, session, connection) =
            (self.msg_tx.clone(), self.displayed.shown_id().to_owned(), self.accepted_epoch());
        let control_id = self.incarnation();
        self.rt.spawn(async move {
            let result = ctl.call_on_connection(connection, "session.view", json!({"session_id": session})).await;
            let msg = match (drag, result) {
                (Some(update), result) => Msg::DragViewResult { control_id, update, result },
                (None, Ok(view)) => Msg::View { control_id, connection, session, view },
                (None, Err(_)) => return,
            };
            let _ = tx.send(msg);
        });
    }

    pub(crate) fn on_view(&mut self, v: Value) {
        self.apply_view(v);
    }

    pub(super) fn apply_view(&mut self, v: Value) -> bool {
        let Some(admitted) = self.displayed.admit(v, &self.sidebar_state) else { return false };
        let arriving = admitted.snapshot();
        if matches!(arriving.raw().get("windows"), Some(Value::Array(_) | Value::Null)) {
            self.remote_control.accepted_view();
            if self.role == WorkspaceRole::Quick {
                self.resolve_quick_tab(arriving);
            }
        }
        // An ordinary read can install a peer's new focus before the
        // matching announcement arrives on the event channel.
        let next_focus = self.stage_focus_in(arriving);
        let local = self.local_pane_focus.as_ref().is_some_and(|focus| focus.confirmed_at(arriving, next_focus));
        if self.displayed.fence_changed_focus(next_focus, local)
            && let Some(input) = &self.input
        {
            input.invalidate_unaddressed_keys();
        }
        if self.displayed.awaiting_view_paint()
            && next_focus != self.stage_focused_block()
            && self.key_repeat.as_ref().is_some_and(|(press, repeat)| {
                matches!(repeat, KeyRepeat::Terminal { .. } | KeyRepeat::Forward { .. })
                    && !press.undo.as_ref().is_some_and(|run| run.owns_input(self))
            })
        {
            // A held key cannot start repeating into the new pane.
            self.clear_key_repeat();
        }
        let rev = arriving.revision();
        // Keep the click receipt until the new pane can take ordinary keys.
        let clicked = local && self.local_pane_focus.as_ref().is_some_and(|focus| focus.block.is_some());
        if !clicked || !self.displayed.awaiting_view_paint() {
            self.reconcile_ordinary_pane_focus(rev);
        }
        crate::attention::reassign_pending_tabs(&mut self.outcomes, arriving);
        // An empty view may be from our transfer, whose reply owns the cleanup.
        let cleanup = if self.tab_transfers.moving_from(self.displayed.shown_id()) {
            None
        } else {
            self.ends.cleanup_revision(
                &self.implicit_end,
                self.displayed.shown_id(),
                arriving.raw(),
                self.displayed.snapshot().raw(),
                Instant::now(),
            )
        };
        self.for_each_surface(|ws| {
            if ws.surface.marked_text.is_none()
                && ws.surface.typed_by.is_none()
                && ws.surface.empty_preedit == EmptyPreedit::Idle
            {
                return;
            }
            // A commit already carries its captured target while the main tab is pinned.
            let focus_moved = (matches!(ws.surface.key, SurfaceKey::Presenter(_)) || !ws.main_stage_requires_address())
                && ws.stage_focus_in(arriving) != ws.stage_focused_block();
            if focus_moved {
                ws.retire_session_composition();
            }
        });
        let reset_swipe = self.surface.selected_tab_in(arriving) != self.main_tab_id();
        self.displayed.install(admitted, |shown| {
            self.badge_views.insert(shown.to_owned(), Instant::now());
            if reset_swipe {
                self.sidebar_swipe.reset();
            }
        });
        self.observe_pane_hosts();
        self.settle_pane_availability();
        self.reconcile_post_restore();
        self.presenters_view_installed();
        self.reconcile_main_focus();
        self.note_directional_hold_view();
        self.reconcile_main_tab_creation();
        self.note_pending_resume_view();
        self.retire_file_targets_if_moved();
        self.for_each_surface(Self::reconcile_surface_view);
        self.retire_resume_if_moved();
        let shown = self.displayed.shown_id().to_owned();
        self.observe_tab_order(&shown);
        if let Some(revision) = cleanup {
            let shown = self.displayed.shown_id().to_owned();
            self.close_if_emptied(shown, crate::closing::EmptyAfter::Shown(revision));
        }
        self.autobalance_view();
        self.observe_pane_drop_view();
        self.note_recent_view();
        // Changes announced while switching here, before this view was
        // shown, came in as another session's events.
        if self.announced_after(self.shown_id(), rev) {
            self.refresh_announced_view();
        }
        // Every pane's output is followed from the start, so switching to a
        // tab shows its text at once instead of an empty card that fills in.
        let terminals: Vec<String> = session::blocks(self.displayed.snapshot().raw())
            .filter(|b| session::is_terminal(b))
            .filter_map(|b| b["block_id"].as_str().map(str::to_owned))
            .collect();
        let alive: HashSet<&str> = terminals.iter().map(String::as_str).collect();
        self.attention.keep_terminals(self.displayed.shown_id(), &alive);
        let tabs: HashSet<&str> = self.displayed.snapshot().windows().filter_map(|w| w.id()).collect();
        self.attention.keep_tabs(self.displayed.shown_id(), &tabs);
        self.retire_pane_gestures(|b| !alive.contains(b));
        self.terminals.retain_in_view(&alive);
        self.theme_delivery.retain(&alive);
        self.terminals.retain_size_candidates(&alive);
        for block in &terminals {
            self.ensure_stream(block);
        }
        self.observe_pane_sizes();
        self.refresh_parked_frames();
        self.send_theme();
        self.read_onboarding_steps();
        true
    }

    fn reconcile_surface_view(&mut self) {
        let view = self.displayed.snapshot();
        let tab = self.stage_tab_entry_in(view).filter(|_| !self.is_layer_stage()).and_then(|(_, window)| {
            let tab = crate::float_shelf::Tab::new(
                self.control_state.accepted_epoch(),
                self.control_state.endpoint(),
                self.displayed.shown_id(),
                window.id()?,
            );
            self.surface.float_shelf.note_focus(&tab, window.raw());
            Some(tab)
        });
        self.surface.float_shelf.accept_tab(tab);
        self.validate_tiled_drag();
        self.validate_file_drag();
        self.reconcile_geometry_previews();
        if matches!(&self.surface.drag, Some(Drag::MinimizedFloat(press)) if !self.valid_shelf_press(press)) {
            self.cancel_shelf_press();
        }
    }

    pub(super) fn clear_shelf_tabs(&mut self) {
        self.for_each_surface(|ws| {
            ws.surface.float_shelf.accept_tab(None);
            ws.cancel_shelf_press();
        });
    }
}
