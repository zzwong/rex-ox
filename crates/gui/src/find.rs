//! Finding text in a pane, scrollback included, with libghostty's search.

use std::time::{Duration, Instant};

use ghostty_vt::{
    Terminal,
    screen::{Screen, TrackedGridRef},
    search::{Scroll, Search},
    selection::Selection,
    terminal::{Point, PointCoordinate, PointSpace},
};
use gpui_kit::{
    component::input::{InputEvent, InputState},
    prelude::*,
    *,
};

pub use rex_core::find::{Hit, advance, hits_of};
use rex_core::{
    copy_mode::{match_start, match_starts},
    copy_motion::{Pos, next_match},
    pane::Pane,
};

use crate::{
    float_shelf::{FindRestore, RestoreStatus},
    term::CopyStep,
    workspace::{Command, SurfaceKey, Workspace},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FindDirection {
    Previous,
    Next,
}

impl FindDirection {
    pub(crate) fn from_next(next: bool) -> Self {
        if next { Self::Next } else { Self::Previous }
    }

    pub(crate) fn command(self) -> Command {
        Command::FindNext(self == Self::Next)
    }

    pub(crate) fn for_enter(shift: bool) -> Self {
        Self::from_next(!shift)
    }

    pub(crate) fn older(self) -> bool {
        self == Self::Previous
    }
}

const FIND_SPEECH_PAUSE: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MatchCount {
    pub(crate) position: usize,
    pub(crate) total: usize,
}

impl MatchCount {
    pub(crate) fn new(total: usize, selected: Option<usize>) -> Self {
        // Ghostty indexes newest first; Find Next counts up toward newer output.
        let position = selected.and_then(|index| total.checked_sub(index)).unwrap_or(0);
        Self { position, total }
    }
}

#[derive(Default)]
struct MatchFeedback {
    after: Option<Instant>,
    live: Option<MatchCount>,
}

impl MatchFeedback {
    fn observe(&mut self, count: Option<MatchCount>, active: bool, now: Instant) {
        // Expose later count changes for review without reading out background output.
        if !active || self.live != count {
            self.live = None;
        }
        if !active {
            self.after = None;
        } else if count.is_some() && self.after.is_some_and(|after| now >= after) {
            self.after = None;
            self.live = count;
        }
    }
}

pub struct Find {
    pub block: String,
    pub input: Entity<InputState>,
    pub needle: String,
    pub(crate) float_restore: Option<FindRestore>,
    /// Bound to the terminal it was made with; a new stream for the pane
    /// replaces the terminal, and the search is made again.
    search: Option<Search>,
    pub total: usize,
    pub selected: Option<usize>,
    anchors: [Option<MatchAnchor>; 2],
    active_slot: usize,
    pending_steps: isize,
    pub hits: Vec<Hit>,
    pub opened: Instant,
    /// Still searching; frames keep coming until it's done.
    pub busy: bool,
    /// Closing Find gives the match back to copy mode if it still owns this pane.
    pub from_copy: bool,
    copy_search: Option<CopySearch>,
    pending_select: bool,
    accept_when_ready: bool,
    feedback: MatchFeedback,
    feedback_timer: Option<Task<()>>,
    /// When the needle last changed, for the matches' bloom.
    pub changed: Instant,
    _subscription: Subscription,
}

pub(crate) struct CopySearch {
    cursor: Option<TrackedGridRef>,
    screen: Option<Screen>,
    back: bool,
}

impl CopySearch {
    fn new(t: &Terminal, at: Pos, back: bool) -> Self {
        let cursor = t.track_grid_ref(Point::Screen(PointCoordinate { x: at.col, y: at.row as u32 })).ok();
        Self { cursor, screen: t.active_screen().ok(), back }
    }

    fn origin(&self, t: &Terminal) -> Option<Pos> {
        if self.screen != t.active_screen().ok() {
            return None;
        }
        self.cursor.as_ref()?.point(PointSpace::Screen).ok().flatten().map(|p| Pos::new(p.x, u64::from(p.y)))
    }

    fn target(&self, t: &Terminal, matches: &[Selection<'_>]) -> usize {
        let starts = match_starts(t, matches);
        self.origin(t)
            .and_then(|at| next_match(&starts, at, self.back))
            .and_then(|(pos, _)| matches.iter().position(|m| match_start(t, m) == Some(pos)))
            .unwrap_or(0)
    }
}

/// Reflow replaces the search results, but tracked cells survive. Each
/// screen keeps its own match. The index is valid only for this output.
struct MatchAnchor {
    start: TrackedGridRef,
    end: TrackedGridRef,
    index: usize,
    output: u64,
    resize: u64,
}

impl MatchAnchor {
    fn new(t: &Terminal, m: &Selection<'_>, index: usize, output: u64, resize: u64) -> Option<Self> {
        let track = |g| {
            let point = t.point_from_grid_ref(&g, PointSpace::Screen).ok()??;
            t.track_grid_ref(Point::Screen(point)).ok()
        };
        Some(Self { start: track(m.start())?, end: track(m.end())?, index, output, resize })
    }

    fn snapshot<'t>(&self, t: &'t Terminal) -> Option<Selection<'t>> {
        Some(Selection::new(self.start.snapshot(t).ok()??, self.end.snapshot(t).ok()??, false))
    }

    fn reveal(&self, pane: &mut Pane) {
        let Some(view) = pane.terminal().and_then(|t| t.scrollbar().ok()) else { return };
        let row = |pin: &TrackedGridRef| pin.point(PointSpace::Screen).ok().flatten().map(|p| u64::from(p.y));
        let (Some(a), Some(b)) = (row(&self.start), row(&self.end)) else { return };
        // A wrapped highlight needs both endpoints in the viewport.
        if a.min(b) < view.offset || a.max(b) >= view.offset + view.len {
            pane.scroll(a.min(b) as isize - view.offset as isize);
        }
    }
}

/// Ghostty orders matches newest first. A step with no current result
/// starts at the newest for Previous and the oldest for Next.
fn stepped_index(current: Option<usize>, steps: isize, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    if steps == 0 {
        return current;
    }
    let start = current.unwrap_or(if steps > 0 { len - 1 } else { 0 });
    Some((start as isize + steps % len as isize).rem_euclid(len as isize) as usize)
}

impl Find {
    /// Searches again for `needle`.
    pub(crate) fn restart(&mut self, t: &Terminal) {
        let needle = self.needle.clone();
        if self.search.is_none() {
            self.search = Search::new(t).ok();
            if let Some(s) = self.search.as_mut() {
                let _ = s.set_select_scroll(Some(Scroll::IfNeeded));
            }
        }
        let Some(s) = self.search.as_mut() else { return };
        let _ = s.set_needle(t, (!needle.is_empty()).then_some(needle.as_str()));
        // Ordinary Find can select its newest match as soon as it has one.
        self.anchors = [None, None];
        self.pending_steps = 0;
        self.pending_select = true;
        self.accept_when_ready = false;
        self.changed = Instant::now();
    }

    /// Catches up with new output and collects the matches in view.
    pub fn refresh(&mut self, pane: &mut Pane, output: u64) {
        self.hits.clear();
        let Some(t) = pane.terminal() else { return };
        if self.search.is_none() && !self.needle.is_empty() {
            self.restart(t);
        }
        let Some(s) = self.search.as_mut() else { return };
        let viewport = pane.viewport_revision();
        self.busy = !advance(s, t);
        self.total = s.total_matches().unwrap_or(0);
        let Ok(screen) = t.active_screen() else { return };
        let slot = usize::from(screen == Screen::Alternate);
        if self.active_slot != slot {
            self.active_slot = slot;
            self.pending_steps = 0;
        }
        self.update_selection(pane, output);
        let Some(s) = self.search.as_mut() else { return };
        let Some(t) = pane.terminal() else { return };
        if pane.viewport_revision() != viewport {
            let _ = s.feed(t);
        }
        let selected = self.anchors[slot].as_ref().and_then(|anchor| anchor.snapshot(t));
        for m in s.viewport_matches(t).unwrap_or_default() {
            let is = selected.as_ref().is_some_and(|sel| sel.equals(t, &m).unwrap_or(false));
            hits_of(t, &m, is, &mut self.hits);
        }
    }

    fn update_selection(&mut self, pane: &mut Pane, output: u64) {
        let Some(s) = self.search.as_mut() else { return };
        let Some(t) = pane.terminal() else { return };
        let anchor = &mut self.anchors[self.active_slot];
        let resize = pane.resize_serial();
        let steps = self.pending_steps;
        self.selected = None;
        if self.pending_select && (self.total == 0 || (self.copy_search.is_some() && self.busy)) {
            return;
        }
        if !self.pending_select && steps == 0 && anchor.as_ref().is_none_or(|a| a.output == output) {
            self.selected = anchor.as_ref().map(|a| a.index);
            return;
        }
        let expected = anchor.as_ref().and_then(|a| a.snapshot(t));
        let native = expected.as_ref().is_some_and(|expected| {
            s.selected_match(t).ok().flatten().is_some_and(|m| expected.equals(t, &m).unwrap_or(false))
        });
        let reveal = self.pending_select || steps != 0 || anchor.as_ref().is_some_and(|a| a.resize != resize);
        if (self.pending_select && self.copy_search.is_none()) || (native && (-1..=1).contains(&steps)) {
            // Ordinary Find can step without collecting matches from the whole history.
            if self.pending_select || steps != 0 {
                pane.select_search_match(s, self.pending_select || steps > 0);
            }
            let Some(t) = pane.terminal() else { return };
            *anchor = s
                .selected_index()
                .ok()
                .flatten()
                .and_then(|index| MatchAnchor::new(t, &s.selected_match(t).ok()??, index, output, resize));
        } else {
            // A missing result may still be in unsearched history. Keep both
            // the tracked endpoints and any keys pressed while we catch up.
            if self.busy {
                return;
            }
            // Ghostty can only step, and each step scans the history again.
            // Resolve the tracked range once and jump directly to the target.
            let matches = s.matches(t).unwrap_or_default();
            let current = if self.pending_select {
                self.copy_search.as_ref().map(|origin| origin.target(t, &matches))
            } else {
                expected.and_then(|expected| matches.iter().position(|m| expected.equals(t, m).unwrap_or(false)))
            };
            *anchor = stepped_index(current, steps, matches.len())
                .and_then(|index| MatchAnchor::new(t, matches.get(index)?, index, output, resize));
        }
        self.pending_select = false;
        self.pending_steps = 0;
        self.selected = anchor.as_ref().map(|a| a.index);
        if reveal && let Some(anchor) = anchor {
            anchor.reveal(pane);
        }
    }

    fn waiting_for_copy_match(&self) -> bool {
        self.copy_search.is_some() && self.pending_select && self.busy
    }

    pub(crate) fn has_search(&self) -> bool {
        self.search.is_some() && !self.needle.is_empty()
    }

    pub fn can_step(&self) -> bool {
        self.has_search()
            && (self.total > 0 || (self.busy && self.anchors[self.active_slot].is_some()))
            && !self.waiting_for_copy_match()
    }

    pub(crate) fn step(&mut self, direction: FindDirection) {
        // The stream may have resized the pane since the last layout.
        self.pending_steps = self.pending_steps.saturating_add(if direction.older() { 1 } else { -1 });
    }

    pub fn forget_terminal(&mut self) {
        self.search = None;
        self.total = 0;
        self.selected = None;
        self.anchors = [None, None];
        self.pending_steps = 0;
        self.hits.clear();
        self.busy = false;
        self.pending_select = false;
        self.accept_when_ready = false;
        self.feedback = MatchFeedback::default();
        self.feedback_timer = None;
        if let Some(origin) = &mut self.copy_search {
            origin.cursor = None;
        }
    }

    fn settled_count(&self) -> Option<MatchCount> {
        (self.has_search() && !self.busy).then(|| MatchCount::new(self.total, self.selected))
    }

    pub(crate) fn match_feedback(&self) -> Option<(MatchCount, bool)> {
        if self.feedback.after.is_some() {
            return None;
        }
        self.settled_count().map(|count| (count, self.feedback.live == Some(count)))
    }

    fn waiting_to_accept(&self) -> bool {
        self.waiting_for_copy_match() || self.pending_steps != 0
    }

    fn ready_to_accept(&self) -> bool {
        self.accept_when_ready && !self.waiting_to_accept()
    }
}

impl Workspace {
    pub(crate) fn active_find(&self) -> Option<&Find> {
        let find = self.surface.find.as_ref()?;
        // A pending focus request isn't proof that the pane on screen changed.
        let focused = match self.surface.key {
            SurfaceKey::Main => self.main_focused_block()?,
            SurfaceKey::Presenter(_) => self.stage_focused_block()?,
        };
        (find.block == focused && self.terminals.contains(focused)).then_some(find)
    }

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(block) = self.main_focused_block() else { return };
        self.open_pane_find(block.to_owned(), None, window, cx);
    }

    pub(crate) fn open_copy_find(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stage_input_in(window) {
            return;
        }
        let Some(copy) = self.surface.copy.as_mut() else { return };
        let Some(t) = self.terminals.get(&copy.block).and_then(|t| t.pane.terminal()) else { return };
        copy.clear_count();
        let origin = CopySearch::new(t, copy.at(), back);
        let block = copy.block.clone();
        self.open_pane_find(block, Some(origin), window, cx);
    }

    pub(crate) fn open_pane_find(
        &mut self,
        block: String,
        copy_search: Option<CopySearch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (self.surface.key == SurfaceKey::Main && !self.stage_input_in(window)) || !self.terminals.contains(&block) {
            return;
        }
        self.with_palette_focus_change(window, cx, |ws, window, cx| {
            ws.start_pane_find(block, copy_search, window, cx);
        });
    }

    fn start_pane_find(
        &mut self,
        block: String,
        copy_search: Option<CopySearch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_tiled_drag();
        self.reset_scrolling();
        if let Some(copy) = self.surface.copy.as_mut().filter(|c| c.block == block) {
            copy.cancel_jump();
        }
        let previous = self.surface.find.as_ref().map_or_else(|| self.surface.last_find.clone(), |f| f.needle.clone());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(previous).placeholder("Find"));
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        let key = self.surface.key;
        let subscription = cx.subscribe_in(&input, window, move |ws, _, ev: &InputEvent, _, cx| {
            ws.with_surface(key, |ws| match ev {
                InputEvent::Change => ws.find_restart(cx),
                InputEvent::PressEnter { shift, .. }
                    if matches!(ws.surface.key, SurfaceKey::Presenter(_)) || ws.overlay_action_takes_key("enter") =>
                {
                    ws.find_step(FindDirection::for_enter(*shift), cx);
                }
                _ => {}
            });
        });
        let now = Instant::now();
        let from_copy = self.surface.copy.as_ref().is_some_and(|c| c.block == block);
        self.surface.find = Some(Find {
            block,
            input,
            needle: String::new(),
            float_restore: None,
            search: None,
            total: 0,
            selected: None,
            anchors: [None, None],
            active_slot: 0,
            pending_steps: 0,
            hits: Vec::new(),
            opened: now,
            busy: false,
            from_copy,
            copy_search,
            pending_select: false,
            accept_when_ready: false,
            feedback: MatchFeedback::default(),
            feedback_timer: None,
            changed: now,
            _subscription: subscription,
        });
        self.find_restart(cx);
        cx.notify();
    }

    pub(crate) fn sync_find_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut restore) = self.surface.find.as_mut().and_then(|f| f.float_restore.take()) else { return };
        let tab = self.stage_tab();
        let shelf = tab.and_then(|tab| self.stage_shelf_tab(tab.id()?));
        match restore.observe(shelf.as_ref(), tab.map(|w| w.raw())) {
            RestoreStatus::Focused => {
                let had_focus =
                    self.surface.find.as_ref().is_some_and(|f| f.input.read(cx).focus_handle(cx).is_focused(window));
                if self.dismiss_find(cx) && had_focus {
                    self.surface.focus.focus(window, cx);
                }
            }
            RestoreStatus::Waiting => {
                if let Some(find) = &mut self.surface.find {
                    find.float_restore = Some(restore);
                }
            }
            RestoreStatus::Cancelled => {}
        }
    }

    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus =
            self.surface.find.as_ref().is_some_and(|f| f.input.read(cx).focus_handle(cx).is_focused(window));
        if self.dismiss_find(cx) && had_focus {
            self.surface.focus.focus(window, cx);
        }
    }

    /// A copy search must not scroll the pane again after its entry view is restored.
    pub(crate) fn cancel_copy_find(&mut self, block: &str, cx: &mut Context<Self>) {
        if !self.surface.find.as_ref().is_some_and(|f| f.block == block && f.copy_search.is_some()) {
            return;
        }
        let f = self.surface.find.take().unwrap();
        self.surface.last_find = f.needle;
        let input_focus = f.input.read(cx).focus_handle(cx);
        let handle = self.surface.window_handle;
        let workspace = cx.entity().downgrade();
        let key = self.surface.key;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                key.update(&workspace, cx, |ws, cx| {
                    if ws.surface.find.is_none() && input_focus.is_focused(window) {
                        ws.surface.focus.focus(window, cx);
                    }
                });
            });
        });
    }

    fn dismiss_find(&mut self, cx: &mut Context<Self>) -> bool {
        let hand_back = self.active_find().is_some_and(|f| f.from_copy);
        let Some(f) = self.surface.find.take() else { return false };
        if hand_back {
            self.find_hand_back(&f, cx);
        }
        self.surface.last_find = f.needle;
        cx.notify();
        true
    }

    /// A search made from copy mode takes copy mode back to the match it is
    /// on, and leaves it searching for what Find looked for.
    fn find_hand_back(&mut self, f: &Find, cx: &mut Context<Self>) {
        if !self.surface.copy.as_ref().is_some_and(|c| c.block == f.block) {
            return;
        }
        let (needle, hit) = (&f.needle, f.hits.iter().find(|h| h.selected).copied());
        let back = f.copy_search.as_ref().is_some_and(|origin| origin.back);
        self.in_copy_mode(cx, CopyStep::FindHandBack { needle, back, hit });
    }

    fn find_restart(&mut self, cx: &mut Context<Self>) {
        if self.active_find().is_none() {
            return;
        }
        let f = self.surface.find.as_mut().unwrap();
        let key = self.surface.key;
        let needle = f.input.read(cx).value().to_string();
        if f.needle != needle {
            f.feedback.live = None;
            // Wait for a pause in typing as well as for the search to settle.
            let after = (!needle.is_empty()).then(|| Instant::now() + FIND_SPEECH_PAUSE);
            f.feedback.after = after;
            f.feedback_timer = after.map(|after| {
                cx.spawn(async move |workspace, cx| {
                    cx.background_executor().timer(after.saturating_duration_since(Instant::now())).await;
                    let _ = key.update(&workspace, cx, |_, cx| cx.notify());
                })
            });
        }
        f.needle = needle;
        let Some(mut term) = self.terminals.present(&f.block) else { return };
        if term.restart_find(f) {
            cx.notify();
        }
        if matches!(self.surface.key, SurfaceKey::Presenter(_)) {
            self.redraw_entered_stage(cx);
        }
    }

    pub(crate) fn find_step(&mut self, direction: FindDirection, cx: &mut Context<Self>) {
        if !self.active_find().is_some_and(Find::can_step) {
            return;
        }
        let f = self.surface.find.as_mut().unwrap();
        let Some(mut term) = self.terminals.present(&f.block) else { return };
        f.feedback.after = Some(Instant::now());
        f.feedback_timer = None;
        term.step_find(f, direction);
        cx.notify();
        if matches!(self.surface.key, SurfaceKey::Presenter(_)) {
            self.redraw_entered_stage(cx);
        }
    }

    /// Called each frame before the panes are painted. Returns whether the
    /// selected match or its counter changed.
    pub fn find_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(find) = self.surface.find.as_ref() else { return false };
        if self.active_find().is_none() {
            let had_focus = find.input.read(cx).focus_handle(cx).is_focused(window);
            self.dismiss_find(cx);
            if had_focus {
                self.surface.focus.focus(window, cx);
            }
            return false;
        }
        let f = self.surface.find.as_mut().unwrap();
        let before = f.hits.iter().find(|h| h.selected).copied();
        let count_before = (f.total, f.selected);
        let feedback_before = f.match_feedback();
        let count = if let Some(mut t) = self.terminals.present(&f.block) {
            t.refresh_find(f);
            f.settled_count()
        } else {
            f.hits.clear();
            None
        };
        let after = f.hits.iter().find(|h| h.selected).copied();
        let count_changed = count_before != (f.total, f.selected);
        let accepting = f.ready_to_accept();
        let active = !accepting && window.is_window_active() && f.input.read(cx).focus_handle(cx).is_focused(window);
        f.feedback.observe(count, active, Instant::now());
        // The overlay was built before the stage ran its search for this frame.
        if window.is_a11y_active() && feedback_before != f.match_feedback() {
            window.request_animation_frame();
        }
        if accepting {
            let input = f.input.entity_id();
            let handle = self.surface.window_handle;
            let key = self.surface.key;
            let workspace = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    key.update(&workspace, cx, |ws, cx| {
                        if ws.active_find().is_some_and(|f| f.input.entity_id() == input && f.ready_to_accept()) {
                            ws.close_find(window, cx);
                        }
                    });
                });
            });
        }
        before != after || count_changed
    }

    pub fn find_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let physical = crate::keys::current_physical();
        match crate::workspace::shortcut_with_physical(&ev.keystroke, physical, &self.keys) {
            // Pasting goes into the field: it's where the typing is.
            Some(Command::Paste) => {
                if !ev.is_held
                    && let (Some(text), Some(f)) =
                        (cx.read_from_clipboard().and_then(|c| c.text()), self.surface.find.as_ref())
                {
                    let line = text.lines().next().unwrap_or_default().to_owned();
                    f.input.update(cx, |i, cx| i.insert(line, window, cx));
                    self.find_restart(cx);
                }
                cx.stop_propagation();
                return;
            }
            // Keys that go somewhere else take the user there; find gives
            // way. Keys that act on the pane or the text stay with the field.
            Some(
                cmd @ (Command::OpenPalette
                | Command::OpenSessions
                | Command::OpenAnything
                | Command::ChooseTheme
                | Command::NewTab
                | Command::NewSession
                | Command::NextTab
                | Command::PrevTab
                | Command::GoToTab(_)
                | Command::GoToTabNumber(_)
                | Command::GoToLastTab
                | Command::ToggleSidebar
                | Command::Leader),
            ) => {
                if !ev.is_held || crate::commands::repeats(&cmd) {
                    if !ev.is_held {
                        self.remember_shortcut(&ev.keystroke, physical, &cmd);
                    }
                    self.close_find(window, cx);
                    self.command_in(cmd, window, cx);
                }
                cx.stop_propagation();
                return;
            }
            Some(cmd @ Command::FindNext(_)) => {
                self.command_in(cmd, window, cx);
                cx.stop_propagation();
                return;
            }
            _ => {}
        }
        match ev.keystroke.key.as_str() {
            "escape" => self.close_find(window, cx),
            "up" => self.find_step(FindDirection::Previous, cx),
            "down" => self.find_step(FindDirection::Next, cx),
            // A search from copy mode is done when its match is: enter takes
            // it there and gives the keys back, rather than stepping on.
            "enter" if self.surface.find.as_ref().is_some_and(|f| f.from_copy) => {
                if let Some(f) = self.surface.find.as_mut().filter(|f| f.waiting_to_accept()) {
                    f.accept_when_ready = true;
                } else {
                    self.close_find(window, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

#[cfg(test)]
mod tests {
    use ghostty_vt::terminal::Options;
    use gpui_kit::{Focusable, KeyDownEvent, Keystroke};
    use rex_core::copy_mode::CopyMode;

    use super::{
        CopySearch, FIND_SPEECH_PAUSE, FindDirection, Instant, MatchCount, MatchFeedback, Pane, Pos, Search, Terminal,
        match_start,
    };
    use crate::workspace::tests::{
        feed_test_terminal, focused_pane_view, install_test_mirror, replace_test_terminal_stream,
        test_terminal_registration, test_terminal_snapshot, with_test_workspace,
    };

    fn resize(cols: u16) -> Vec<u8> {
        let record =
            serde_json::json!({"type": "resize", "cols": cols, "rows": 6, "cell_width_px": 10, "cell_height_px": 20});
        format!("\x1b_rex1;1;{record}\x1b\\").into_bytes()
    }

    #[test]
    fn find_keeps_the_selected_occurrence_through_reflow_and_steps_from_it() {
        let name = "find_keeps_the_selected_occurrence_through_reflow_and_steps_from_it";
        with_test_workspace(module_path!(), name, |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                    let text = b"fail first\r\nok\r\nabcde fail fail";
                    replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(40, 6, text));
                    ws.surface.last_find = "fail".into();
                    ws.open_find(window, cx);
                    let check = |ws: &super::Workspace, position, cells: Vec<(u16, u16, u16)>| {
                        let f = ws.surface.find.as_ref().unwrap();
                        assert_eq!(f.settled_count(), Some(MatchCount { position, total: 3 }));
                        let t = ws.terminals.get("b1").unwrap().pane.terminal().unwrap();
                        let top = t.scrollbar().unwrap().offset as u16;
                        let hits = f
                            .hits
                            .iter()
                            .filter(|h| h.selected)
                            .map(|h| (top + h.row, h.from, h.to))
                            .collect::<Vec<_>>();
                        assert_eq!(hits, cells);
                    };
                    ws.find_step(FindDirection::for_enter(false), cx);
                    ws.find_step(FindDirection::for_enter(false), cx);
                    check(ws, 2, vec![(2, 6, 9)]);
                    feed_test_terminal(ws, "b1", &resize(8));
                    ws.find_layout(window, cx);
                    check(ws, 2, vec![(3, 6, 7), (4, 0, 1)]);
                    ws.find_step(FindDirection::for_enter(false), cx);
                    check(ws, 3, vec![(4, 3, 6)]);
                    ws.find_step(FindDirection::for_enter(true), cx);
                    check(ws, 2, vec![(3, 6, 7), (4, 0, 1)]);
                    // A new size can arrive after layout but before the key.
                    feed_test_terminal(ws, "b1", &resize(40));
                    ws.find_step(FindDirection::for_enter(true), cx);
                    ws.find_layout(window, cx);
                    check(ws, 1, vec![(0, 0, 3)]);
                })
                .unwrap();
        });
    }

    #[test]
    fn find_reveals_both_ends_of_a_wrapped_match_and_keeps_screens_separate() {
        let name = "find_reveals_both_ends_of_a_wrapped_match_and_keeps_screens_separate";
        with_test_workspace(module_path!(), name, |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                    let text = b"abcde fail\r\na\r\nb\r\nc\r\nd\r\ne";
                    replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(40, 6, text));
                    ws.surface.last_find = "fail".into();
                    ws.open_find(window, cx);
                    feed_test_terminal(ws, "b1", &resize(8));
                    ws.find_layout(window, cx);
                    let f = ws.surface.find.as_ref().unwrap();
                    assert_eq!((f.total, f.selected), (1, Some(0)));
                    assert_eq!(f.hits.iter().filter(|h| h.selected).count(), 2);
                    feed_test_terminal(ws, "b1", b"\x1b[?1049h\x1b[Habcde fail");
                    ws.find_layout(window, cx);
                    ws.find_layout(window, cx);
                    let f = ws.surface.find.as_ref().unwrap();
                    assert_eq!((f.total, f.selected), (1, None));
                    assert!(f.hits.iter().all(|h| !h.selected));
                    feed_test_terminal(ws, "b1", b"\x1b[?1049l");
                    ws.find_layout(window, cx);
                    ws.find_layout(window, cx);
                    assert_eq!(ws.surface.find.as_ref().unwrap().selected, Some(0));
                })
                .unwrap();
        });
    }

    #[test]
    fn find_resumes_in_long_history_without_stepping_through_intermediate_results() {
        let name = "find_resumes_in_long_history_without_stepping_through_intermediate_results";
        with_test_workspace(module_path!(), name, |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                    let mut t = Terminal::new(Options { cols: 40, rows: 6, max_scrollback: 16 << 20 }).unwrap();
                    t.vt_write(&b"fail\r\n".repeat(4096));
                    replace_test_terminal_stream(ws, "b1", ghostty_vt::snapshot::encode(&t).unwrap().to_vec());
                    ws.surface.last_find = "fail".into();
                    ws.open_find(window, cx);
                    for _ in 0..512 {
                        if !ws.surface.find.as_ref().unwrap().busy {
                            break;
                        }
                        ws.find_layout(window, cx);
                    }
                    let f = ws.surface.find.as_mut().unwrap();
                    assert_eq!(f.settled_count(), Some(MatchCount { position: 4096, total: 4096 }));
                    for _ in 0..2048 {
                        f.step(FindDirection::Previous);
                    }
                    ws.find_layout(window, cx);
                    assert_eq!(ws.surface.find.as_ref().unwrap().selected, Some(2048));
                    feed_test_terminal(ws, "b1", &resize(30));
                    ws.find_step(FindDirection::Next, cx);
                    ws.find_step(FindDirection::Next, cx);
                    for _ in 0..512 {
                        if !ws.surface.find.as_ref().unwrap().busy {
                            break;
                        }
                        ws.find_layout(window, cx);
                    }
                    let f = ws.surface.find.as_ref().unwrap();
                    assert_eq!(f.settled_count(), Some(MatchCount { position: 2050, total: 4096 }));
                    assert_eq!(f.search.as_ref().unwrap().selected_index().unwrap(), None);
                    let t = ws.terminals.get("b1").unwrap().pane.terminal().unwrap();
                    let selected = f.anchors[0].as_ref().unwrap().snapshot(t).unwrap();
                    assert_eq!(match_start(t, &selected), Some(Pos::new(0, 2049)));
                    assert!(f.hits.iter().any(|h| h.selected));
                })
                .unwrap();
        });
    }

    #[test]
    fn find_does_not_substitute_a_different_match_when_output_replaces_the_selection() {
        let name = "find_does_not_substitute_a_different_match_when_output_replaces_the_selection";
        with_test_workspace(module_path!(), name, |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                    let text = b"fail\r\nok\r\nfail\r\nfail";
                    replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(40, 6, text));
                    ws.surface.last_find = "fail".into();
                    ws.open_find(window, cx);
                    ws.find_step(FindDirection::Next, cx);
                    ws.find_step(FindDirection::Next, cx);
                    assert_eq!(ws.surface.find.as_ref().unwrap().selected, Some(1));

                    // Keep the same total but move the middle occurrence to a different cell.
                    feed_test_terminal(ws, "b1", b"\x1b[3;1Hpass fail");
                    for cols in [40, 20] {
                        feed_test_terminal(ws, "b1", &resize(cols));
                        ws.find_layout(window, cx);
                        ws.find_layout(window, cx);
                        let f = ws.surface.find.as_ref().unwrap();
                        assert_eq!((f.total, f.selected), (3, None));
                        assert!(f.hits.iter().all(|h| !h.selected));
                    }
                    ws.find_step(FindDirection::Next, cx);
                    let f = ws.surface.find.as_ref().unwrap();
                    assert_eq!(f.selected, Some(2));
                    assert!(f.hits.iter().any(|h| h.selected && h.row == 0));
                })
                .unwrap();
        });
    }

    #[test]
    fn search_and_copy_selection_keep_the_mirror_and_its_follower() {
        use rex_core::copy_mode::{Act, Shape};

        use crate::workspace::Command;
        let name = "search_and_copy_selection_keep_the_mirror_and_its_follower";
        with_test_workspace(module_path!(), name, |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                    replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(40, 3, b"needle one\r\nneedle two"));
                    feed_test_terminal(ws, "b1", b" marker");
                    let registration = test_terminal_registration(ws, "b1");
                    let stamp = ws.terminals.get("b1").unwrap().view_stamp().unwrap();

                    ws.surface.last_find = "needle".into();
                    ws.open_find(window, cx);
                    ws.find_step(super::FindDirection::Next, cx);
                    ws.find_layout(window, cx);
                    let f = ws.surface.find.as_ref().unwrap();
                    assert_eq!((f.total, f.selected), (2, Some(1)));
                    let after_find = ws.terminals.get("b1").unwrap().view_stamp().unwrap();
                    assert!(stamp.same_screen_geometry(after_find), "Find keeps the mirror's identity");
                    assert!(ws.dismiss_find(cx));

                    ws.command_on("b1", Command::CopyMode, window, cx);
                    ws.command_on("b1", Command::InCopyMode(Act::Select(Shape::Lines), None), window, cx);
                    assert_eq!(
                        ws.terminals.get("b1").unwrap().pane.selection_text().as_deref(),
                        Some("needle two marker")
                    );
                    ws.command_on("b1", Command::InCopyMode(Act::Exit, None), window, cx);
                    assert!(ws.surface.copy.is_none());

                    let t = ws.terminals.get("b1").unwrap();
                    assert!(t.pane.ready() && t.pane.selection_text().is_none());
                    assert!(
                        stamp.same_screen_geometry(t.view_stamp().unwrap()),
                        "copy exit keeps the mirror's identity"
                    );
                    assert_eq!(test_terminal_registration(ws, "b1"), registration);
                    ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                    ws.surface.last_find = "marker".into();
                    ws.open_find(window, cx);
                    assert_eq!(ws.surface.find.as_ref().unwrap().total, 1, "the mirror still has its last output");
                })
                .unwrap();
        });
    }

    #[test]
    fn find_feedback_waits_for_the_query_and_ignores_unsolicited_results() {
        let now = Instant::now();
        let settled = now + FIND_SPEECH_PAUSE;
        let four = Some(MatchCount::new(4, Some(0)));
        let five = Some(MatchCount::new(5, Some(1)));
        let mut feedback = MatchFeedback { after: Some(settled), live: None };
        feedback.observe(four, true, now);
        assert_eq!(feedback.live, None);
        feedback.observe(None, true, settled);
        assert_eq!(feedback.live, None);
        assert_eq!(feedback.after, Some(settled));
        feedback.observe(four, true, settled);
        assert_eq!(feedback.live, four);
        assert_eq!(feedback.after, None);
        feedback.observe(four, true, settled);
        assert_eq!(feedback.live, four);
        feedback.observe(five, true, settled);
        feedback.observe(four, true, settled);
        assert_eq!(feedback.live, None);
        feedback.after = Some(settled);
        feedback.observe(five, false, settled);
        feedback.observe(five, true, settled);
        assert_eq!(feedback.live, None);
    }

    #[test]
    fn a_confirmed_pane_change_retires_find_and_rejects_a_stale_step() {
        with_test_workspace(
            module_path!(),
            "a_confirmed_pane_change_retires_find_and_rejects_a_stale_step",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        let flavor = "com.superlogical.terminal.shell";
                        let mut view = focused_pane_view(flavor);
                        view["windows"][0]["layers"][0]["blocks"]
                            .as_array_mut()
                            .unwrap()
                            .push(serde_json::json!({"block_id": "b2", "flavor": flavor}));
                        ws.on_view(view.clone());
                        for (block, text) in [("b1", b"needle needle".as_slice()), ("b2", b"other".as_slice())] {
                            let mut term = Terminal::new(Options { cols: 40, rows: 3, max_scrollback: 0 }).unwrap();
                            term.vt_write(text);
                            install_test_mirror(ws, block, Pane::for_terminal(term).unwrap());
                        }
                        ws.surface.last_find = "needle".into();
                        ws.open_find(window, cx);
                        let find = ws.surface.find.as_ref().unwrap();
                        assert_eq!((find.total, find.selected), (2, Some(0)));
                        assert!(find.input.read(cx).focus_handle(cx).is_focused(window));

                        view["windows"][0]["focused_block_id"] = "b2".into();
                        ws.on_view(view);
                        ws.find_step(super::FindDirection::Next, cx);
                        assert_eq!(ws.surface.find.as_ref().unwrap().selected, Some(0));
                        let input = ws.surface.find.as_ref().unwrap().input.clone();
                        input.update(cx, |i, cx| i.set_value("other query", window, cx));
                        ws.find_restart(cx);
                        let find = ws.surface.find.as_ref().unwrap();
                        assert_eq!((find.needle.as_str(), find.total), ("needle", 2));
                        ws.find_layout(window, cx);
                        assert!(ws.surface.find.is_none());
                        assert_eq!(ws.surface.last_find, "needle");
                        assert!(ws.surface.focus.is_focused(window));
                    })
                    .unwrap();
            },
        );
    }

    #[test]
    fn clearing_find_during_a_replacement_snapshot_leaves_no_matches_to_step() {
        with_test_workspace(
            module_path!(),
            "clearing_find_during_a_replacement_snapshot_leaves_no_matches_to_step",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                        let mut term = Terminal::new(Options { cols: 40, rows: 3, max_scrollback: 0 }).unwrap();
                        term.vt_write(b"needle needle needle needle");
                        let snapshot = ghostty_vt::snapshot::encode(&term).unwrap();
                        install_test_mirror(ws, "b1", Pane::for_terminal(term).unwrap());
                        ws.surface.last_find = "needle".into();
                        ws.open_find(window, cx);
                        let f = ws.surface.find.as_ref().unwrap();
                        assert_eq!((f.total, f.selected), (4, Some(0)));
                        assert_eq!(f.hits.len(), 4);
                        assert!(f.can_step());
                        let input = f.input.clone();

                        let (partial, finish) = snapshot.split_at(snapshot.len() - 1);
                        replace_test_terminal_stream(ws, "b1", partial.to_vec());
                        assert!(!ws.terminals.get("b1").unwrap().pane.ready());
                        let f = ws.surface.find.as_ref().unwrap();
                        assert_eq!((f.total, f.selected), (0, None));
                        assert!(f.hits.is_empty() && !f.busy && !f.can_step());
                        assert!(f.match_feedback().is_none());

                        input.update(cx, |i, cx| i.set_value("", window, cx));
                        ws.find_restart(cx);
                        feed_test_terminal(ws, "b1", finish);
                        assert!(ws.terminals.get("b1").unwrap().pane.ready());
                        ws.find_layout(window, cx);
                        ws.find_step(super::FindDirection::Next, cx);
                        let f = ws.surface.find.as_ref().unwrap();
                        assert!(f.needle.is_empty() && !f.has_search() && !f.can_step());
                        assert_eq!((f.total, f.selected), (0, None));

                        input.update(cx, |i, cx| i.set_value("needle", window, cx));
                        ws.find_restart(cx);
                        assert!(ws.surface.find.as_ref().unwrap().can_step());
                        ws.find_step(super::FindDirection::Next, cx);
                        let f = ws.surface.find.as_ref().unwrap();
                        assert_eq!((f.total, f.selected), (4, Some(3)));
                    })
                    .unwrap();
            },
        );
    }

    #[test]
    fn copy_find_accepts_the_queued_step_after_reflow() {
        let name = "copy_find_accepts_the_queued_step_after_reflow";
        with_test_workspace(module_path!(), name, |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                    let text = b"start\r\nfail one\r\nfail two\x1b[H";
                    replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(40, 6, text));
                    ws.command_on("b1", crate::workspace::Command::CopyMode, window, cx);
                    ws.surface.last_find = "fail".into();
                    ws.open_copy_find(false, window, cx);
                    assert_eq!(ws.surface.find.as_ref().unwrap().selected, Some(1));
                    feed_test_terminal(ws, "b1", &resize(20));
                    // Down is queued while Find waits for more history.
                    ws.surface.find.as_mut().unwrap().step(FindDirection::Next);
                    ws.find_key(
                        &KeyDownEvent {
                            keystroke: Keystroke::parse("enter").unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        },
                        window,
                        cx,
                    );
                    assert!(ws.surface.find.as_ref().unwrap().accept_when_ready);
                    ws.find_layout(window, cx);
                })
                .unwrap();
            workspace
                .update(cx, |ws, _, _| {
                    assert!(ws.surface.find.is_none());
                    assert_eq!(ws.surface.copy.as_ref().unwrap().at(), Pos::new(0, 2));
                })
                .unwrap();
        });
    }

    #[test]
    fn accept_when_ready_hands_the_match_back_after_layout() {
        with_test_workspace(module_path!(), "accept_when_ready_hands_the_match_back_after_layout", |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                    let mut t = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 1000 }).unwrap();
                    t.vt_write(b"start\r\nneedle\r\nend\x1b[H");
                    let mut pane = Pane::for_terminal(t).unwrap();
                    ws.surface.copy = Some(CopyMode::enter("b1", &mut pane).unwrap());
                    install_test_mirror(ws, "b1", pane);
                    ws.surface.last_find = "needle".into();
                    ws.open_copy_find(false, window, cx);
                    let f = ws.surface.find.as_mut().unwrap();
                    f.restart(ws.terminals.get("b1").unwrap().pane.terminal().unwrap());
                    // A partial search can already have a match count.
                    f.busy = true;
                    assert_eq!(f.total, 1);
                    assert!(!f.can_step());
                    ws.find_key(
                        &KeyDownEvent {
                            keystroke: Keystroke::parse("enter").unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        },
                        window,
                        cx,
                    );
                    let f = ws.surface.find.as_ref().unwrap();
                    assert!(f.accept_when_ready && !f.ready_to_accept());
                    assert_eq!(ws.surface.copy.as_ref().unwrap().at(), Pos::new(0, 0));
                    ws.find_layout(window, cx);
                    let f = ws.surface.find.as_ref().unwrap();
                    assert!(f.ready_to_accept() && f.can_step());
                    assert_eq!(ws.surface.copy.as_ref().unwrap().at(), Pos::new(0, 0));
                })
                .unwrap();
            workspace
                .update(cx, |ws, _, _| {
                    assert!(ws.surface.find.is_none());
                    assert_eq!(ws.surface.copy.as_ref().unwrap().at(), Pos::new(0, 1));
                })
                .unwrap();
        });
    }

    #[test]
    fn copy_search_picks_the_next_match_from_the_cursor_in_either_direction() {
        let mut t = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 1000 }).unwrap();
        t.vt_write(b"needle 0\r\nneedle 1\r\nmid\r\nneedle 3\r\nneedle 4\r\nneedle 5\r\nend");
        let mut pane = Pane::for_terminal(t).unwrap();
        for (row, back, expected) in [(2, false, 3), (2, true, 1), (6, false, 0), (0, true, 5)] {
            let t = pane.terminal().unwrap();
            let mut search = Search::new(t).unwrap();
            search.set_needle(t, Some("needle")).unwrap();
            search.run(t).unwrap();
            let matches = search.matches(t).unwrap();
            let index = CopySearch::new(t, Pos::new(0, row), back).target(t, &matches);
            let anchor = super::MatchAnchor::new(t, &matches[index], index, 0, 0).unwrap();
            anchor.reveal(&mut pane);
            let t = pane.terminal().unwrap();
            let selected = anchor.snapshot(t).unwrap();
            assert_eq!(match_start(t, &selected), Some(Pos::new(0, expected)));
            let view = t.scrollbar().unwrap();
            assert!((view.offset..view.offset + view.len).contains(&expected));
        }
    }
}
