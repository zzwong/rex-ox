//! The Activity list: every program that has said what it's doing, in every
//! session on this host. The eye opens it as a popover under itself in the
//! Above and Below layouts, and in the sidebar in the Left and Right ones.

mod sidebar;
pub(crate) use sidebar::SidebarActivity;

use std::{
    collections::HashMap,
    time::{Instant, SystemTime},
};

use gpui_kit::{
    component::input::{Input, InputEvent, InputState},
    prelude::*,
    *,
};
use rex_core::session;

use crate::icons::{IconName, icon, sized};

use crate::{
    activity::{self, Grouping, Record, State, TabMark, TabStatusMark},
    keybind::Keymap,
    keys::{self, Physical},
    motion::Style,
    popover::{self, Reveal},
    status_motion::working_dots,
    theme::{Theme, alpha, color},
    tooltip,
    workspace::{Command, Workspace, shortcut_with_physical},
};

const WIDTH: f32 = 320.0;
const PAD: f32 = 5.0;
const ROW_PAD_X: f32 = 9.0;
const ROW_COLUMN_GAP: f32 = 9.0;
const TITLE_ITEM_GAP: f32 = 6.0;
/// The size a row's name is drawn at in the popover, which is the interface's.
/// The sidebar draws the same rows at its own text size, so every length in a
/// row and a heading is written against this and scaled by [`Scale`].
const TEXT: f32 = 13.0;
/// The host header over a session's rows, and a group's or session's heading.
const HOST_H: f32 = 28.0;
const HEADER_H: f32 = 26.0;
/// The two lines, which give the row a height the clip and the highlight can
/// count on whatever the font's line height turns out to be.
const TITLE_H: f32 = 20.0;
const DETAIL_H: f32 = 17.0;
/// Space over the row's first line, between the two lines, and under the last.
const TOP: f32 = 8.0;
const LINE_GAP: f32 = 1.0;
const BOTTOM: f32 = 2.0;
/// A row's two lines of text and the room over and under them.
const ROW_H: f32 = TOP + TITLE_H + LINE_GAP + DETAIL_H + BOTTOM;
/// What a message chip, or the box a waiting program's message sits in, adds.
const CHIP_H: f32 = 28.0;
const BOX_H: f32 = 54.0;
/// The text under the name, the time beside it, a message, and a badge.
const DETAIL_TEXT: f32 = 11.5;
const TIME_TEXT: f32 = 11.0;
const MESSAGE_TEXT: f32 = 11.0;
const BADGE_TEXT: f32 = 10.5;
const EMPTY_H: f32 = 40.0;
const FIELD_H: f32 = 30.0;
/// Space kept between the popover and the window's bottom edge.
const BOTTOM_ROOM: f32 = 24.0;
/// With nothing reporting, as the Rex app says it.
pub(crate) const EMPTY: &str = "No processes are reporting activity";

pub struct ActivityPanel {
    pub filter: Entity<InputState>,
    pub reveal: Reveal,
    pub selected: usize,
    scroll: ScrollHandle,
    reveal_selection: bool,
    pub(crate) has_elapsed_labels: bool,
    _subscription: Subscription,
}

/// The tab a row's program runs in, as the tab strip draws it.
#[derive(Clone)]
pub(crate) struct TabView {
    pub window: String,
    pub name: String,
    pub icons: Vec<Option<TabMark>>,
    pub mark: Option<TabStatusMark>,
    /// The tab is the one in front of its session.
    pub front: bool,
    /// The pane the tab reports in front, used for row selection.
    pub front_block: Option<String>,
    has_focused_pane: bool,
    /// The tab's place in its session.
    pub index: usize,
}

/// One row: a program's record and the tab it runs in.
#[derive(Clone)]
pub(crate) struct Line {
    pub session: String,
    pub block: String,
    /// The record's ID in its terminal, which tells two programs in one tab apart.
    pub id: String,
    pub record: Record,
    /// What the row says under the tab's name.
    pub detail: String,
    pub tab: Option<TabView>,
}

impl Line {
    /// The row the list highlights: the program in front of the tab in front.
    pub(crate) fn in_front(&self) -> bool {
        self.tab.as_ref().is_some_and(|t| t.front && t.front_block.as_deref().is_none_or(|b| b == self.block))
    }

    fn title(&self) -> &str {
        self.tab.as_ref().map_or_else(|| self.record.name(), |tab| tab.name.as_str())
    }

    // The detail and message can contain arbitrary text from a program.
    fn option_label(&self) -> String {
        format!("{} · {}", self.title(), self.record.state.heading())
    }

    /// What the program says it's doing, when it says anything.
    fn message(&self) -> Option<String> {
        self.record.msg.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(str::to_owned)
    }
}

/// A heading and the rows under it.
pub(crate) struct Group {
    /// The host over the heading, when more than one host has rows.
    pub host: Option<(String, IconName)>,
    pub heading: String,
    /// The state the heading names, when the list groups by priority.
    pub state: Option<State>,
    pub lines: Vec<Line>,
}

fn visible_activity<'a>(
    activity: &'a activity::Activity,
    settings: &crate::settings::Settings,
    keep: impl Fn(&activity::Entry<'a>) -> bool,
) -> Vec<(State, Vec<activity::Entry<'a>>)> {
    let mut groups = activity.overview_with_idle(settings.include_idle_processes, |entry| {
        crate::notify::activity_state_enabled(settings, entry.record.state) && keep(entry)
    });
    activity::summarize_entries(&mut groups, settings.show_each_process_in_tabs);
    groups
}

/// Space between Activity rows. Each row is a filled card, so the gap has to
/// read as a break between two cards rather than a seam.
const ROW_GAP: f32 = 6.0;

pub(crate) fn row_gap(index: usize) -> Pixels {
    if index == 0 { px(0.0) } else { px(ROW_GAP) }
}

fn program_label(entry: &activity::Entry<'_>, repeated: bool) -> String {
    let name = entry.record.name();
    if repeated {
        let id = if entry.id.is_empty() { "main status" } else { entry.id };
        format!("{name} ({id})")
    } else {
        name.to_owned()
    }
}

/// How a row draws: on the popover's selection pill, or as a sidebar row of
/// the tab in front, with the pointer's wash when it has one.
#[derive(Clone, Copy, Default)]
pub(crate) struct RowStyle {
    /// The row is on the accent: its text is in the accent's ink.
    pub lit: bool,
    pub fill: Option<Hsla>,
    pub hover: Option<Hsla>,
}

/// The size the list is drawn at. The popover uses the interface's size; the
/// sidebar passes its own setting, so the list there keeps the popover's
/// rhythm instead of a fixed row height that suits neither end of the setting.
#[derive(Clone, Copy)]
pub(crate) struct Scale(f32);

impl Scale {
    /// The size the interface's own text is drawn at.
    pub(crate) const UI: Self = Self(1.0);

    /// The scale for a row's name drawn `text` high.
    pub(crate) fn of(text: f32) -> Self {
        Self(text / TEXT)
    }

    /// A length in the row's proportions.
    fn len(self, base: f32) -> Pixels {
        px(base * self.0)
    }

    /// Text that is `base` high at the interface's size.
    pub(crate) fn text(self, base: f32) -> Pixels {
        px(base * self.0)
    }

    fn title_h(self) -> Pixels {
        self.len(TITLE_H)
    }

    fn detail_h(self) -> Pixels {
        self.len(DETAIL_H)
    }

    pub(crate) fn row(self, line: &Line, grouping: Grouping) -> Pixels {
        self.len(ROW_H + extra(line.record.state, grouping, line.message().as_deref()))
    }
}

/// What a row adds below its two lines of text, if anything.
fn extra(state: State, grouping: Grouping, msg: Option<&str>) -> f32 {
    match (grouping, state) {
        (Grouping::Priority, State::Blocked) => BOX_H,
        (Grouping::Priority, State::Working) if msg.is_some() => CHIP_H,
        _ => 0.0,
    }
}

/// The index of the row of the tab in front: the program that tab shows, or
/// else its first one.
pub(crate) fn front_line(groups: &[Group]) -> usize {
    let mut first = None;
    for (i, line) in groups.iter().flat_map(|g| &g.lines).enumerate() {
        if line.in_front() {
            return i;
        }
        if first.is_none() && line.tab.as_ref().is_some_and(|t| t.front) {
            first = Some(i);
        }
    }
    first.unwrap_or(0)
}

fn clamp_selection(selected: usize, count: usize) -> usize {
    selected.min(count.saturating_sub(1))
}

fn activity_shortcut(
    k: &Keystroke,
    physical: Option<Physical>,
    keys: &Keymap,
    filter_focused: bool,
) -> Option<Command> {
    shortcut_with_physical(k, physical, keys).filter(|cmd| match cmd {
        Command::OpenPalette | Command::OpenSessions | Command::OpenAnything => true,
        Command::DismissNotice | Command::ShowActivity => filter_focused,
        _ => false,
    })
}

impl Workspace {
    pub fn toggle_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_palette_focus_change(window, cx, |ws, window, cx| {
            ws.sync_narrow_sidebar(crate::chrome::frame_viewport(window).width.as_f32());
            let sidebar = ws.settings.toolbar_layout.has_sidebar();
            let open = if sidebar {
                ws.activity_sidebar && ws.sidebar_open
            } else {
                ws.activity_panel.as_ref().is_some_and(|p| !p.reveal.closing)
            };
            if open {
                ws.close_activity(window, cx);
            } else {
                ws.after_palette_closed(window, cx, |ws, window, cx| {
                    if sidebar {
                        ws.open_sidebar_activity(window, cx);
                    } else {
                        ws.open_activity(window, cx);
                    }
                });
            }
        });
    }

    /// Whether the Activity list is open, as a popover or in the sidebar.
    pub fn activity_open(&self) -> bool {
        (self.activity_sidebar && self.sidebar_open) || self.activity_panel.as_ref().is_some_and(|p| !p.reveal.closing)
    }

    /// The popover under the eye, for the layouts without a sidebar.
    fn open_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_switcher(window, cx);
        self.close_tab_menu(cx);
        if self.surface.find.is_some() {
            self.close_find(window, cx);
        }
        self.activity_sidebar = false;
        let selected = front_line(&self.activity_groups(cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        filter.update(cx, |i, cx| i.focus(window, cx));
        let subscription = cx.subscribe_in(&filter, window, |ws, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => {
                let front = front_line(&ws.activity_groups(cx));
                if let Some(p) = ws.activity_panel.as_mut() {
                    p.selected = front;
                    p.reveal_selection = true;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => ws.activity_accept(window, cx),
            _ => {}
        });
        self.activity_panel = Some(ActivityPanel {
            filter,
            reveal: Reveal::opening(),
            selected,
            scroll: ScrollHandle::new(),
            reveal_selection: true,
            has_elapsed_labels: false,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Side layouts keep the session tree and Activity independently scrollable.
    fn open_sidebar_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_switcher(window, cx);
        self.close_tab_menu(cx);
        if self.surface.find.is_some() {
            self.close_find(window, cx);
        }
        self.reveal_sidebar(window, cx);
        self.activity_panel = None;
        self.sidebar_activity.splitting = !self.activity_sidebar && !self.sidebar_activity.expanded;
        self.activity_sidebar = true;
        self.sidebar_activity.reveal();
        self.activity_focus.focus(window, cx);
        cx.notify();
    }

    pub fn view_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.after_palette_closed(window, cx, Self::focus_activity);
    }

    fn focus_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_narrow_sidebar(crate::chrome::frame_viewport(window).width.as_f32());
        if self.activity_sidebar && self.sidebar_open {
            self.open_sidebar_activity(window, cx);
        } else if let Some(panel) = self.activity_panel.as_ref().filter(|p| !p.reveal.closing) {
            panel.filter.update(cx, |filter, cx| filter.focus(window, cx));
        } else if self.settings.toolbar_layout.has_sidebar() {
            self.open_sidebar_activity(window, cx);
        } else {
            self.open_activity(window, cx);
        }
    }

    /// Opens the list grouped this way, or regroups it when it's open.
    pub fn show_activity_by(&mut self, grouping: Grouping, window: &mut Window, cx: &mut Context<Self>) {
        self.after_palette_closed(window, cx, |ws, window, cx| {
            ws.set_activity_grouping(grouping, cx);
            ws.focus_activity(window, cx);
        });
    }

    fn set_activity_grouping(&mut self, grouping: Grouping, cx: &mut Context<Self>) {
        self.activity_grouping = grouping;
        let front = front_line(&self.activity_groups(cx));
        if let Some(p) = self.activity_panel.as_mut() {
            p.selected = front;
            p.reveal_selection = true;
        }
        cx.notify();
    }

    pub fn close_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let closing = self.activity_panel.as_mut().filter(|p| !p.reveal.closing);
        let sidebar = std::mem::take(&mut self.activity_sidebar);
        let mut had_focus = sidebar && self.activity_focus.is_focused(window);
        if let Some(panel) = closing {
            had_focus |= panel.filter.read(cx).focus_handle(cx).is_focused(window);
            panel.reveal.close();
        } else if !sidebar {
            return;
        }
        if had_focus {
            self.surface.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn tab_of(&self, session: &str, block: &str) -> Option<TabView> {
        let icon_limit = self.settings.show_tab_icons;
        if session == self.shown_id() {
            let snapshot = self.snapshot();
            let active = self.main_tab_id();
            for (i, w) in session::windows(snapshot.raw()).enumerate() {
                let blocks = || session::window_blocks(w).filter_map(|b| b["block_id"].as_str());
                if !blocks().any(|b| b == block) {
                    continue;
                }
                let id = w["window_id"].as_str().unwrap_or_default();
                let front_block = w["focused_block_id"].as_str();
                let focused = front_block.filter(|id| !id.is_empty() && blocks().any(|b| b == *id));
                return Some(TabView {
                    window: id.to_owned(),
                    name: self.window_name(w, i),
                    icons: self.window_tab_icons(w, icon_limit),
                    mark: self.tab_status(w).mark,
                    front: active == Some(id),
                    front_block: front_block.map(str::to_owned),
                    has_focused_pane: focused.is_some(),
                    index: i,
                });
            }
            return None;
        }
        let crate::sidebar::SessionTabsState::Loaded { tabs, .. } = self.sidebar_state.tabs_of(session)? else {
            return None;
        };
        for (i, t) in tabs.iter().enumerate() {
            if !t.blocks.iter().any(|b| b == block) {
                continue;
            }
            let focused =
                t.focused_block_id.as_deref().filter(|id| !id.is_empty() && t.blocks.iter().any(|b| b == *id));
            return Some(TabView {
                window: t.id.clone(),
                name: t.name_after_handoff(i, &self.activity, self.settings.prefer_generated),
                icons: self.cached_tab_icons(t, icon_limit),
                mark: self.cached_tab_status(session, t).mark,
                front: false,
                front_block: t.focused_block_id.clone(),
                has_focused_pane: focused.is_some(),
                index: i,
            });
        }
        None
    }

    fn activity_entry_visible(&self, entry: &activity::Entry<'_>) -> bool {
        // A report can outlive its place in a tab. Keep it in Activity's
        // store, but a loaded view decides whether it gets a row.
        self.terminal_presence(entry.session, entry.block) != Some(false)
            && !self.block_muted(entry.session, entry.block)
    }

    pub(crate) fn first_activity_tab(&self) -> Option<(String, String)> {
        visible_activity(&self.activity, &self.settings, |e| self.activity_entry_visible(e))
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .find_map(|e| self.window_of_block(e.session, e.block).map(|tab| (e.session.to_owned(), tab)))
    }

    /// The rows the filter lets through, under their headings: by state in
    /// [`activity::GROUPS`] order, or by session with this one first.
    pub(crate) fn activity_groups(&self, cx: &App) -> Vec<Group> {
        let query =
            self.activity_panel.as_ref().map(|p| p.filter.read(cx).value().trim().to_lowercase()).unwrap_or_default();
        let grouping = self.activity_grouping;
        let name_of = |session: &str| self.session_name(session);
        let by_state = visible_activity(&self.activity, &self.settings, |e| {
            if !self.activity_entry_visible(e) {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let r = e.record;
            let tab = self.tab_of(e.session, e.block).map(|t| t.name).unwrap_or_default();
            let session = name_of(e.session);
            [Some(r.name()), r.title.as_deref(), r.msg.as_deref(), Some(e.id), Some(&tab), Some(&session)]
                .into_iter()
                .flatten()
                .any(|t| t.to_lowercase().contains(&query))
        });
        let mut names = HashMap::new();
        for e in by_state.iter().flat_map(|(_, entries)| entries) {
            *names.entry((e.session, e.block, e.record.name())).or_insert(0) += 1;
        }
        let line = |e: &activity::Entry| {
            let program = program_label(e, names[&(e.session, e.block, e.record.name())] > 1);
            let detail = activity::detail(e.record, &name_of(e.session), grouping);
            Line {
                session: e.session.to_owned(),
                block: e.block.to_owned(),
                id: e.id.to_owned(),
                record: e.record.clone(),
                detail: format!("{program} · {detail}"),
                tab: self.tab_of(e.session, e.block),
            }
        };
        if grouping == Grouping::Priority {
            return by_state
                .iter()
                .map(|(state, entries)| Group {
                    host: None,
                    heading: state.heading().to_owned(),
                    state: Some(*state),
                    lines: entries.iter().map(line).collect(),
                })
                .collect();
        }
        // Every row comes from this host; it gets a header once another host
        // shares the sidebar.
        let hosts = self.sidebar_hosts();
        let host = hosts.iter().find(|h| h.is_current).map(|h| (h.name.clone(), h.icon));
        let multi_host = hosts.len() > 1;
        let session_rank = |s: &str| {
            if s == self.shown_id() { 0 } else { self.sessions.position(s).map_or(usize::MAX, |i| i + 1) }
        };
        let rows = by_state
            .iter()
            .flat_map(|(_, entries)| entries)
            .map(|e| {
                let place = activity::Place {
                    host: host.as_ref().map(|(name, _)| name.clone()).unwrap_or_default(),
                    host_rank: 0,
                    session: e.session.to_owned(),
                    session_rank: session_rank(e.session),
                    tab: self.tab_of(e.session, e.block).map_or(usize::MAX, |t| t.index),
                };
                (place, e.clone())
            })
            .collect();
        let mut last: Option<String> = None;
        activity::by_session(rows)
            .into_iter()
            .map(|s| {
                let header = multi_host
                    .then(|| s.host.clone())
                    .filter(|h| last.as_ref() != Some(h))
                    .map(|h| (h, host.as_ref().map_or(IconName::Server, |(_, icon)| *icon)));
                last = Some(s.host.clone());
                Group {
                    host: header,
                    heading: self.session_name(&s.session),
                    state: None,
                    lines: s.entries.iter().map(line).collect(),
                }
            })
            .collect()
    }

    fn flat_lines(&self, cx: &App) -> Vec<Line> {
        self.activity_groups(cx).into_iter().flat_map(|g| g.lines).collect()
    }

    fn activity_accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lines = self.flat_lines(cx);
        let Some(line) = self
            .activity_panel
            .as_ref()
            .filter(|p| !p.reveal.closing)
            .and_then(|p| lines.get(clamp_selection(p.selected, lines.len())))
            .filter(|line| line.tab.is_some())
        else {
            return;
        };
        self.close_activity(window, cx);
        self.go_to_program(&line.session, &line.block, cx);
    }

    /// Brings a program's pane to the front, in whichever session it is.
    pub fn go_to_program(&mut self, session: &str, block: &str, cx: &mut Context<Self>) {
        if session == self.shown_id() {
            self.go_to_block(block, cx);
            return;
        }
        self.switch_to_place(session.to_owned(), Some(crate::anything::Aim::Pane(block.to_owned())));
    }

    fn activity_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let shortcut = shortcut_with_physical(k, keys::current_physical(), &self.keys);
        if let Some(Command::HighlightListRow(down)) = shortcut {
            self.activity_move(if down { 1 } else { -1 }, cx);
            cx.stop_propagation();
            return;
        }
        // The filter owns the keys, including shortcuts that leave it open.
        if let Some(cmd) = activity_shortcut(k, keys::current_physical(), &self.keys, true) {
            if !matches!(cmd, Command::DismissNotice | Command::ShowActivity) {
                self.close_activity(window, cx);
            }
            self.command_in(cmd, window, cx);
            cx.stop_propagation();
            return;
        }
        let by: isize = match k.key.as_str() {
            "escape" => {
                self.close_activity(window, cx);
                cx.stop_propagation();
                return;
            }
            "down" => 1,
            "up" => -1,
            "j" if crate::palette::vim_motion(k, self.settings.vim_list_motions) => 1,
            "k" if crate::palette::vim_motion(k, self.settings.vim_list_motions) => -1,
            _ => return,
        };
        self.activity_move(by, cx);
        cx.stop_propagation();
    }

    pub(crate) fn sidebar_activity_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if let Some(cmd) = activity_shortcut(k, keys::current_physical(), &self.keys, false) {
            self.command_in(cmd, window, cx);
            cx.stop_propagation();
            return;
        }
        match k.key.as_str() {
            "escape" => self.close_activity(window, cx),
            "enter" if k.modifiers.control => self.toggle_activity_height(window, cx),
            "enter" if k.modifiers == Modifiers::default() => self.accept_sidebar_activity(window, cx),
            "up" | "down" if k.modifiers == Modifiers::default() => {
                self.move_sidebar_activity(if k.key == "down" { 1 } else { -1 }, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub fn activity_move(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.flat_lines(cx).len();
        if let Some(p) = self.activity_panel.as_mut()
            && count > 0
        {
            let selected = clamp_selection(p.selected, count);
            p.selected = (selected as isize + by).rem_euclid(count as isize) as usize;
            p.reveal_selection = true;
        }
        cx.notify();
    }

    /// One row, as either surface draws it: the tab's icon with its mark, the
    /// tab's name over what the row says, and the tab's activity beside them.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn activity_row(
        &mut self,
        line: &Line,
        style: RowStyle,
        grouping: Grouping,
        keep_open: bool,
        scale: Scale,
        step: Pixels,
        show_artwork: bool,
        side: tooltip::Side,
        wall: SystemTime,
        theme: &Theme,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let r = line.record.clone();
        let lit = style.lit;
        let on_accent = theme.on_accent();
        let ink = if lit { on_accent } else { color(theme.text) };
        let soft = if lit { on_accent.opacity(0.8) } else { color(theme.muted) };
        let chip = if lit { on_accent.opacity(0.16) } else { alpha(theme.text, 0.07) };
        let box_bg = if lit { on_accent.opacity(0.14) } else { alpha(theme.text, 0.05) };
        let waiting = if lit { on_accent } else { color(theme.accent) };
        let badge = if lit { on_accent.opacity(0.22) } else { alpha(theme.text, 0.1) };
        let moving = self.motion != Style::Off;
        let working = r.state == State::Working;
        if working && moving {
            self.status_tick();
        }
        let tab = line.tab.as_ref();
        let mark = tab.and_then(|t| t.mark);
        // Activity keeps an icon column even when the tab strip hides its icons.
        let icons = tab.map(|t| t.icons.as_slice()).filter(|icons| !icons.is_empty()).unwrap_or(&[None]);
        let title = line.title().to_owned();
        let focus = crate::toolbar::IconFocus {
            tab_active: line.session == self.shown_id()
                && tab.is_some_and(|t| self.stage_tab().and_then(|w| w.id()) == Some(t.window.as_str())),
            pane_focused: tab.is_some_and(|t| t.has_focused_pane),
        };
        // Colour follows tab and pane focus for every program. The Activity
        // row is never the active chrome, so a neutral tile keeps its softer
        // edge and ink here.
        let icon = crate::toolbar::tab_icon_group_with_chrome(
            theme,
            icons,
            focus,
            false,
            mark,
            self.tab_icon_style(),
            step,
            1.0,
            show_artwork,
        );
        let msg = line.message();
        let (session, block) = (line.session.clone(), line.block.clone());
        let (top, title_h, detail_h) = (scale.len(TOP), scale.title_h(), scale.detail_h());
        let row_id = SharedString::from(format!("activity-row:{session}:{block}:{}", line.id));
        let closing = self.activity_panel.as_ref().is_some_and(|p| p.reveal.closing);
        // Focus returns to the pane before the highlight finishes fading.
        let selected = lit && !closing;
        let row = div()
            .id(row_id.clone())
            .role(Role::ListBoxOption)
            .aria_label(line.option_label())
            .aria_selected(selected)
            .when(selected, |d| d.aria_active_descendant())
            .h(scale.row(line, grouping))
            .px(px(ROW_PAD_X))
            .flex()
            .items_start()
            .gap(px(ROW_COLUMN_GAP))
            .rounded(px(8.0))
            .when_some(style.fill, |d, fill| d.bg(fill))
            .when_some(style.hover, |d, hover| d.hover(move |s| s.bg(hover)))
            // The icon shares the name's line, so the two stay level however
            // far the row grows below them and whatever size it is drawn at.
            .children(
                icon.map(|icon| {
                    div().flex_shrink_0().pt(top).child(div().h(title_h).flex().items_center().child(icon))
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pt(top)
                    .flex()
                    .flex_col()
                    .gap(scale.len(LINE_GAP))
                    .child(
                        div()
                            .h(title_h)
                            .flex()
                            .items_center()
                            .gap(px(TITLE_ITEM_GAP))
                            .min_w_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(scale.text(TEXT))
                                    .text_color(ink)
                                    .child(title),
                            )
                            .when(working, |d| d.child(div().flex_shrink_0().child(working_dots(soft, now, moving))))
                            .when(grouping == Grouping::Session && r.state == State::Blocked, |d| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(6.0))
                                        .h(scale.len(16.0))
                                        .flex()
                                        .items_center()
                                        .rounded(px(5.0))
                                        .bg(badge)
                                        .text_size(scale.text(BADGE_TEXT))
                                        .text_color(ink)
                                        .child("Blocked"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .h(detail_h)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(scale.text(DETAIL_TEXT))
                                    .text_color(soft)
                                    .child(line.detail.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(scale.text(TIME_TEXT))
                                    .text_color(soft)
                                    .child(activity::elapsed(r.since, wall)),
                            ),
                    )
                    .children(match (grouping, r.state) {
                        (Grouping::Priority, State::Blocked) => Some(
                            div()
                                .mt(scale.len(4.0))
                                .mr(scale.len(6.0))
                                .px(scale.len(9.0))
                                .py(scale.len(5.0))
                                .rounded(scale.len(8.0))
                                .bg(box_bg)
                                .flex()
                                .flex_col()
                                .gap(scale.len(1.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(scale.text(DETAIL_TEXT))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(waiting)
                                        .child(r.waiting_reason()),
                                )
                                .children(msg.map(|m| {
                                    div().truncate().text_size(scale.text(MESSAGE_TEXT)).text_color(soft).child(m)
                                }))
                                .into_any_element(),
                        ),
                        (Grouping::Priority, State::Working) => msg.map(|m| {
                            div()
                                .mt(scale.len(4.0))
                                .flex()
                                .child(
                                    div()
                                        .h(scale.len(19.0))
                                        .px(px(8.0))
                                        .flex()
                                        .items_center()
                                        .rounded_full()
                                        .bg(chip)
                                        .truncate()
                                        .text_size(scale.text(MESSAGE_TEXT))
                                        .text_color(soft)
                                        .child(m),
                                )
                                .into_any_element()
                        }),
                        _ => None,
                    }),
            )
            .when(keep_open, |d| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, _, cx| {
                        ws.dismiss_card();
                        cx.stop_propagation();
                    }),
                )
            });
        let row = crate::bounds::watching(row, row_id);
        // A report can arrive before its session's tabs. Keep the result
        // readable until we have a destination for Enter or Click.
        let Some(tab) = tab.filter(|_| !closing) else {
            return crate::a11y::Control::new(row, false).into_any_element();
        };
        let menu_session = session.clone();
        let menu_block = block.clone();
        let menu_window = tab.window.clone();
        let card =
            crate::tab_card::ActivityRow { title: tab.name.clone().into(), block: block.clone().into(), record: r };
        let card_key = SharedString::from(format!("activity-card:{session}:{block}:{}", line.id));
        let row = row
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    // A view can change between painting a row and hitting it.
                    if ws.terminal_presence(&menu_session, &menu_block) != Some(true)
                        || ws.window_of_block(&menu_session, &menu_block).as_ref() != Some(&menu_window)
                    {
                        return;
                    }
                    ws.dismiss_card();
                    ws.settle_open(window, cx);
                    ws.open_activity_tab_menu(&menu_session, &menu_window, ev.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |ws, _, window, cx| {
                if ws.terminal_presence(&session, &block) != Some(true) {
                    return;
                }
                ws.dismiss_card();
                if keep_open {
                    ws.surface.focus.focus(window, cx);
                } else {
                    ws.close_activity(window, cx);
                }
                ws.go_to_program(&session, &block, cx);
            }));
        tooltip::anchor_activity(row, card_key, card, side, theme).into_any_element()
    }

    /// The popover hanging from the toolbar as `hang` says. It opens from
    /// its right edge, `right` in from the window's, or from `left` when the
    /// button is near the leading edge.
    #[allow(clippy::too_many_arguments)]
    pub fn activity_overlay(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        hang: crate::popover::Hang,
        right: f32,
        left: Option<f32>,
        viewport: Size<Pixels>,
        step: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.activity_panel.as_ref()?;
        let groups = self.activity_groups(cx);
        let style = self.motion;
        let p = self.activity_panel.as_mut()?;
        let open = p.reveal.step(style, now, animating);
        if p.reveal.gone() {
            self.activity_panel = None;
            return None;
        }
        let count: usize = groups.iter().map(|g| g.lines.len()).sum();
        p.has_elapsed_labels = count > 0 && !p.reveal.closing;
        p.selected = clamp_selection(p.selected, count);
        let selected = p.selected;
        let grouping = self.activity_grouping;

        let mut tops = Vec::with_capacity(count);
        let mut heights = Vec::with_capacity(count);
        let scale = Scale::UI;
        let mut y = 0.0;
        for g in &groups {
            if g.host.is_some() {
                y += HOST_H;
            }
            y += HEADER_H;
            for (index, line) in g.lines.iter().enumerate() {
                y += row_gap(index).as_f32();
                tops.push(y);
                let h = scale.row(line, grouping).as_f32();
                heights.push(h);
                y += h;
            }
        }
        let list_h = if count == 0 { EMPTY_H } else { y + 3.0 };
        let hy = tops.get(selected).copied().unwrap_or(0.0);
        let hh = heights.get(selected).copied().unwrap_or(ROW_H);
        let room = (viewport.height.as_f32() - hang.depth() - BOTTOM_ROOM - 2.0 * PAD - FIELD_H - 6.0).max(ROW_H);
        let shown_h = list_h.min(room);
        let scroll = p.scroll.clone();
        // The highlight is the list's first child. Its bounds include the
        // space for headings and messages. Preserve a manual scroll away
        // from it when the window gets shorter.
        let old = scroll.bounds();
        let shrinking = px(shown_h) < old.size.height
            && scroll.bounds_for_item(0).is_some_and(|row| {
                let y = scroll.offset().y;
                row.top() + y >= old.top() && row.bottom() + y <= old.bottom()
            });
        if count > 0 && (p.reveal_selection || shrinking) {
            p.reveal_selection = false;
            if selected == 0 {
                scroll.set_offset(point(px(0.0), px(0.0)));
            } else {
                scroll.scroll_to_item(0);
            }
        }
        let height = shown_h + 6.0 + FIELD_H + 2.0 * PAD;
        let (w, h) = popover::revealed(WIDTH, height, open);
        let filter = p.filter.clone();
        let empty = if filter.read(cx).value().trim().is_empty() { EMPTY } else { "No matching activity" };
        let closing = p.reveal.closing;
        // The highlight and the clickable rows end before the track.
        let row_left = px(PAD);
        let row_right = row_left + crate::scrollbars::TRACK_WIDTH;

        let wall = SystemTime::now();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut n = 0;
        for group in &groups {
            if let Some((host, icon)) = &group.host {
                rows.push(host_header(theme, host, *icon, scale));
            }
            rows.push(group_heading(theme, &group.heading, group.state, scale));
            for (index, line) in group.lines.iter().enumerate() {
                let i = n;
                n += 1;
                let lit = i == selected;
                let row = self.activity_row(
                    line,
                    RowStyle { lit, fill: None, hover: None },
                    grouping,
                    false,
                    scale,
                    step,
                    open >= 1.0,
                    tooltip::Side::Right,
                    wall,
                    theme,
                    now,
                    cx,
                );
                rows.push(
                    div()
                        .id(SharedString::from(format!("activity-slot-{i}")))
                        .ml(row_left)
                        .mr(row_right)
                        .mt(row_gap(index))
                        .child(row)
                        .on_mouse_move(cx.listener(move |ws, _, _, cx| {
                            if let Some(p) = ws.activity_panel.as_mut()
                                && p.selected != i
                            {
                                p.selected = i;
                                cx.notify();
                            }
                        }))
                        .into_any_element(),
                );
            }
        }
        if count == 0 {
            rows.push(
                div()
                    .h(px(EMPTY_H))
                    .px(px(PAD + 10.0))
                    .flex()
                    .items_center()
                    .text_color(color(theme.faint))
                    .child(empty)
                    .into_any_element(),
            );
        }

        let anchored = match left {
            Some(left) => div().absolute().left(px(left)),
            None => div().absolute().right(px(right)),
        };
        Some(
            hang.place(anchored, open)
                .child(
                    popover::card(theme, open)
                        .id("activity")
                        .occlude()
                        .w(px(w))
                        .h(px(h))
                        .flex()
                        .flex_col()
                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                        .capture_key_down(cx.listener(Self::activity_key))
                        .child(
                            div()
                                .relative()
                                .mt(px(PAD))
                                .h(px(shown_h))
                                .flex_shrink_0()
                                .child(
                                    div()
                                        .id("activity-list")
                                        .role(Role::ListBox)
                                        .aria_label("Activity")
                                        .relative()
                                        .h_full()
                                        .overflow_y_scroll()
                                        .track_scroll(&scroll)
                                        .when(count > 0, |d| {
                                            d.child(popover::highlight(theme, hy, hh).left(row_left).right(row_right))
                                        })
                                        .children(rows),
                                )
                                .child(crate::scrollbars::vertical(&scroll, theme)),
                        )
                        // Orca speaks selection changes while the filter owns focus.
                        // Only an empty list needs a separate announcement.
                        .when(count == 0 && !closing, |card| {
                            card.child(crate::a11y::notice_status(div().id("activity-empty").absolute(), empty))
                        })
                        .child(
                            div().mx(px(PAD)).mt(px(6.0)).flex().items_center().gap(px(6.0)).child(
                                popover::field_box(theme)
                                    .flex_1()
                                    .min_w_0()
                                    .child(filter_glyph(theme))
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Input::new(&filter)
                                                .aria_label("Filter Activity")
                                                .appearance(false)
                                                .bordered(false)
                                                .h(px(28.0))
                                                .px(px(0.0))
                                                .text_size(px(13.0)),
                                        ),
                                    )
                                    .map(|frame| {
                                        crate::text_field_chrome::field_frame(
                                            frame,
                                            filter.clone(),
                                            popover::FIELD_RADIUS,
                                            theme,
                                            theme.raised,
                                            true,
                                        )
                                    }),
                            ),
                        )
                        .map(|d| crate::bounds::watching(d, "activity")),
                )
                .into_any_element(),
        )
    }
}

/// The host over a session's rows, as the sidebar draws it.
pub(crate) fn host_header(theme: &Theme, name: &str, icon: IconName, scale: Scale) -> AnyElement {
    div()
        .h(scale.len(HOST_H))
        .px(scale.len(PAD + 10.0))
        .flex()
        .items_center()
        .gap(scale.len(7.0))
        .text_size(scale.text(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme.text))
        .child(div().size(scale.len(15.0)).flex_shrink_0().flex().items_center().child(sized(icon, 15.0 * scale.0)))
        .child(div().min_w_0().truncate().child(name.to_owned()))
        .into_any_element()
}

/// A group's or a session's heading. A blocked group carries the dot the Rex
/// app puts after it: the one that wants the user.
pub(crate) fn group_heading(theme: &Theme, heading: &str, state: Option<State>, scale: Scale) -> AnyElement {
    div()
        .h(scale.len(HEADER_H))
        .px(scale.len(PAD + 10.0))
        .pt(scale.len(TOP))
        .flex()
        .items_center()
        .gap(scale.len(5.0))
        .text_size(scale.text(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme.muted))
        .child(div().min_w_0().truncate().child(heading.to_owned()))
        .when(state == Some(State::Blocked), |d| {
            d.child(div().size(scale.len(5.0)).flex_shrink_0().rounded_full().bg(color(theme.danger)))
        })
        .into_any_element()
}

fn filter_glyph(theme: &Theme) -> impl IntoElement {
    icon(IconName::ListFilter).text_color(color(theme.muted))
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        Bounds, Keystroke, Modifiers, MouseButton, Pixels, ScrollHandle, VisualTestContext, WindowHandle, point, px,
        size,
    };
    use serde_json::json;

    use super::{
        Command, DETAIL_TEXT, Grouping, Keymap, Line, ROW_H, Record, Scale, State, TEXT, TITLE_H, activity_shortcut,
        clamp_selection, program_label, visible_activity,
    };
    use crate::{
        actions::ClientActions,
        activity::Activity,
        scrollbar_style,
        server_keymap::ServerKeymap,
        settings::{Settings, SidebarTextSize, ToolbarLayout},
        theme::{Theme, color},
        workspace::{
            Workspace,
            tests::{focused_pane_view, show_test_session, show_test_snapshot, with_test_native_input_workspace},
        },
    };

    fn load_programs(ws: &mut Workspace, count: usize) {
        let records =
            (0..count).map(|i| json!({"id": format!("lab-build-{i:02}"), "state": "working"})).collect::<Vec<_>>();
        ws.activity.load("lab-alpha", "b1", &json!({"records": records}));
    }

    #[::core::prelude::v1::test]
    fn sidebar_activity_keeps_its_program_when_reports_reorder() {
        let name = "sidebar_activity_keeps_its_program_when_reports_reorder";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(760.0), px(564.0)));
            let press = |cx: &mut VisualTestContext, key: &'static str| {
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
                });
            };
            for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.motion = crate::motion::Style::Off;
                        ws.settings.toolbar_layout = layout;
                        show_test_session(ws, "lab-alpha");
                        show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                        load_programs(ws, 16);
                        ws.sidebar_state.set_filter_query("Lab".into());
                        ws.open_sidebar_activity(window, cx);
                    })
                    .unwrap();
                press(cx, "up");
                let target = workspace
                    .update(cx, |ws, window, cx| {
                        assert!(ws.activity_focus.is_focused(window));
                        let list = &ws.sidebar_activity.scroll;
                        assert!(list.bounds().size.height > px(100.0));
                        assert!(ws.sidebar_scroll.bounds().bottom() <= list.bounds().top());
                        assert!(list.offset().y < px(0.0));
                        let last = ws.flat_lines(cx).pop().unwrap();
                        assert!(ws.sidebar_activity.selected(&last));
                        let mut records: Vec<_> =
                            (0..16).map(|i| json!({"id":format!("lab-build-{i:02}"),"state":"working"})).collect();
                        records.iter_mut().find(|r| r["id"] == last.id).unwrap()["state"] = json!("blocked");
                        ws.activity.load("lab-alpha", "b1", &json!({"records":records}));
                        cx.notify();
                        last
                    })
                    .unwrap();
                workspace
                    .update(cx, |ws, _, cx| {
                        let first = ws.flat_lines(cx).remove(0);
                        assert_eq!(first.id, target.id);
                        assert!(ws.sidebar_activity.selected(&first));
                        assert!(ws.sidebar_activity.scroll.offset().y >= px(-30.0));
                        assert_eq!(ws.sidebar_state.filter_query(), "Lab");
                    })
                    .unwrap();
                press(cx, "ctrl-shift-p");
                workspace
                    .update(cx, |ws, window, cx| {
                        assert!(ws.palette.is_some());
                        assert!(ws.activity_sidebar);
                        ws.dismiss_palette(window, cx);
                        ws.view_activity(window, cx);
                    })
                    .unwrap();
                press(cx, "ctrl-enter");
                assert!(workspace.update(cx, |ws, _, _| ws.activity_fills_sidebar()).unwrap());
                press(cx, "ctrl-enter");
                press(cx, "escape");
                workspace
                    .update(cx, |ws, window, _| {
                        assert!(!ws.activity_open());
                        assert!(ws.surface.focus.is_focused(window));
                        assert_eq!(ws.sidebar_state.filter_query(), "Lab");
                    })
                    .unwrap();
            }
        });
    }

    fn open_popover(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> (ScrollHandle, Theme) {
        cx.simulate_window_resize(workspace.into(), size(px(800.0), px(400.0)));
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                show_test_session(ws, "lab-alpha");
                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                load_programs(ws, 32);
                ws.open_activity(window, cx);
                (ws.activity_panel.as_ref().unwrap().scroll.clone(), ws.interface_theme())
            })
            .unwrap()
    }

    /// Moves the pointer onto the list's right edge, which reveals its bar.
    fn reveal(scroll: &ScrollHandle, cx: &mut VisualTestContext) {
        let bounds = scroll.bounds();
        cx.simulate_mouse_move(point(bounds.right() - px(2.0), bounds.center().y), None, Default::default());
    }

    fn popover_thumb(cx: &mut VisualTestContext, theme: &Theme) -> Option<Bounds<Pixels>> {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let scale = window.scale_factor();
            window
                .painted_quads()
                .into_iter()
                .find(|q| {
                    q.bounds.size.width == scrollbar_style::WIDTH.scale(scale)
                        && q.background.as_solid() == Some(scrollbar_style::thumb_color(theme))
                })
                .map(|q| q.bounds.map(|p| px(p.0 / scale)))
        })
    }

    #[::core::prelude::v1::test]
    fn activity_popover_exposes_the_highlight_while_the_filter_keeps_focus() {
        let name = "activity_popover_exposes_the_highlight_while_the_filter_keeps_focus";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            cx.simulate_accessibility_activation();
            let check = |cx: &mut VisualTestContext, selected: &[bool]| {
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    let tree: serde_json::Value =
                        serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
                    let nodes = tree["nodes"].as_object().unwrap();
                    assert_eq!(nodes[tree["gpui_focus"].as_str().unwrap()]["aria"]["label"], "Filter Activity");
                    let mut aria = nodes.values().map(|node| &node["aria"]);
                    assert!(aria.clone().all(|node| !node.to_string().contains("private-message")));
                    assert_eq!(
                        aria.any(|node| node["role"] == "Status" && node["label"] == "No matching activity"),
                        selected.is_empty()
                    );
                    let list = nodes
                        .values()
                        .find(|node| node["aria"]["role"] == "ListBox" && node["aria"]["label"] == "Activity")
                        .unwrap();
                    let options = list["children"].as_array().map_or(&[][..], Vec::as_slice);
                    assert_eq!(options.len(), selected.len());
                    for (id, selected) in options.iter().zip(selected) {
                        let row = &nodes[id.as_str().unwrap()]["aria"];
                        assert_eq!(row["role"], "ListBoxOption");
                        assert_eq!(row["label"], "Build · Working");
                        assert_eq!(row["selected"], *selected);
                    }
                });
            };
            for layout in [ToolbarLayout::Above, ToolbarLayout::Below] {
                let filter = workspace
                    .update(cx, |ws, window, cx| {
                        ws.motion = crate::motion::Style::Off;
                        ws.settings.toolbar_layout = layout;
                        show_test_session(ws, "lab-alpha");
                        let mut view = focused_pane_view("com.superlogical.terminal.shell");
                        view["windows"][0]["label"] = json!("Build");
                        show_test_snapshot(ws, view);
                        ws.activity.load(
                            "lab-alpha",
                            "b1",
                            &json!({"records": [
                                {"id":"compile", "state":"working", "msg":"private-message"},
                                {"id":"lint", "state":"working"},
                            ]}),
                        );
                        ws.open_activity(window, cx);
                        ws.activity_panel.as_ref().unwrap().filter.clone()
                    })
                    .unwrap();
                check(cx, &[true, false]);
                cx.simulate_keystrokes("down");
                check(cx, &[false, true]);
                cx.simulate_keystrokes("up");
                check(cx, &[true, false]);
                cx.update(|window, cx| filter.update(cx, |i, cx| i.set_value("lint", window, cx)));
                check(cx, &[true]);
                cx.update(|window, cx| filter.update(cx, |i, cx| i.set_value("missing", window, cx)));
                cx.simulate_keystrokes("down enter");
                check(cx, &[]);
                cx.simulate_keystrokes("escape");
                assert!(workspace.update(cx, |ws, window, _| ws.surface.focus.is_focused(window)).unwrap());
            }
        });
    }

    #[::core::prelude::v1::test]
    fn activity_without_a_loaded_tab_does_not_offer_click() {
        let name = "activity_without_a_loaded_tab_does_not_offer_click";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            cx.simulate_accessibility_activation();
            workspace
                .update(cx, |ws, window, cx| {
                    ws.motion = crate::motion::Style::Off;
                    ws.settings.toolbar_layout = ToolbarLayout::Above;
                    show_test_session(ws, "lab-alpha");
                    ws.activity.load("lab-beta", "remote", &json!({"records":[{"app":"Build","state":"working"}]}));
                    ws.open_activity(window, cx);
                })
                .unwrap();
            cx.simulate_keystrokes("enter");
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let tree: serde_json::Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
                let row = tree["nodes"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|node| &node["aria"])
                    .find(|node| node["role"] == "ListBoxOption" && node["label"] == "Build · Working")
                    .unwrap();
                assert_eq!(row["selected"], true);
                assert!(row["on_action"].is_null());
            });
        });
    }

    #[::core::prelude::v1::test]
    fn activity_keys_reveal_the_selection_without_undoing_manual_scroll() {
        let name = "activity_keys_reveal_the_selection_without_undoing_manual_scroll";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            let (scroll, _) = open_popover(workspace, cx);
            let press = |cx: &mut VisualTestContext, key: &'static str| {
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
                });
            };
            let selected = |cx: &mut VisualTestContext| {
                workspace.update(cx, |ws, _, _| ws.activity_panel.as_ref().unwrap().selected).unwrap()
            };
            let last_visible = || {
                let last = scroll.bounds_for_item(33).unwrap();
                assert!(last.bottom() + scroll.offset().y <= scroll.bounds().bottom());
                assert!(last.top() + scroll.offset().y >= scroll.bounds().top());
            };
            press(cx, "up");
            assert_eq!(selected(cx), 31);
            last_visible();
            cx.simulate_window_resize(workspace.into(), size(px(800.0), px(320.0)));
            last_visible();
            press(cx, "down");
            assert_eq!(selected(cx), 0);
            assert_eq!(scroll.offset().y, px(0.0));
            scroll.set_offset(point(px(0.0), px(-180.0)));
            cx.simulate_window_resize(workspace.into(), size(px(800.0), px(300.0)));
            assert_eq!(scroll.offset().y, px(-180.0));
            press(cx, "down");
            assert_eq!(selected(cx), 1);
            assert!(scroll.offset().y > px(-100.0));
        });
    }

    #[::core::prelude::v1::test]
    fn activity_popover_shows_a_scrollbar_only_for_overflow() {
        let name = "activity_popover_shows_a_scrollbar_only_for_overflow";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            let (scroll, theme) = open_popover(workspace, cx);
            assert!(popover_thumb(cx, &theme).is_none(), "the bar hides at rest");
            reveal(&scroll, cx);
            assert!(popover_thumb(cx, &theme).is_some());
            assert!(scroll.max_offset().y > px(0.0));
            workspace
                .update(cx, |ws, _, cx| {
                    load_programs(ws, 1);
                    cx.notify();
                })
                .unwrap();
            assert!(popover_thumb(cx, &theme).is_none());
            assert_eq!(scroll.max_offset().y, px(0.0));
            assert!(workspace.update(cx, |ws, _, _| ws.activity_open()).unwrap());
        });
    }

    #[::core::prelude::v1::test]
    fn activity_popover_highlight_edge_clicks_and_adjacent_track_drags() {
        let name = "activity_popover_highlight_edge_clicks_and_adjacent_track_drags";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            let (scroll, theme) = open_popover(workspace, cx);
            let highlight = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let scale = window.scale_factor();
                window
                    .painted_quads()
                    .into_iter()
                    .find(|q| {
                        q.bounds.size.width > px(250.0).scale(scale)
                            && q.background.as_solid() == Some(color(theme.accent))
                    })
                    .expect("selected Activity row paints a highlight")
                    .bounds
                    .map(|p| px(p.0 / scale))
            });
            let edge = point(highlight.right() - px(1.0), highlight.center().y);
            // A pointer on the track would reveal the bar, which then takes the press.
            cx.simulate_mouse_move(edge, None, Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_mouse_down(edge, MouseButton::Left, Default::default());
            cx.simulate_mouse_up(edge, MouseButton::Left, Default::default());
            assert!(
                !workspace.update(cx, |ws, _, _| ws.activity_open()).unwrap(),
                "clicking one pixel inside the painted edge activates the row"
            );
            assert_eq!(scroll.offset().y, px(0.0), "the click must not jump the list");

            let scroll = workspace
                .update(cx, |ws, window, cx| {
                    ws.open_activity(window, cx);
                    ws.activity_panel.as_ref().unwrap().scroll.clone()
                })
                .unwrap();
            reveal(&scroll, cx);
            let thumb = popover_thumb(cx, &theme).expect("overflowing Activity needs a thumb");
            assert!(highlight.right() <= scroll.bounds().right() - crate::scrollbars::TRACK_WIDTH);
            let from = thumb.center();
            let to = from + point(px(0.0), px(64.0));
            cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
            assert_eq!(scroll.offset().y, px(0.0), "grabbing the thumb must not jump the list");
            cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
            cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
            assert!(scroll.offset().y < px(0.0));
            assert!(workspace.update(cx, |ws, _, _| ws.activity_open()).unwrap());
        });
    }

    #[test]
    fn enter_bound_to_a_list_row_action_moves_the_filter_highlight_without_accepting() {
        let name = "enter_bound_to_a_list_row_action_moves_the_filter_highlight_without_accepting";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            cx.update(|_, cx| crate::workspace::bind_keys(cx));
            open_popover(workspace, cx);
            let start = workspace
                .update(cx, |ws, window, cx| {
                    let map = ServerKeymap::parse(&json!({"bindings": [
                        {"keys": ["enter"], "action": "client.list.next"},
                    ]}));
                    ws.keys = Keymap::from_server(&map, &ws.actions);
                    let panel = ws.activity_panel.as_ref().unwrap();
                    assert!(
                        gpui_kit::Focusable::focus_handle(panel.filter.read(cx), cx).is_focused(window),
                        "the filter has focus"
                    );
                    panel.selected
                })
                .unwrap();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
            });
            workspace
                .update(cx, |ws, _, _| {
                    let panel = ws.activity_panel.as_ref().filter(|p| !p.reveal.closing);
                    let panel = panel.expect("Enter moved the highlight instead of opening the row");
                    assert_eq!(panel.selected, start + 1);
                })
                .unwrap();
        });
    }

    #[test]
    fn activity_uses_the_winning_shortcut_and_respects_each_surface() {
        let map = ServerKeymap::parse(&json!({"bindings": [
            {"keys": ["ctrl+[KeyY]"], "action": "client.palette.toggle"},
            {"keys": ["ctrl+z"], "action": "session.switch"},
            {"keys": ["ctrl+n"], "action": "client.tab.new"},
            {"keys": ["ctrl+[KeyD]"], "action": "client.notice.dismiss"},
            {"keys": ["ctrl+[KeyO]"], "action": "client.sidebar.activity.toggle"}
        ]}));
        let keys = Keymap::from_server(&map, &ClientActions::new());
        let stroke = |key: &str| Keystroke {
            modifiers: Modifiers { control: true, ..Modifiers::default() },
            key: key.into(),
            key_char: None,
        };
        let german_z = Some(crate::keys::test_physical("key_y", false, Some('z')));
        for filter_focused in [true, false] {
            assert_eq!(activity_shortcut(&stroke("z"), german_z, &keys, filter_focused), Some(Command::OpenPalette));
            assert_eq!(activity_shortcut(&stroke("z"), None, &keys, filter_focused), Some(Command::OpenSessions));
            assert_eq!(activity_shortcut(&stroke("y"), None, &keys, filter_focused), None);
            assert_eq!(activity_shortcut(&stroke("n"), None, &keys, filter_focused), None);
        }
        for (name, cmd) in [("key_d", Command::DismissNotice), ("key_o", Command::ShowActivity)] {
            let physical = Some(crate::keys::test_physical(name, false, Some('x')));
            assert_eq!(activity_shortcut(&stroke("x"), physical, &keys, true), Some(cmd));
            assert_eq!(activity_shortcut(&stroke("x"), physical, &keys, false), None);
        }
    }

    #[test]
    fn status_masters_filter_before_search_and_grouping_without_creating_idle_rows() {
        let mut activity = Activity::default();
        activity.load(
            "s",
            "b",
            &json!({"records": [
                {"id": "work", "state": "working"}, {"id": "wait", "state": "blocked"},
                {"id": "err", "state": "error"}, {"id": "done", "state": "done"},
                {"id": "idle", "state": "idle"}
            ]}),
        );
        let mut settings = Settings { include_idle_processes: false, ..Settings::default() };
        settings.blocked_rule.enabled = false;
        settings.done_rule.enabled = false;
        settings.working_rule.tabs = false;
        let visible = |settings: &Settings| {
            visible_activity(&activity, settings, |e| {
                assert!(!matches!(e.id, "wait" | "done"), "hidden records never reach the query");
                e.id != "err"
            })
            .into_iter()
            .map(|(state, entries)| (state, entries[0].id))
            .collect::<Vec<_>>()
        };
        assert_eq!(visible(&settings), [(State::Working, "work")]);
        settings.include_idle_processes = true;
        assert_eq!(visible(&settings), [(State::Working, "work"), (State::Idle, "idle")]);
        assert_eq!(activity.terminals["b"].records.len(), 5);
    }

    #[test]
    fn activity_summarizes_the_same_app_and_owner_per_pane_without_losing_the_winning_time() {
        let mut activity = Activity::default();
        let owner = json!({"pid": 1, "name": "sample-runner"});
        let older = "2026-11-30T10:00:00Z";
        let newer = "2026-11-30T10:02:00Z";
        activity.load(
            "sample-session",
            "pane-one",
            &json!({"records": [
                {"state":"blocked", "kind":"permission", "app":"sample-agent", "owner":owner, "updated_at":older},
                {"id":"worker", "state":"working", "effective_app":"sample-agent", "owner":owner, "updated_at":newer},
                {"id":"build", "state":"working", "app":"sample-build", "owner":owner, "updated_at":newer},
                {"id":"old-build", "state":"working", "app":"sample-build", "owner":owner, "updated_at":older}
            ]}),
        );
        activity.load(
            "sample-session",
            "pane-two",
            &json!({"records": [{"state":"working", "app":"sample-agent", "owner":owner, "updated_at":newer}]}),
        );
        let settings = Settings { show_each_process_in_tabs: true, ..Settings::default() };
        let visible = visible_activity(&activity, &settings, |_| true);
        assert_eq!(visible[0].0, State::Blocked);
        let blocked = &visible[0].1[0];
        assert_eq!(blocked.id, "");
        assert_eq!(blocked.record.since, crate::activity::parse_rfc3339(older));
        assert_eq!(blocked.record.kind.as_deref(), Some("permission"));
        assert_eq!(visible[1].0, State::Working);
        assert_eq!(
            visible[1].1.iter().map(|e| (e.block, e.id)).collect::<Vec<_>>(),
            [("pane-one", "build"), ("pane-two", "")]
        );
        assert_eq!(program_label(&visible[1].1[0], false), "sample-build");
        assert_eq!(activity.terminals["pane-one"].records.len(), 4);

        let only_work = visible_activity(&activity, &settings, |e| e.record.state == State::Working);
        assert!(only_work[0].1.iter().any(|e| e.id == "worker"), "summarize only after filtering");
    }

    #[test]
    fn process_preference_keeps_distinct_owners_and_does_not_guess_an_app() {
        let mut activity = Activity::default();
        activity.load(
            "sample-session",
            "pane",
            &json!({"records": [
                {"state":"blocked", "app":"sample-agent", "owner":{"pid":1,"name":"sample-runner"}},
                {"id":"other-pid", "state":"done", "app":"sample-agent", "owner":{"pid":2,"name":"sample-runner"}},
                {"id":"other-name", "state":"done", "app":"sample-agent", "owner":{"pid":1,"name":"sample-script"}},
                {"id":"unknown-owner", "state":"working", "app":"sample-agent"},
                {"id":"unknown-app", "state":"working", "owner":{"pid":1,"name":"sample-runner"}},
                {"id":"unknown-app-too", "state":"working", "owner":{"pid":1,"name":"sample-runner"}}
            ]}),
        );
        let mut settings = Settings { show_each_process_in_tabs: true, ..Settings::default() };
        let visible = visible_activity(&activity, &settings, |_| true);
        assert_eq!(visible.iter().map(|(_, entries)| entries.len()).sum::<usize>(), 6);
        assert_eq!(program_label(&visible[0].1[0], true), "sample-agent (main status)");
        let labels =
            visible.iter().flat_map(|(_, entries)| entries).map(|e| program_label(e, true)).collect::<Vec<_>>();
        assert!(labels.iter().any(|s| s == "sample-agent (other-pid)"));
        assert!(labels.iter().any(|s| s == "sample-runner (unknown-app)"));
        settings.show_each_process_in_tabs = false;
        let visible = visible_activity(&activity, &settings, |_| true);
        assert_eq!(visible.iter().map(|(_, entries)| entries.len()).sum::<usize>(), 3);
        assert_eq!(
            visible[1].1.iter().map(|e| e.id).collect::<std::collections::HashSet<_>>(),
            ["unknown-app", "unknown-app-too"].into_iter().collect()
        );
    }

    #[test]
    fn the_popover_selection_stays_in_bounds_when_rows_disappear() {
        assert_eq!(clamp_selection(1, 3), 1);
        assert_eq!(clamp_selection(2, 2), 1);
        assert_eq!(clamp_selection(2, 0), 0);
    }

    #[test]
    fn the_popover_draws_at_the_size_its_lengths_were_written_at() {
        let ui = Scale::UI;
        assert_eq!(ui.0, 1.0);
        assert_eq!(Scale::of(TEXT).0, 1.0);
        assert_eq!(ui.title_h().as_f32(), TITLE_H);
        assert_eq!(ui.len(ROW_H).as_f32(), ROW_H);
        assert_eq!(ui.text(DETAIL_TEXT).as_f32(), DETAIL_TEXT);
    }

    #[test]
    fn the_sidebar_list_grows_with_its_text_size() {
        let line = plain_line();
        let height = |size: SidebarTextSize, system| {
            let scale = Scale::of(size.logical_px(system));
            (scale.title_h().as_f32(), scale.row(&line, Grouping::Priority).as_f32())
        };
        let sizes =
            [SidebarTextSize::Small, SidebarTextSize::System, SidebarTextSize::Fourteen, SidebarTextSize::Large];
        for [a, b] in sizes.windows(2).map(|pair| [height(pair[0], TEXT), height(pair[1], TEXT)]) {
            assert!(a.0 < b.0 && a.1 < b.1, "{a:?} {b:?}");
        }
        assert_eq!(height(SidebarTextSize::System, TEXT), (TITLE_H, ROW_H));
        assert_eq!(height(SidebarTextSize::System, TEXT * 1.25), (TITLE_H * 1.25, ROW_H * 1.25));
        assert_eq!(height(SidebarTextSize::Fourteen, TEXT), height(SidebarTextSize::Fourteen, TEXT * 1.25));
    }

    fn plain_line() -> Line {
        Line {
            session: "session".into(),
            block: "block".into(),
            id: "record".into(),
            record: Record {
                state: State::Working,
                kind: None,
                progress: None,
                app: None,
                reported_app: None,
                title: None,
                msg: None,
                owner: None,
                since: None,
                at: None,
                transition: None,
                inferred: false,
                inferred_from: None,
            },
            detail: "session".into(),
            tab: None,
        }
    }
}
