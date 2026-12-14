use std::{collections::HashMap, time::SystemTime};

use gpui_kit::Context;
use rex_core::{session, view::SessionView};
use serde_json::Value;

use super::{
    Command, SurfaceKey, Workspace,
    presenters::{Presenter, ResolvedScope},
    switching::NotificationRaise,
};
use crate::{
    activity::{Activity, TabStatus, TabStatusMark},
    attention::{PendingOutcomes, Store, TabEdit, TabFlags, UnreadHold},
};

/// Mark as Unread's key and menu row toggle: a tab that carries a done or
/// unread mark is cleared, and one that doesn't is marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkToggle {
    Mark,
    Clear,
}

pub(crate) fn mark_toggle(marked: bool) -> MarkToggle {
    if marked { MarkToggle::Clear } else { MarkToggle::Mark }
}

fn attention_target<'v>(
    view: SessionView<'v>,
    window: Option<&str>,
    block: Option<&str>,
    front: Option<&str>,
) -> Option<&'v str> {
    // A pane selects its containing tab; it has no unread flag of its own.
    if let Some(block) = block {
        let tab = view.window_of(block)?.id()?;
        return window.is_none_or(|window| window == tab).then_some(tab);
    }
    view.window(window.or(front)?)?.id()
}

// Local attention commands don't need a platform, a connection, or access to desktop settings.
pub(super) struct ShownTabAttention<'a> {
    view: SessionView<'a>,
    session: &'a str,
    front: Option<&'a str>,
    window_active: bool,
    settings: &'a crate::settings::Settings,
    activity: &'a Activity,
    outcomes: &'a mut HashMap<String, PendingOutcomes>,
    store: &'a mut Store,
    hold: &'a mut UnreadHold,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TabAttentionUpdate {
    Muted,
    Marked,
    Read(Vec<String>),
}

impl ShownTabAttention<'_> {
    pub(super) fn command(&mut self, cmd: Command) -> Option<TabAttentionUpdate> {
        match cmd {
            Command::MuteTab { window, muted } => {
                attention_target(self.view, window.as_deref(), None, self.front).map(|tab| self.set_mute(tab, muted))
            }
            Command::TabUnread { window, block, unread } => {
                attention_target(self.view, window.as_deref(), block.as_deref(), self.front)
                    .map(|tab| self.set_unread(tab, unread))
            }
            _ => None,
        }
    }

    fn set_mute(&mut self, tab: &str, muted: Option<bool>) -> TabAttentionUpdate {
        self.store.edit_tab(self.session, tab, TabEdit::Mute(muted), true);
        TabAttentionUpdate::Muted
    }

    fn set_unread(&mut self, tab: &str, unread: Option<bool>) -> TabAttentionUpdate {
        let blocks: Vec<_> =
            self.view.window(tab).into_iter().flat_map(|w| w.blocks()).filter_map(|b| b.id()).collect();
        let unread = unread.unwrap_or_else(|| {
            let flags = self.store.tab(self.session, tab);
            let seen = |block: &str| self.store.seen(self.session, block);
            let in_view = self.window_active && self.front == Some(tab);
            let marked = flags.unread
                || shown_tab_status(
                    self.activity,
                    self.settings,
                    tab,
                    &blocks,
                    flags,
                    self.outcomes.get(tab),
                    (!in_view).then_some(&seen),
                )
                .mark
                    == Some(TabStatusMark::Done);
            mark_toggle(marked) == MarkToggle::Mark
        });
        if unread {
            self.mark_unread(tab);
            TabAttentionUpdate::Marked
        } else {
            self.store.edit_tab(self.session, tab, TabEdit::Unread(false), true);
            for (block, at) in tab_outcome_times(self.activity, self.outcomes.get(tab), tab, &blocks) {
                self.store.see(self.session, block, at);
            }
            self.outcomes.remove(tab);
            TabAttentionUpdate::Read(blocks.into_iter().map(str::to_owned).collect())
        }
    }

    fn mark_unread(&mut self, tab: &str) {
        self.store.edit_tab(self.session, tab, TabEdit::Unread(true), true);
        if self.front == Some(tab) {
            self.hold.hold(tab);
        }
    }

    fn look_at(&mut self, tab: &str) {
        if self.hold.clears(tab) && self.store.tab(self.session, tab).unread {
            self.store.edit_tab(self.session, tab, TabEdit::Unread(false), false);
        }
    }
}

impl Workspace {
    /// What a session not on screen says in the palette's session row; see
    /// `activity::aggregate`. The shown session's tabs show their own.
    pub fn session_activity(&self, id: &str) -> Option<crate::activity::Record> {
        if id == self.shown_id() || !self.settings.show_activity_in_tabs {
            return None;
        }
        let seen = |b: &str| self.attention.seen(id, b);
        let eligible = |r: &crate::activity::Record| crate::notify::tab_shows_state(&self.settings, r.state);
        let blocks =
            || self.activity.terminals.iter().filter(move |(b, t)| t.session == id && !self.block_muted(id, b));
        let unseen =
            crate::attention::best_unseen_where(&self.activity, blocks().map(|(b, _)| b.as_str()), seen, eligible)
                .map(|(_, r)| r);
        let pending = self.session_outcomes.get(id).and_then(|pending| {
            pending.best(|p| {
                let a = &p.arrival;
                let muted = p
                    .closed_tab
                    .as_ref()
                    .map_or_else(|| self.block_muted(id, &a.block), |tab| self.attention.tab(id, tab).muted);
                !muted && a.record.is_unseen(seen(&a.block)) && eligible(&a.record)
            })
        });
        let live = blocks().flat_map(|(_, t)| t.records.values()).filter(|r| eligible(r));
        crate::activity::aggregate(live, higher_outcome(unseen, pending)).cloned()
    }

    /// Every tab's mark in a session of this host: from the view for the
    /// session on screen, and from the sidebar's copy of the other ones.
    pub(crate) fn session_tab_statuses(&self, session: &str) -> Vec<crate::activity::TabStatus> {
        if session == self.shown_id() {
            return session::windows(self.snapshot().raw()).map(|w| self.tab_status(w)).collect();
        }
        let Some(crate::sidebar::SessionTabsState::Loaded { tabs, .. }) = self.sidebar_state.tabs_of(session) else {
            return Vec::new();
        };
        tabs.iter().map(|t| self.cached_tab_status(session, t)).collect()
    }

    /// What a session other than the one on screen raises, which its row in
    /// the picker shows; see `activity::summary_mark`. The session on screen
    /// has no mark: its tabs are the ones the user is looking at.
    pub fn session_summary(&self, id: &str) -> Option<crate::activity::SummaryMark> {
        if id == self.shown_id() {
            return None;
        }
        crate::activity::summary_mark(self.session_tab_statuses(id))
    }

    /// Every tab's mark in every session except the one on screen, which the
    /// sidebar holds for the sessions whose tabs aren't in the view.
    fn other_tab_statuses(&self) -> impl Iterator<Item = crate::activity::TabStatus> + '_ {
        self.sessions.entries.iter().filter(|s| s.id != self.shown_id()).flat_map(|s| self.session_tab_statuses(&s.id))
    }

    /// What every session other than the one on screen raises together,
    /// which the session chip's dot carries.
    pub fn elsewhere_summary(&self) -> Option<crate::activity::SummaryMark> {
        crate::activity::summary_mark(self.other_tab_statuses())
    }

    /// What every tab in every session raises, which the Activity button's
    /// dot carries. A mark that has been seen is no mark, so the dot clears
    /// as they are seen.
    pub fn activity_summary(&self) -> Option<crate::activity::SummaryMark> {
        let shown = self.session_tab_statuses(self.shown_id());
        crate::activity::summary_mark(shown.into_iter().chain(self.other_tab_statuses()))
    }

    /// A finish or failure not yet looked at in the session being left
    /// stays on its row, with the pane it came from.
    pub(super) fn leave_outcomes(&mut self) {
        let outcomes = std::mem::take(&mut self.outcomes);
        // A session that's gone has no row to put it on.
        if self.sessions.position(self.shown_id()).is_none() {
            return;
        }
        for (w, pending) in outcomes {
            if self.tab_flags(&w).muted {
                continue;
            }
            for p in pending.into_pending() {
                let a = &p.arrival;
                if a.record.is_unseen(self.attention.seen(self.shown_id(), &a.block)) {
                    self.session_outcomes.entry(self.shown_id().to_owned()).or_default().note_pending(p);
                }
            }
        }
    }

    /// The session now shown had outcomes on its row; they move to the
    /// tabs they happened in, where they wait to be seen.
    pub(super) fn take_outcomes(&mut self) {
        let shown = self.shown_id().to_owned();
        let Some(pending) = self.session_outcomes.remove(&shown) else { return };
        let view = self.snapshot();
        // Place every outcome before noting any: the snapshot borrows the whole root.
        let placed: Vec<_> = pending
            .into_pending()
            .map(|p| {
                let tab = match p.closed_tab.as_deref() {
                    Some(tab) => view.window(tab),
                    None => view.window_of(&p.arrival.block),
                };
                (tab.and_then(|w| w.id()).map(str::to_owned), p)
            })
            .collect();
        for (w, p) in placed {
            if let Some(w) = w {
                self.outcomes.entry(w).or_default().note_pending(p);
            }
        }
    }

    /// Marks the shown session's tabs that hold a finish or failure not yet
    /// seen, from what the server holds, as one that arrives while running
    /// is marked. What the tab on screen holds counts as seen.
    pub(super) fn take_unseen(&mut self) {
        let session = self.shown_id().to_owned();
        if self.has_presenter_windows()
            && let Some((_, tab)) = self.attention_front()
        {
            let tab = tab.to_owned();
            self.remember_seen(&tab);
        }
        let view = self.snapshot();
        let in_view = self.attention_front().map(|(_, tab)| tab).filter(|tab| self.front_covers_tab(tab));
        let quiet = |w: &str| Some(w) == in_view;
        let marks = crate::attention::marks(&self.activity, view, quiet, |b| self.attention.seen(&session, b));
        for (w, reports) in marks.tabs {
            let pending = self.outcomes.entry(w).or_default();
            for p in reports.into_pending() {
                pending.note_pending(p);
            }
        }
        for (b, at) in marks.seen {
            self.attention.see(&session, &b, at);
        }
    }

    /// The same for a session off screen, whose row shows the most urgent.
    pub(super) fn take_session_unseen(&mut self, session: &str) {
        let mut pending = self.session_outcomes.remove(session).unwrap_or_default();
        let blocks = self
            .activity
            .terminals
            .iter()
            .filter(|(b, t)| t.session == session && !self.block_muted(session, b))
            .map(|(b, _)| b.as_str());
        pending.note_reports(&self.activity, blocks, |b| self.attention.seen(session, b));
        self.session_outcomes.insert(session.to_owned(), pending);
    }

    pub(crate) fn front_tab_counts_as_seen(&self) -> bool {
        // A notification can raise the window while it still shows another host.
        self.main_surface().window_active
            && !self
                .switches
                .host
                .as_ref()
                .is_some_and(|switch| switch.notification_raise == Some(NotificationRaise::Requested))
    }

    pub(super) fn attention_front(&self) -> Option<(Presenter, &str)> {
        for (&key, surface) in &self.parked_surfaces {
            if let SurfaceKey::Presenter(token) = key
                && surface.window_active
                && let Some(scope) = self.presenters.scope(token).and_then(|scope| scope.resolve_in(self.snapshot()))
            {
                let tab = match scope {
                    ResolvedScope::Tab(tab) | ResolvedScope::Layer { tab, .. } => tab,
                };
                return Some((Presenter::Window(token), tab));
            }
        }
        self.front_tab_counts_as_seen().then(|| self.main_tab_id().map(|tab| (Presenter::Main, tab))).flatten()
    }

    pub(super) fn presents_for_attention(&self, owner: Presenter, block: &str) -> bool {
        !self.has_presenter_windows() || self.surface_presents(owner, block)
    }

    fn front_covers_tab(&self, tab: &str) -> bool {
        self.attention_front().is_some_and(|(owner, front)| {
            front == tab
                && (!self.has_presenter_windows()
                    || self.snapshot().window(tab).is_some_and(|tab| {
                        tab.blocks().filter_map(|b| b.id()).all(|block| self.presents_for_attention(owner, block))
                    }))
        })
    }

    /// Seeing a pane clears its outcome, not an outcome from a pane in another window.
    pub(crate) fn remember_seen(&mut self, window_id: &str) {
        let Some(w) = self.snapshot().window(window_id) else { return };
        let shown = self.shown_id().to_owned();
        let owner = if self.has_presenter_windows() {
            let Some((owner, _)) = self.attention_front().filter(|(_, front)| *front == window_id) else { return };
            owner
        } else {
            Presenter::Main
        };
        let shown_blocks = w.blocks().filter_map(|b| b.id()).filter(|b| self.presents_for_attention(owner, b));
        let seen = crate::attention::newly_seen(&self.activity, shown_blocks, |b| self.attention.seen(&shown, b));
        if self.front_covers_tab(window_id) {
            self.outcomes.remove(window_id);
            self.look_at_tab(window_id);
        }
        for (b, at) in seen {
            self.attention.see(&shown, &b, at);
        }
    }

    /// What the user set on a tab of the session on screen.
    pub fn tab_flags(&self, window_id: &str) -> crate::attention::TabFlags {
        self.attention.tab(self.shown_id(), window_id)
    }

    /// Whether a tab carries the done or unread mark that Mark as Read
    /// clears. A tab can hold an unread flag beside a live state, so the
    /// flag counts too.
    pub(crate) fn tab_marked(&self, session: &str, window_id: &str) -> bool {
        if self.attention.tab(session, window_id).unread {
            return true;
        }
        if session == self.shown_id() {
            return session::windows(self.snapshot().raw())
                .find(|w| w["window_id"].as_str() == Some(window_id))
                .is_some_and(|w| self.tab_status(w).mark == Some(TabStatusMark::Done));
        }
        self.sidebar_state
            .cached_tab(session, window_id)
            .is_some_and(|tab| self.cached_tab_status(session, tab).mark == Some(TabStatusMark::Done))
    }

    /// Marks a tab's done or unread mark as read, as showing the tab does:
    /// its unread flag goes, and what its terminals last finished or failed
    /// counts as seen.
    pub(crate) fn mark_tab_read(&mut self, session: &str, window_id: &str, cx: &mut Context<Self>) {
        if session == self.shown_id() {
            let update = self.shown_tab_attention().set_unread(window_id, Some(false));
            self.finish_tab_attention(update, cx);
            return;
        }
        let blocks = match self.sidebar_state.tabs_of(session) {
            Some(crate::sidebar::SessionTabsState::Loaded { tabs, .. }) => {
                tabs.iter().find(|t| t.id == window_id).map(|t| t.blocks.clone()).unwrap_or_default()
            }
            _ => Vec::new(),
        };
        self.modify_attention_tab(session, window_id, TabEdit::Unread(false));
        self.badge_acknowledge(session, blocks.iter().map(String::as_str), cx);
        for block in &blocks {
            if let Some(at) = self.activity.terminals.get(block).and_then(|t| t.newest_outcome()) {
                self.attention.see(session, block, at);
            }
        }
        if let Some(pending) = self.session_outcomes.get_mut(session) {
            pending.retain(|p| !p.belongs_to(window_id, |block| blocks.iter().any(|b| b == block)));
        }
    }

    /// The Mark as Unread key's action: it reads Mark as Read on a tab that
    /// carries a done or unread mark, and clears it there.
    pub(crate) fn toggle_unread(&mut self, window_id: Option<String>, cx: &mut Context<Self>) {
        let Some(w) = self.tab_or_front(window_id) else { return };
        let session = self.shown_id().to_owned();
        match super::mark_toggle(self.tab_marked(&session, &w)) {
            super::MarkToggle::Clear => self.mark_tab_read(&session, &w, cx),
            super::MarkToggle::Mark => self.mark_unread(Some(w)),
        }
    }

    pub(super) fn shown_tab_attention(&mut self) -> ShownTabAttention<'_> {
        ShownTabAttention {
            view: self.displayed.snapshot(),
            session: self.displayed.shown_id(),
            front: self.surface.selected_tab_in(self.displayed.snapshot()),
            window_active: self.main_tab_id().is_some_and(|tab| self.front_covers_tab(tab)),
            settings: &self.settings,
            activity: &self.activity,
            outcomes: &mut self.outcomes,
            store: &mut self.attention,
            hold: &mut self.unread_hold,
        }
    }

    pub(super) fn finish_tab_attention(&self, update: TabAttentionUpdate, cx: &mut Context<Self>) {
        match update {
            TabAttentionUpdate::Muted => crate::badge::refresh_badge(cx),
            TabAttentionUpdate::Read(blocks) => {
                self.badge_acknowledge(self.shown_id(), blocks.iter().map(String::as_str), cx)
            }
            TabAttentionUpdate::Marked => {}
        }
    }

    /// What the user set on a tab of any session.
    pub fn attention_tab(&self, session: &str, window_id: &str) -> crate::attention::TabFlags {
        self.attention.tab(session, window_id)
    }

    pub(crate) fn modify_attention_tab(&mut self, session: &str, window: &str, edit: TabEdit) {
        let was_muted = self.attention.tab(session, window).muted;
        self.attention.edit_tab(session, window, edit, true);
        if was_muted != self.attention.tab(session, window).muted && session != self.shown_id() {
            self.take_session_unseen(session);
        }
    }

    /// The tab that holds `block` in `session`: from the view on screen, or
    /// from the sidebar's copy of another session's tabs.
    pub(crate) fn window_of_block(&self, session: &str, block: &str) -> Option<String> {
        if session == self.shown_id() {
            return self.snapshot().window_of(block).and_then(|w| w.id()).map(str::to_owned);
        }
        let Some(crate::sidebar::SessionTabsState::Loaded { tabs, .. }) = self.sidebar_state.tabs_of(session) else {
            return None;
        };
        tabs.iter().find(|t| t.blocks.iter().any(|b| b == block)).map(|t| t.id.clone())
    }

    /// Whether `block` is in a muted tab, which raises nothing about it.
    pub fn block_muted(&self, session: &str, block: &str) -> bool {
        if !self.attention.has_muted_tabs(session) {
            return false;
        }
        self.window_of_block(session, block).is_some_and(|w| self.attention.tab(session, &w).muted)
    }

    /// The tab a menu named, else the one in front.
    fn tab_or_front(&self, window_id: Option<String>) -> Option<String> {
        window_id.or_else(|| self.main_tab_id().map(str::to_owned))
    }

    /// Mutes alerts from the tab without changing what has been seen.
    pub(crate) fn toggle_mute(&mut self, window_id: Option<String>, cx: &mut Context<Self>) {
        let Some(w) = self.tab_or_front(window_id) else { return };
        let session = self.shown_id().to_owned();
        self.modify_attention_tab(&session, &w, TabEdit::Mute(None));
        crate::badge::refresh_badge(cx);
    }

    /// Marks the tab as unread. The tab in front keeps the mark until it
    /// has been left and chosen again; marking it would mean nothing if
    /// looking at it, as it is now, cleared it at once.
    pub(crate) fn mark_unread(&mut self, window_id: Option<String>) {
        let Some(w) = self.tab_or_front(window_id) else { return };
        self.shown_tab_attention().mark_unread(&w);
    }

    /// The tab in front of an active window has been looked at: an unread
    /// mark on it goes, unless it is the one held.
    pub(crate) fn look_at_tab(&mut self, window_id: &str) {
        self.shown_tab_attention().look_at(window_id);
    }

    /// Lets go of the held unread tab once another is in front.
    pub(crate) fn release_unread_hold(&mut self, front: Option<&str>) {
        self.unread_hold.front(front);
    }

    pub(crate) fn tab_status(&self, window: &Value) -> TabStatus {
        let Some(id) = window["window_id"].as_str() else { return TabStatus::default() };
        let in_view = self.front_covers_tab(id);
        let blocks: Vec<&str> = session::window_blocks(window).filter_map(|b| b["block_id"].as_str()).collect();
        let seen = |block: &str| self.attention.seen(self.shown_id(), block);
        shown_tab_status(
            &self.activity,
            &self.settings,
            id,
            &blocks,
            self.tab_flags(id),
            self.outcomes.get(id),
            (!in_view).then_some(&seen),
        )
    }

    pub(crate) fn cached_tab_status(&self, session: &str, tab: &crate::sidebar::CachedTab) -> TabStatus {
        let window_id = &tab.id;
        let flags = self.attention.tab(session, window_id);
        let seen = |block: &str| self.attention.seen(session, block);
        let pending = self.session_outcomes.get(session).and_then(|pending| {
            pending.best(|p| {
                let a = &p.arrival;
                p.belongs_to(window_id, |block| tab.blocks.iter().any(|b| b == block))
                    && a.record.is_unseen(seen(&a.block))
                    && crate::notify::tab_shows_state(&self.settings, a.record.state)
            })
        });
        tab.status(&self.activity, &self.settings, flags, pending, seen)
    }

    /// The activities shown on a tab row or pill: either every active process
    /// (up to 4) or just the single most urgent state, respecting
    /// `show_activity_in_tabs` and per-event rules.
    pub fn tab_activities(&self, window: &Value) -> Vec<crate::activity::Record> {
        let Some(id) = window["window_id"].as_str() else { return Vec::new() };
        if self.tab_flags(id).muted {
            return Vec::new();
        }
        let blocks: Vec<&str> = session::window_blocks(window).filter_map(|b| b["block_id"].as_str()).collect();
        self.tab_records(&blocks, self.tab_outcome(id, &blocks))
    }

    /// The progress a tab of the session on screen shows; see
    /// `activity::progress`.
    pub fn tab_progress(&self, window: &Value) -> Option<crate::activity::Progress> {
        let id = window["window_id"].as_str()?;
        if self.tab_flags(id).muted {
            return None;
        }
        let blocks: Vec<&str> = session::window_blocks(window).filter_map(|b| b["block_id"].as_str()).collect();
        self.blocks_progress(&blocks, self.tab_outcome(id, &blocks))
    }

    /// What the sidebar row of a tab in a session off screen shows, as
    /// [`Self::tab_activities`] and [`Self::tab_progress`] do for the one on
    /// screen. Its finishes and failures wait on the session's row instead.
    pub fn cached_tab_activity(
        &self,
        session: &str,
        window_id: &str,
    ) -> (Vec<crate::activity::Record>, Option<crate::activity::Progress>) {
        let Some(tab) = self.sidebar_state.cached_tab(session, window_id) else { return (Vec::new(), None) };
        if self.attention.tab(session, window_id).muted {
            return (Vec::new(), None);
        }
        (
            self.activity.tab_records(&self.settings, &tab.blocks, None),
            self.activity.blocks_progress(&self.settings, &tab.blocks, None),
        )
    }

    pub(crate) fn tab_records(
        &self,
        blocks: &[&str],
        outcome: Option<&crate::activity::Record>,
    ) -> Vec<crate::activity::Record> {
        self.activity.tab_records(&self.settings, blocks, outcome)
    }

    /// Takes every program in the tab, not only the ones its badges stand
    /// for, so a percentage under a parent record still shows.
    pub(crate) fn blocks_progress(
        &self,
        blocks: &[&str],
        outcome: Option<&crate::activity::Record>,
    ) -> Option<crate::activity::Progress> {
        self.activity.blocks_progress(&self.settings, blocks, outcome)
    }

    fn tab_outcome(&self, window_id: &str, blocks: &[&str]) -> Option<&crate::activity::Record> {
        if self.front_covers_tab(window_id) {
            return None;
        }
        let seen = |b: &str| self.attention.seen(self.shown_id(), b);
        let eligible = |r: &crate::activity::Record| crate::notify::tab_shows_state(&self.settings, r.state);
        let unseen =
            crate::attention::best_unseen_where(&self.activity, blocks.iter().copied(), seen, eligible).map(|(_, r)| r);
        let pending = pending_tab_outcome(self.outcomes.get(window_id), window_id, blocks, &self.settings, &seen);
        higher_outcome(unseen, pending)
    }
}

type SeenAt<'a> = dyn Fn(&str) -> Option<SystemTime> + 'a;

fn shown_tab_status(
    activity: &Activity,
    settings: &crate::settings::Settings,
    tab: &str,
    blocks: &[&str],
    flags: TabFlags,
    pending: Option<&PendingOutcomes>,
    seen: Option<&SeenAt<'_>>,
) -> TabStatus {
    let pending = seen.and_then(|seen| pending_tab_outcome(pending, tab, blocks, settings, seen));
    activity.tab_status(settings, blocks.iter().copied(), flags, pending, |block, record| {
        seen.is_some_and(|seen| record.is_unseen(seen(block)))
    })
}

fn tab_outcome_times<'a>(
    activity: &'a Activity,
    pending: Option<&'a PendingOutcomes>,
    tab: &'a str,
    blocks: &'a [&'a str],
) -> impl Iterator<Item = (&'a str, SystemTime)> {
    let live = blocks.iter().filter_map(|&block| Some((block, activity.terminals.get(block)?.newest_outcome()?)));
    let pending = pending.into_iter().flat_map(PendingOutcomes::iter).filter_map(move |p| {
        p.belongs_to(tab, |block| blocks.contains(&block)).then_some((p.arrival.block.as_str(), p.arrival.record.at?))
    });
    live.chain(pending)
}

fn pending_tab_outcome<'a>(
    pending: Option<&'a PendingOutcomes>,
    tab: &str,
    blocks: &[&str],
    settings: &crate::settings::Settings,
    seen: &SeenAt<'_>,
) -> Option<&'a crate::activity::Record> {
    pending?.best(|p| {
        let a = &p.arrival;
        p.belongs_to(tab, |block| blocks.contains(&block))
            && a.record.is_unseen(seen(&a.block))
            && crate::notify::tab_shows_state(settings, a.record.state)
    })
}

fn higher_outcome<'a>(
    unseen: Option<&'a crate::activity::Record>,
    pending: Option<&'a crate::activity::Record>,
) -> Option<&'a crate::activity::Record> {
    pending.into_iter().chain(unseen).max_by_key(|r| r.state)
}

#[cfg(test)]
mod tests;
