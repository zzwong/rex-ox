//! The menu a right click on a tab pill, or on a session's row in the
//! sidebar or the session picker, opens at the pointer.

use std::time::Instant;

use gpui_kit::{assets::IconName, prelude::*, *};
use rex_core::{session, view::SessionView};

use crate::{
    commands::{RESTORE_TAB_WINDOW, SHOW_TAB_WINDOW},
    icons,
    palette::Mode,
    popover::{self, Reveal},
    rename::Target,
    theme::{Theme, alpha, color},
    workspace::{Command, Workspace},
};

const WIDTH: f32 = 252.0;
/// The minimum width when a move or float row explains why it can't run.
const REASON_WIDTH: f32 = 400.0;
const ROW_H: f32 = 24.0;
const PAD: f32 = 5.0;
/// Space between a row's highlight and its text.
const ROW_PAD_X: f32 = 10.0;
/// Space between a row's label and its shortcut.
const ROW_GAP: f32 = 16.0;
const EDGE: f32 = 8.0;
/// A row's icon and the space under it.
const ICON: f32 = icons::COMPACT;
const ICON_GAP: f32 = 8.0;
/// The root's text size, which a row's label inherits.
const LABEL_SIZE: f32 = 13.0;
const HINT_SIZE: f32 = 11.5;
/// Room for a shaped width and the box that draws it to differ by a hair.
const SLACK: f32 = 2.0;

/// Where the menu was asked for, which decides what its move rows are called:
/// the sidebar lists tabs top to bottom and the toolbar lays them left to
/// right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Sidebar,
    Toolbar,
}

impl Place {
    /// The two labels its move rows read.
    fn moves(self) -> (&'static str, &'static str) {
        match self {
            Self::Sidebar => ("Move Tab Up", "Move Tab Down"),
            Self::Toolbar => ("Move Tab Left", "Move Tab Right"),
        }
    }
}

pub struct TabMenu {
    /// The original explicit target; none leaves the card dismissal-only.
    pub session: Option<String>,
    /// The tab it is for, or none for the session's own row.
    pub window: Option<String>,
    /// The host whose session row opened it, when the window shows another
    /// host. That host's rows come from a read-only observer, so only New
    /// Tab in Session can act on them.
    host: Option<crate::sidebar_hosts::SidebarHost>,
    /// Where the tab is listed.
    place: Place,
    /// The menu was opened from an Activity row, whose popover or sidebar
    /// list stays until an action navigates.
    from_activity: bool,
    /// Where it opened, in the window's frame.
    pub at: Point<Pixels>,
    pub reveal: Reveal,
    /// Close Other Tabs or Close Session was chosen once and asks to be
    /// chosen again.
    confirming: bool,
    close_targets: Option<(u64, Vec<String>)>,
    selected: Option<Item>,
    hovered: Option<Item>,
    prior_focus: Option<FocusHandle>,
    /// The card's width, measured when the menu opens rather than on every
    /// frame.
    width: Option<f32>,
    float_reason: Option<&'static str>,
    presentation: TabPresentation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Go,
    Rename,
    MoveLeft,
    MoveRight,
    MoveToNewWindow,
    ShowInOwnWindow,
    RestoreToThisWindow,
    Float,
    MoveIntoCurrent,
    Mute,
    Unread,
    Read,
    CloseOthers,
    Close,
    NewTab,
    RenameSession,
    MoveSessionUp,
    MoveSessionDown,
    CloseSession,
}

type Row = Option<(Item, bool)>;
type Items = Vec<Row>;

fn enabled(list: &[Row], item: Item) -> bool {
    list.contains(&Some((item, true)))
}

fn step(list: &[Row], selected: Option<Item>, forward: bool) -> Option<Item> {
    let mut rows = list.iter().flatten().filter_map(|&(item, enabled)| enabled.then_some(item));
    if forward { next_enabled(&mut rows, selected) } else { next_enabled(&mut rows.rev(), selected) }
}

fn next_enabled(rows: &mut impl Iterator<Item = Item>, selected: Option<Item>) -> Option<Item> {
    let first = rows.next()?;
    if selected == Some(first) || rows.any(|item| Some(item) == selected) {
        rows.next().or(Some(first))
    } else {
        Some(first)
    }
}

/// The menu for a session's row, in the Mac's order: a new tab and a new
/// name, the two moves, then closing it. A session at an end of its host's
/// list can't move that way. A row of a host this window isn't connected to
/// (`movable`, false) can only take a new tab.
fn session_items(movable: bool, at: Option<usize>, count: usize) -> Items {
    let up = movable && at.is_some_and(|i| i > 0);
    let down = movable && at.is_some_and(|i| i + 1 < count);
    vec![
        Some((Item::NewTab, true)),
        Some((Item::RenameSession, movable)),
        None,
        Some((Item::MoveSessionUp, up)),
        Some((Item::MoveSessionDown, down)),
        None,
        Some((Item::CloseSession, movable)),
    ]
}

/// What choosing a session menu's item does, to the session the menu is for.
#[derive(Debug, PartialEq, Eq)]
enum SessionStep {
    /// Close Session asks to be chosen again first.
    Ask,
    NewTab(String),
    Rename(String),
    Move(String, bool),
    Close(String),
}

fn session_step(session: &str, item: Item, confirming: bool, ask: bool, movable: bool) -> Option<SessionStep> {
    let session = session.to_owned();
    Some(match item {
        Item::CloseSession if !movable => return None,
        Item::CloseSession if !confirming && ask => SessionStep::Ask,
        Item::CloseSession => SessionStep::Close(session),
        Item::NewTab => SessionStep::NewTab(session),
        Item::RenameSession if !movable => return None,
        Item::RenameSession => SessionStep::Rename(session),
        Item::MoveSessionUp if movable => SessionStep::Move(session, false),
        Item::MoveSessionDown if movable => SessionStep::Move(session, true),
        _ => return None,
    })
}

fn other_items(marked: bool) -> Items {
    vec![
        Some((Item::Go, true)),
        None,
        Some((Item::Mute, true)),
        Some((if marked { Item::Read } else { Item::Unread }, true)),
        None,
        Some((Item::Close, true)),
    ]
}

#[derive(Debug, PartialEq, Eq)]
struct OtherTarget {
    session: String,
    window: String,
    item: Item,
}

impl OtherTarget {
    fn checked(session: String, window: String, item: Item, view: &serde_json::Value) -> Option<Self> {
        (view["session_id"].as_str() == Some(&session)
            && session::windows(view).any(|w| w["window_id"].as_str() == Some(&window))
            && matches!(item, Item::Go | Item::Mute | Item::Unread | Item::Read))
        .then_some(Self { session, window, item })
    }
}

/// The menu for the tab at `index` of `count`: separators as `None`, and
/// whether each item can run. The mark row reads Mark as Read on a tab that
/// carries a done or unread mark, and only a tab other than the one in front
/// has panes to move into it.
fn items(index: usize, count: usize, marked: bool, into_current: bool, to_new_window: bool, can_float: bool) -> Items {
    let mut list = vec![
        Some((Item::Rename, true)),
        None,
        Some((Item::Mute, true)),
        Some((if marked { Item::Read } else { Item::Unread }, true)),
        None,
        Some((Item::MoveLeft, index > 0)),
        Some((Item::MoveRight, index + 1 < count)),
        Some((Item::MoveToNewWindow, to_new_window)),
        Some((Item::Float, can_float)),
    ];
    if into_current {
        list.push(Some((Item::MoveIntoCurrent, true)));
    }
    list.extend([None, Some((Item::CloseOthers, count > 1)), Some((Item::Close, true))]);
    list
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct TabPresentation {
    show_reason: Option<&'static str>,
    can_restore: bool,
}

impl TabPresentation {
    fn rows(self) -> impl Iterator<Item = Row> {
        std::iter::once(Some((Item::ShowInOwnWindow, self.show_reason.is_none())))
            .chain(self.can_restore.then_some(Some((Item::RestoreToThisWindow, true))))
    }
}

struct MenuRows {
    items: Items,
    labels: Labels,
}

enum Labels {
    Tab {
        other: bool,
        others: usize,
        muted: bool,
        unavailable: Option<TabMoveUnavailable>,
        float_reason: Option<&'static str>,
        presentation: TabPresentation,
    },
    Session {
        ask: bool,
    },
}

/// What a row reads, what it is called and what it draws at the left:
/// every row has an icon, as the Mac app's do.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RowText {
    label: String,
    icon: IconName,
    hint: Option<String>,
    reason: Option<&'static str>,
}

/// A tab menu's row, in whatever state the tab is in.
fn tab_row(place: Place, item: Item, muted: bool, confirm: bool, others: usize) -> RowText {
    let (up, down) = place.moves();
    let (label, icon) = match item {
        Item::Go => ("Go to Tab".to_owned(), IconName::AppWindow),
        Item::Rename => ("Rename Tab…".to_owned(), IconName::Pencil),
        Item::MoveLeft => (up.to_owned(), IconName::SquareArrowUp),
        Item::MoveRight => (down.to_owned(), IconName::SquareArrowDown),
        Item::MoveToNewWindow => ("Move Tab to New Window".to_owned(), IconName::ExternalLink),
        Item::ShowInOwnWindow => (SHOW_TAB_WINDOW.to_owned(), IconName::AppWindow),
        Item::RestoreToThisWindow => (RESTORE_TAB_WINDOW.to_owned(), IconName::ArrowLeft),
        Item::Float => ("Float Tab".to_owned(), IconName::Layers2),
        Item::MoveIntoCurrent => ("Move into Current Tab".to_owned(), IconName::SquareSplitHorizontal),
        Item::Mute if muted => ("Unmute Tab".to_owned(), IconName::Bell),
        Item::Mute => ("Mute Tab".to_owned(), IconName::VolumeOff),
        Item::Unread => ("Mark as Unread".to_owned(), IconName::Mail),
        Item::Read => ("Mark as Read".to_owned(), IconName::Check),
        Item::CloseOthers if confirm => {
            let label =
                if others == 1 { "Close 1 Other Tab?".to_owned() } else { format!("Close {others} Other Tabs?") };
            (label, IconName::SquareX)
        }
        Item::CloseOthers => ("Close Other Tabs".to_owned(), IconName::SquareX),
        Item::Close => ("Close Tab".to_owned(), IconName::X),
        Item::NewTab | Item::RenameSession | Item::MoveSessionUp | Item::MoveSessionDown | Item::CloseSession => {
            (String::new(), IconName::X)
        }
    };
    RowText { label, icon, hint: None, reason: None }
}

/// A session row's label and icon. Close Session's label says what closing
/// takes with it once it asks.
fn session_row(item: Item, confirm: bool) -> RowText {
    let (label, icon) = match item {
        Item::NewTab => ("New Tab in Session".to_owned(), IconName::Plus),
        Item::RenameSession => ("Rename Session…".to_owned(), IconName::Pencil),
        Item::MoveSessionUp => ("Move Session Up".to_owned(), IconName::SquareArrowUp),
        Item::MoveSessionDown => ("Move Session Down".to_owned(), IconName::SquareArrowDown),
        Item::CloseSession if confirm => ("Discard Held Panes & Close?".to_owned(), IconName::X),
        Item::CloseSession => ("Close Session".to_owned(), IconName::X),
        _ => (String::new(), IconName::X),
    };
    RowText { label, icon, hint: None, reason: None }
}

/// The key that runs a row, where a binding does the same thing the row
/// does. Another session's tab menu has none: its keys act on the tab in
/// front of this window, not on that session.
fn tab_hint(own_session: bool, item: Item, keys: &crate::keybind::Keymap) -> Option<String> {
    if !own_session {
        return None;
    }
    let cmd = match item {
        Item::Rename => Command::RenameTab,
        Item::MoveLeft => Command::MoveTab(false),
        Item::MoveRight => Command::MoveTab(true),
        Item::Mute => Command::ToggleMuteTab(None),
        Item::Unread | Item::Read => Command::MarkTabUnread(None),
        Item::CloseOthers => Command::CloseOtherTabs,
        Item::Close => Command::CloseCurrentTab,
        Item::RestoreToThisWindow => Command::RestoreTabWindow(None),
        // A key can't name the tab these act on.
        Item::Go
        | Item::MoveToNewWindow
        | Item::ShowInOwnWindow
        | Item::Float
        | Item::MoveIntoCurrent
        | Item::NewTab
        | Item::RenameSession
        | Item::MoveSessionUp
        | Item::MoveSessionDown
        | Item::CloseSession => return None,
    };
    keys.hint(&cmd)
}

/// The menu's top-left: at the pointer, moved back inside the window when
/// it would spill past an edge.
pub fn menu_origin(at: Point<Pixels>, menu: Size<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    let max_x = (viewport.width - menu.width - px(EDGE)).max(px(EDGE));
    let max_y = (viewport.height - menu.height - px(EDGE)).max(px(EDGE));
    // A menu with no room under the pointer, as from a tab in a toolbar
    // along the bottom, opens upward from it rather than over it.
    let y = if at.y > max_y { at.y - menu.height } else { at.y };
    point(at.x.clamp(px(EDGE), max_x), y.clamp(px(EDGE), max_y))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabMoveUnavailable {
    Disconnected,
    RequiresRevision,
    NoTab,
    OnlyTab,
    MovePending,
    NoOtherSession,
}

impl TabMoveUnavailable {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Disconnected => "Not connected to Rex",
            Self::RequiresRevision => "Requires Rex API r22 or later",
            Self::NoTab => "No tab to move",
            Self::OnlyTab => "This is the session's only tab",
            Self::MovePending => "Another tab move is pending",
            Self::NoOtherSession => "No other session",
        }
    }
}

pub(crate) const TAB_TRANSFER_REVISION: u64 = 22;

fn transfer_tab<'v>(
    revision: Option<u64>,
    shown: &str,
    view: SessionView<'v>,
    tab: Option<&str>,
) -> Result<&'v str, TabMoveUnavailable> {
    let revision = revision.ok_or(TabMoveUnavailable::Disconnected)?;
    if revision < TAB_TRANSFER_REVISION {
        return Err(TabMoveUnavailable::RequiresRevision);
    }
    if shown.is_empty() || view.session_id() != Some(shown) {
        return Err(TabMoveUnavailable::NoTab);
    }
    let tab = tab
        .filter(|id| !id.is_empty())
        .and_then(|id| view.window(id))
        .and_then(|w| w.id())
        .ok_or(TabMoveUnavailable::NoTab)?;
    if view.windows().take(2).count() < 2 {
        return Err(TabMoveUnavailable::OnlyTab);
    }
    Ok(tab)
}

impl Workspace {
    /// Checks an exact tab when given, or the active tab when not.
    pub(crate) fn tab_for_new_window(&self, tab: Option<&str>) -> Result<&str, TabMoveUnavailable> {
        if self.tab_move_pending() {
            return Err(TabMoveUnavailable::MovePending);
        }
        self.tab_for_transfer(tab)
    }

    pub(crate) fn tab_for_transfer(&self, tab: Option<&str>) -> Result<&str, TabMoveUnavailable> {
        if self.is_quick_terminal() {
            return Err(TabMoveUnavailable::NoTab);
        }
        transfer_tab(
            self.current_control_revision(),
            self.shown_id(),
            self.snapshot(),
            tab.or_else(|| self.main_tab_id()),
        )
    }

    /// Opens the menu for a tab at `position`, a point in the window.
    pub fn open_tab_menu(
        &mut self,
        window_id: &str,
        place: Place,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.shown_id().to_owned();
        self.open_session_tab_menu(&session, window_id, place, position, window, cx);
    }

    pub fn open_session_tab_menu(
        &mut self,
        session: &str,
        window_id: &str,
        place: Place,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_menu(None, session, Some(window_id), place, position, window, cx, false);
    }

    /// Opens a tab's menu from its Activity row, leaving the Activity
    /// popover or sidebar list open behind it.
    pub fn open_activity_tab_menu(
        &mut self,
        session: &str,
        window_id: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_menu(None, session, Some(window_id), Place::Sidebar, position, window, cx, true);
    }

    /// Opens the menu for the row of `session`, shown or not.
    pub fn open_session_menu(
        &mut self,
        session: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.close_connection().is_some() && self.session_tab_count(session).is_none() {
            self.request_session_view(session, u64::MAX);
        }
        self.open_menu(None, session, None, Place::Sidebar, position, window, cx, false);
    }

    /// Opens the menu for the row of `host`'s `session`, on a host the window
    /// may not show.
    pub fn open_host_session_menu(
        &mut self,
        host: crate::sidebar_hosts::SidebarHost,
        session: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_menu(Some(host), session, None, Place::Sidebar, position, window, cx, false);
    }

    /// Opens a session row's menu, from the sidebar: the window's own session
    /// keeps the tab paths, another host's is read over an observer.
    pub(crate) fn open_sidebar_session_menu(
        &mut self,
        host: &crate::sidebar_hosts::SidebarHost,
        session: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if host.is_current {
            self.open_session_menu(session, position, window, cx);
        } else {
            self.open_host_session_menu(host.clone(), session, position, window, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn open_menu(
        &mut self,
        host: Option<crate::sidebar_hosts::SidebarHost>,
        session: &str,
        window_id: Option<&str>,
        place: Place,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
        from_activity: bool,
    ) {
        if self.is_quick_terminal() {
            return;
        }
        self.with_palette_focus_change(window, cx, |ws, window, cx| {
            ws.activate_tab_menu(host, session, window_id, place, position, window, cx, from_activity);
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn activate_tab_menu(
        &mut self,
        host: Option<crate::sidebar_hosts::SidebarHost>,
        session: &str,
        window_id: Option<&str>,
        place: Place,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
        from_activity: bool,
    ) {
        self.close_switcher(window, cx);
        if !from_activity {
            self.close_activity(window, cx);
        }
        let prior_focus = self
            .tab_menu
            .as_mut()
            .and_then(|m| m.prior_focus.take())
            .or_else(|| window.focused(cx).filter(|focus| *focus != self.surface.focus));
        // The input handler under the menu may be a field, not a terminal.
        // Take it off that field until the menu lets go of the keys.
        self.surface.focus.focus(window, cx);
        self.prepare_tab_menu_keys();
        self.cancel_resume_focus();
        let insets = crate::chrome::client_frame_insets(window.window_decorations());
        let at = point(position.x - insets.left, position.y - insets.top);
        self.tab_menu = Some(TabMenu {
            session: Some(session.to_owned()),
            window: window_id.map(str::to_owned),
            host,
            place,
            from_activity,
            at,
            reveal: Reveal::opening(),
            confirming: false,
            close_targets: None,
            selected: None,
            hovered: None,
            prior_focus,
            width: None,
            float_reason: None,
            presentation: TabPresentation::default(),
        });
        if self.was_destroyed() {
            self.retire_tab_menu();
        }
        cx.notify();
    }

    pub(crate) fn retire_tab_menu(&mut self) {
        if let Some(menu) = self.tab_menu.as_mut().filter(|m| !m.reveal.closing) {
            menu.session.take();
            menu.prior_focus.take();
            menu.selected = None;
            menu.confirming = false;
        }
    }

    pub(crate) fn tab_menu_has_keys(&self) -> bool {
        self.tab_menu.as_ref().is_some_and(|m| !m.reveal.closing)
    }

    fn start_tab_menu_close(&mut self, cx: &mut Context<Self>) -> Option<(FocusHandle, bool)> {
        let m = self.tab_menu.as_mut().filter(|m| !m.reveal.closing)?;
        m.reveal.close();
        cx.notify();
        m.prior_focus.take().map(|prior| (prior, m.from_activity))
    }

    /// A click outside the menu can give focus to a new destination.
    pub fn close_tab_menu(&mut self, cx: &mut Context<Self>) {
        self.start_tab_menu_close(cx);
    }

    fn close_tab_menu_restoring_focus(&mut self, cx: &mut Context<Self>) {
        let Some((prior, from_activity)) = self.start_tab_menu_close(cx) else { return };
        let handle = self.surface.window_handle;
        let this = cx.entity().downgrade();
        // An action can focus a field as it closes the menu. Don't steal that focus.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |ws, cx| {
                    if !ws.tab_menu_has_keys()
                        && ws.surface.focus.is_focused(window)
                        && (!from_activity || ws.activity_open())
                    {
                        prior.focus(window, cx);
                    }
                });
            });
        });
    }

    pub(crate) fn tab_menu_key(&mut self, key: &Keystroke, held: bool, window: &mut Window, cx: &mut Context<Self>) {
        if key.key == "escape" {
            self.close_tab_menu_restoring_focus(cx);
            return;
        }
        if key.modifiers.number_of_modifiers() != 0 {
            return;
        }
        match key.key.as_str() {
            "up" | "down" => {
                let Some(rows) = self.tab_menu_rows() else { return };
                if let Some(m) = &mut self.tab_menu {
                    m.selected = step(&rows.items, m.selected, key.key == "down");
                    cx.notify();
                }
            }
            // Each confirmation takes a new press, not another tick of auto-repeat.
            "enter" if !held => {
                if let Some(item) = self.tab_menu.as_ref().and_then(|m| m.selected) {
                    self.run_tab_item(item, window, cx);
                } else if self.tab_menu_rows().is_none() {
                    self.close_tab_menu_restoring_focus(cx);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn run_tab_item(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tab_menu_has_keys() {
            return;
        }
        // A highlighted or drawn row may have lost its target or become disabled.
        let Some(rows) = self.tab_menu_rows() else {
            self.close_tab_menu_restoring_focus(cx);
            return;
        };
        if !enabled(&rows.items, item) {
            return;
        }
        let Some(m) = self.tab_menu.as_ref() else { return };
        let Some(session) = m.session.clone() else { return };
        let Some(id) = m.window.clone() else {
            self.run_session_item(&session, item, window, cx);
            return;
        };
        self.run_tab_action(session, id, item, window, cx);
    }

    pub(crate) fn run_tab_action(
        &mut self,
        session: String,
        id: String,
        item: Item,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from_activity = self.tab_menu.as_ref().is_some_and(|m| m.from_activity);
        if session != self.shown_id() {
            if from_activity && item == Item::Go {
                self.close_activity(window, cx);
            }
            self.close_tab_menu_restoring_focus(cx);
            if matches!(item, Item::MoveToNewWindow | Item::ShowInOwnWindow | Item::RestoreToThisWindow | Item::Float) {
                return;
            }
            if item == Item::Close {
                let payload = serde_json::json!({"session_id": session, "window_id": id});
                self.close_ordered("session.close_window", payload);
                return;
            }
            self.read_other_tab_for_action(session, id, item);
            return;
        }
        if item == Item::CloseOthers && self.tab_menu.as_ref().is_some_and(|m| !m.confirming) {
            let connection = self.accepted_epoch();
            let targets =
                self.snapshot().windows().filter_map(|w| w.id()).filter(|w| *w != id).map(str::to_owned).collect();
            let m = self.tab_menu.as_mut().unwrap();
            m.close_targets = Some((connection, targets));
            m.confirming = true;
            m.width = None;
            cx.notify();
            return;
        }
        let close_targets = self.tab_menu.as_mut().and_then(|m| m.close_targets.take());
        self.close_tab_menu_restoring_focus(cx);
        // A row of the Activity list closes it when the action it runs
        // navigates or opens something over it.
        if from_activity && matches!(item, Item::Go | Item::Rename | Item::MoveIntoCurrent) {
            self.close_activity(window, cx);
        }
        let ids: Vec<String> = self.snapshot().windows().filter_map(|w| w.id().map(str::to_owned)).collect();
        let Some(i) = ids.iter().position(|w| *w == id) else { return };
        match item {
            Item::Go => self.command(Command::GoToTab(id), cx),
            // Rename Tab opens the palette's step, which starts on the tab's
            // current title and offers the default back.
            Item::Rename => self.open_palette(Mode::Rename(Target::Tab(id)), window, cx),
            Item::MoveLeft if i > 0 => self.move_tab(&id, Some(&ids[i - 1])),
            Item::MoveRight if i + 1 < ids.len() => self.move_tab(&id, ids.get(i + 2).map(String::as_str)),
            Item::MoveToNewWindow => {
                if self.tab_for_new_window(Some(&id)).is_ok() {
                    self.move_tab_to_new_window(id, gpui_linux::x11_user_event_time(), cx);
                }
            }
            Item::ShowInOwnWindow => self.command(Command::ShowTabWindow(Some(id)), cx),
            Item::RestoreToThisWindow => self.command(Command::RestoreTabWindow(Some(id)), cx),
            Item::Float => self.command(Command::FloatTab(Some(id)), cx),
            Item::MoveIntoCurrent => self.command(Command::MoveIntoCurrentTab(id), cx),
            Item::CloseOthers => {
                let Some((connection, targets)) = close_targets else { return };
                if self.close_connection() != Some(connection) {
                    return;
                }
                let keep = crate::closing::CloseOthers { tab: id, pane: None };
                for other in targets.iter().filter(|other| ids.contains(other)) {
                    self.queue_close(crate::closing::UndoableClose::other(
                        keep.clone(),
                        &session,
                        other,
                        connection,
                        self.implicit_end.clone(),
                    ));
                }
            }
            Item::Close => self.command(Command::CloseTab(id), cx),
            Item::Mute => self.command(Command::ToggleMuteTab(Some(id)), cx),
            Item::Unread => self.command(Command::MarkTabUnread(Some(id)), cx),
            Item::Read => {
                let session = self.shown_id().to_owned();
                self.mark_tab_read(&session, &id, cx);
                cx.notify();
            }
            Item::MoveLeft
            | Item::MoveRight
            | Item::NewTab
            | Item::RenameSession
            | Item::MoveSessionUp
            | Item::MoveSessionDown
            | Item::CloseSession => {}
        }
    }

    fn run_session_item(&mut self, session: &str, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        // A row of another host can only make a new tab there: closing,
        // renaming and moving it need a connection that host's observer
        // doesn't offer.
        if let Some(host) = self.tab_menu.as_ref().and_then(|m| m.host.clone()).filter(|h| !h.is_current) {
            if item == Item::NewTab {
                self.close_tab_menu_restoring_focus(cx);
                self.sidebar_row_action(&host, session.to_owned(), None, window, cx);
            }
            return;
        }
        let ask = self.needs_session_close_confirmation(session);
        let Some(m) = self.tab_menu.as_mut() else { return };
        let confirmed = m.confirming && ask;
        let Some(step) = session_step(session, item, confirmed, ask, true) else { return };
        if step == SessionStep::Ask {
            m.confirming = true;
            m.width = None;
            cx.notify();
            return;
        }
        self.close_tab_menu_restoring_focus(cx);
        match step {
            SessionStep::NewTab(s) => self.new_tab_in(s, cx),
            // Without a sidebar, only the shown session's name has a field
            // to be edited in, so another's is named in the palette.
            SessionStep::Rename(s) if s != self.shown_id() && !self.settings.toolbar_layout.has_sidebar() => {
                self.open_palette(crate::palette::Mode::Rename(Target::Session(s)), window, cx);
            }
            SessionStep::Rename(s) => self.start_rename(Target::Session(s), window, cx),
            SessionStep::Move(s, forward) => self.move_session(&s, forward),
            SessionStep::Close(s) => self.close_session(&s, confirmed),
            SessionStep::Ask => {}
        }
    }

    fn read_other_tab_for_action(&mut self, session: String, id: String, item: Item) {
        let navigation = (item == Item::Go).then(|| self.choose_switch_target());
        let (Some(ctl), Some(connection)) = (self.installed_control().cloned(), self.close_connection()) else {
            return;
        };
        let (tx, server) = (self.msg_tx.clone(), self.endpoint().to_owned());
        self.rt.spawn(async move {
            let payload = serde_json::json!({"session_id": session});
            let result = ctl
                .call_on_connection(connection, "session.view", payload)
                .await
                .map(session::unwrap_view)
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(crate::workspace::Msg::OtherTabAction {
                server,
                connection,
                navigation,
                session,
                window: id,
                item,
                result,
            });
        });
    }

    pub fn finish_other_tab_action(
        &mut self,
        session_id: String,
        window_id: String,
        item: Item,
        result: Result<serde_json::Value, String>,
        cx: &mut Context<Self>,
    ) {
        let view = match result {
            Ok(view) => view,
            Err(error) => {
                self.toast(format!("Could not read tab: {error}"), true);
                cx.notify();
                return;
            }
        };
        let Some(OtherTarget { session: session_id, window: window_id, item }) =
            OtherTarget::checked(session_id.clone(), window_id, item, &view)
        else {
            self.toast("Tab no longer exists", false);
            self.request_session_view(&session_id, u64::MAX);
            cx.notify();
            return;
        };
        match item {
            Item::Go => self.request_session_switch(session_id, Some(crate::anything::Aim::Tab(window_id))),
            Item::Mute if session_id == self.shown_id() => self.toggle_mute(Some(window_id), cx),
            Item::Unread if session_id == self.shown_id() => self.mark_unread(Some(window_id)),
            Item::Read => self.mark_tab_read(&session_id, &window_id, cx),
            Item::Mute => {
                self.modify_attention_tab(&session_id, &window_id, crate::attention::TabEdit::Mute(None));
                crate::badge::refresh_badge(cx);
            }
            Item::Unread => {
                self.modify_attention_tab(&session_id, &window_id, crate::attention::TabEdit::Unread(true));
            }
            _ => {}
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn assert_tab_menu_state(&self, selected: Option<Item>, actionable: bool, saved_focus: bool) {
        let menu = self.tab_menu.as_ref().unwrap();
        assert_eq!(menu.selected, selected);
        assert_eq!(menu.prior_focus.is_some(), saved_focus);
        assert_eq!(self.tab_menu_rows().is_some(), actionable);
        assert!(!menu.confirming);
    }

    fn tab_menu_rows(&self) -> Option<MenuRows> {
        let m = self.tab_menu.as_ref()?;
        let session = m.session.as_deref()?;
        let Some(id) = m.window.as_deref() else { return self.session_menu_rows(m, session) };
        let marked = self.tab_marked(session, id);
        let muted = self.attention_tab(session, id).muted;
        let other = session != self.shown_id();
        if other {
            let crate::sidebar::SessionTabsState::Loaded { tabs, .. } = self.sidebar_state.tabs_of(session)? else {
                return None;
            };
            let others = tabs.len().saturating_sub(1);
            return tabs.iter().any(|t| t.id == id).then(|| MenuRows {
                items: other_items(marked),
                labels: Labels::Tab {
                    other,
                    others,
                    muted,
                    unavailable: None,
                    float_reason: None,
                    presentation: TabPresentation::default(),
                },
            });
        }
        let view = self.snapshot();
        let ids: Vec<_> = view.windows().filter_map(|w| w.id()).collect();
        let index = ids.iter().position(|&w| w == id)?;
        let unavailable = self.tab_for_new_window(Some(id)).err();
        let float_reason = self.can_float_tab(Some(id)).err();
        // A tab can only hand its panes to a different tab in front.
        let into_current = self.main_tab_id().is_some_and(|w| w != id);
        let presentation = TabPresentation {
            show_reason: self.tab_to_show_in_window(Some(id)).err(),
            can_restore: self.tab_window_to_restore(Some(id)).is_some(),
        };
        let mut rows = items(index, ids.len(), marked, into_current, unavailable.is_none(), float_reason.is_none());
        let others = if m.confirming {
            m.close_targets
                .as_ref()
                .map_or(0, |(_, targets)| targets.iter().filter(|id| ids.contains(&id.as_str())).count())
        } else {
            ids.len() - 1
        };
        if m.confirming
            && others == 0
            && let Some(Some((_, enabled))) = rows.iter_mut().find(|row| matches!(row, Some((Item::CloseOthers, _))))
        {
            *enabled = false;
        }
        let before_float = rows.iter().position(|row| matches!(row, Some((Item::Float, _)))).unwrap();
        rows.splice(before_float..before_float, presentation.rows());
        Some(MenuRows {
            items: rows,
            labels: Labels::Tab { other, others, muted, unavailable, float_reason, presentation },
        })
    }

    fn session_menu_rows(&self, m: &TabMenu, session: &str) -> Option<MenuRows> {
        // Another host is listed by a read-only observer.
        let (movable, index, count) = if let Some(host) = m.host.as_ref().filter(|h| !h.is_current) {
            if self.host_sidebar_sessions(&host.canonical).is_some_and(|all| !all.iter().any(|id| id == session)) {
                return None;
            }
            let ids = self.host_session_ids(host);
            (false, ids.iter().position(|id| id.as_str() == session), ids.len())
        } else {
            let index = self.sessions.position(session);
            if session != self.shown_id() && index.is_none() {
                return None;
            }
            (true, index, self.sessions.entries.len())
        };
        let ask = movable && self.needs_session_close_confirmation(session);
        Some(MenuRows { items: session_items(movable, index, count), labels: Labels::Session { ask } })
    }

    pub fn tab_menu_overlay(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        viewport: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let m = self.tab_menu.as_mut()?;
        let open = m.reveal.step(self.motion, now, animating);
        if m.reveal.gone() {
            self.tab_menu = None;
            return None;
        }
        let Some(MenuRows { items, labels }) = self.tab_menu_rows() else {
            // Keep the menu on screen so Enter meant for it cannot reach the shell.
            let m = self.tab_menu.as_mut()?;
            m.selected = None;
            m.confirming = false;
            return Some(unavailable_card(theme, window, m, open, viewport));
        };
        let m = self.tab_menu.as_mut()?;
        m.selected = m.selected.filter(|&item| enabled(&items, item));
        let confirmation = match labels {
            Labels::Tab { float_reason, presentation, others, .. } => {
                if m.confirming && others == 0 {
                    m.confirming = false;
                    m.close_targets = None;
                }
                if m.float_reason != float_reason || m.presentation != presentation {
                    m.float_reason = float_reason;
                    m.presentation = presentation;
                    m.width = None;
                }
                Item::CloseOthers
            }
            Labels::Session { ask } => {
                m.confirming &= ask;
                Item::CloseSession
            }
        };
        let (place, confirming, keys) = (m.place, m.confirming, &self.keys);
        let row = |item: Item| match labels {
            Labels::Tab { other, others, muted, unavailable, float_reason, presentation } => {
                let mut text = tab_row(place, item, muted, confirming, others);
                let reason = match item {
                    Item::MoveToNewWindow => unavailable.map(TabMoveUnavailable::message),
                    Item::Float => float_reason,
                    Item::ShowInOwnWindow => presentation.show_reason,
                    _ => None,
                };
                text.reason = reason;
                if reason.is_none() {
                    text.hint = tab_hint(!other, item, keys);
                }
                text
            }
            Labels::Session { .. } => session_row(item, confirming),
        };
        Some(menu_card(
            theme,
            window,
            m.at,
            open,
            viewport,
            items,
            m.confirming.then_some(confirmation),
            m.selected.or(m.hovered),
            row,
            &mut m.width,
            cx,
        ))
    }
}

/// The width a row needs: its padding, icon and gap, its label, and its hint
/// beyond `ROW_GAP`. `shape` returns the width of text at a size.
fn row_width(text: &RowText, shape: &mut impl FnMut(&str, f32) -> f32) -> f32 {
    let hint = match text.reason {
        Some(why) => ROW_GAP + shape(why, HINT_SIZE),
        None => text.hint.as_deref().map_or(0.0, |h| ROW_GAP + crate::keycaps::width(h, &mut *shape)),
    };
    2.0 * (PAD + ROW_PAD_X) + ICON + ICON_GAP + shape(&text.label, LABEL_SIZE) + hint
}

/// The card's width: the widest row, at least `WIDTH`, and `REASON_WIDTH` when
/// a disabled row explains itself. A window narrower than its edge margin allows
/// caps it, and only then does a row's label truncate.
fn menu_width(
    rows: &[RowText],
    has_reason: bool,
    viewport: Size<Pixels>,
    mut shape: impl FnMut(&str, f32) -> f32,
) -> f32 {
    let widest = rows.iter().map(|row| row_width(row, &mut shape)).fold(0.0, f32::max);
    // The reason and title are shaped separately; keep room for both to round up.
    let wanted = if has_reason { (widest + SLACK + 10.0).max(REASON_WIDTH) } else { (widest + SLACK).max(WIDTH) };
    wanted.min((viewport.width.as_f32() - 2.0 * EDGE).max(0.0))
}

fn unavailable_card(
    theme: &Theme,
    window: &mut Window,
    menu: &TabMenu,
    open: f32,
    viewport: Size<Pixels>,
) -> AnyElement {
    let label = if menu.session.is_none() {
        "This menu is no longer available. Press Enter or Esc to dismiss."
    } else if menu.window.is_some() {
        "This tab is no longer available. Press Enter or Esc to dismiss."
    } else {
        "This session is no longer available. Press Enter or Esc to dismiss."
    };
    let width = crate::toolbar::text_width(window, label, LABEL_SIZE, FontWeight::NORMAL) + 2.0 * (PAD + ROW_PAD_X);
    let width = (width.ceil() + SLACK + 2.0).min((viewport.width.as_f32() - 2.0 * EDGE).max(0.0));
    let row = div()
        .id("tab-menu-unavailable")
        .h(px(ROW_H))
        .mx(px(PAD))
        .px(px(ROW_PAD_X))
        .flex()
        .items_center()
        .text_size(px(LABEL_SIZE))
        .text_color(color(theme.text))
        .child(div().truncate().child(label))
        .map(|d| crate::bounds::watching(d, "tab-menu-unavailable"));
    card_at(theme, menu.at, open, viewport, size(px(width), px(ROW_H + 2.0 * PAD)), [row.into_any_element()])
}

/// The card of a menu at `at`: its rows in order, separators as `None`,
/// and the item that has asked to be chosen again, in the danger color.
#[allow(clippy::too_many_arguments)]
fn menu_card(
    theme: &Theme,
    window: &mut Window,
    at: Point<Pixels>,
    open: f32,
    viewport: Size<Pixels>,
    list: Items,
    asking: Option<Item>,
    highlighted: Option<Item>,
    text: impl Fn(Item) -> RowText,
    width: &mut Option<f32>,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let height = 2.0 * PAD + list.iter().map(|i| if i.is_some() { ROW_H } else { popover::SEPARATOR_H }).sum::<f32>();
    let width = match *width {
        Some(width) => width,
        None => {
            let has_reason = [Item::MoveToNewWindow, Item::Float, Item::ShowInOwnWindow]
                .into_iter()
                .any(|i| list.contains(&Some((i, false))));
            let rows: Vec<RowText> = list.iter().flatten().map(|(item, _)| text(*item)).collect();
            let measured = menu_width(&rows, has_reason, viewport, |text, size| {
                crate::toolbar::text_width(window, text, size, FontWeight::NORMAL)
            });
            *width = Some(measured);
            measured
        }
    };
    let on_accent = theme.on_accent();
    let rows = list.into_iter().enumerate().map(|(n, entry)| {
        let Some((item, enabled)) = entry else { return popover::separator(theme).into_any_element() };
        let danger = asking == Some(item);
        let hover_bg = if danger { color(theme.danger) } else { color(theme.accent) };
        let hover_ink = if danger { Theme::on_color(theme.danger) } else { on_accent };
        // Inherited hover styles and group hover can change on different
        // frames. Resolve the entire row before laying out its children.
        let active = enabled && highlighted == Some(item);
        let ink = if !enabled {
            color(theme.faint)
        } else if active {
            hover_ink
        } else if danger {
            color(theme.danger)
        } else {
            color(theme.text)
        };
        let key_ink = if active || !enabled || danger || theme.high_contrast { ink } else { color(theme.muted) };
        let RowText { label, icon, hint, reason } = text(item);
        let row =
            div()
                .id(SharedString::from(format!("tab-menu-{n}")))
                .role(accesskit::Role::MenuItem)
                .aria_label(label.clone())
                .when_some(hint.as_deref().or(reason), |d, h| d.aria_description(h.to_owned()))
                .h(px(ROW_H))
                .mx(px(PAD))
                .px(px(ROW_PAD_X))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(ROW_GAP))
                .rounded(px(6.0))
                .text_color(ink)
                .when(danger && !active, |d| d.bg(alpha(theme.danger, 0.14)))
                .when(active, |d| d.bg(hover_bg))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(ICON_GAP))
                        .child(div().w(px(ICON)).flex_shrink_0().flex().items_center().child(icons::sized(icon, ICON)))
                        .child(div().min_w_0().truncate().child(label)),
                )
                .children(reason.map(|why| {
                    div().flex_shrink_0().text_size(px(HINT_SIZE)).text_color(color(theme.muted)).child(why)
                }))
                .children(hint.map(|h| crate::keycaps::keycaps(&h, key_ink)));
        let row = match item {
            Item::Float => crate::bounds::watching(row, "tab-menu-float"),
            Item::ShowInOwnWindow => crate::bounds::watching(row, "tab-menu-show-window"),
            Item::RestoreToThisWindow => crate::bounds::watching(row, "tab-menu-restore-window"),
            _ => row,
        };
        if !enabled {
            return crate::a11y::Control::new(row, false).into_any_element();
        }
        row.cursor_pointer()
            .on_mouse_move(cx.listener(move |ws, _: &MouseMoveEvent, _, cx| {
                if let Some(m) = &mut ws.tab_menu
                    && (m.selected.take().is_some() || m.hovered != Some(item))
                {
                    m.hovered = Some(item);
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(move |ws, over: &bool, _, cx| {
                if !over
                    && let Some(m) = &mut ws.tab_menu
                    && m.hovered == Some(item)
                {
                    m.hovered = None;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |ws, _, window, cx| ws.run_tab_item(item, window, cx)))
            .into_any_element()
    });
    card_at(theme, at, open, viewport, size(px(width), px(height)), rows)
}

fn card_at(
    theme: &Theme,
    at: Point<Pixels>,
    open: f32,
    viewport: Size<Pixels>,
    menu_size: Size<Pixels>,
    rows: impl IntoIterator<Item = AnyElement>,
) -> AnyElement {
    let at = menu_origin(at, menu_size, viewport);
    let (w, h) = popover::revealed(menu_size.width.as_f32(), menu_size.height.as_f32(), open);
    div()
        .absolute()
        .left(at.x)
        .top(at.y - px(3.0 * (1.0 - open.min(1.0))))
        .child(
            popover::card(theme, open)
                .id("tab-menu")
                .occlude()
                .w(px(w))
                .h(px(h))
                .py(px(PAD))
                .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                .children(rows),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(list: Items) -> Vec<Item> {
        list.into_iter().flatten().map(|(i, _)| i).collect()
    }

    #[::core::prelude::v1::test]
    fn tab_menu_arrows_skip_separators_and_disabled_rows() {
        let list = items(0, 1, false, false, false, false);
        assert_eq!(step(&list, None, true), Some(Item::Rename));
        assert_eq!(step(&list, None, false), Some(Item::Close));
        assert_eq!(step(&list, Some(Item::Rename), true), Some(Item::Mute));
        assert_eq!(step(&list, Some(Item::Unread), true), Some(Item::Close));
        assert_eq!(step(&list, Some(Item::Close), true), Some(Item::Rename));
        assert_eq!(step(&list, Some(Item::Close), false), Some(Item::Unread));
        assert_eq!(step(&list, Some(Item::Rename), false), Some(Item::Close));
        assert_eq!(step(&list, Some(Item::MoveRight), true), Some(Item::Rename));
        assert_eq!(step(&[None, Some((Item::Close, false))], None, true), None);
    }

    fn fixture_tabs(ws: &mut Workspace, cx: &mut Context<Workspace>) {
        let view = serde_json::json!({
            "session_id": "session",
            "active_window_id": "active",
            "windows": [{"window_id": "active"}, {"window_id": "inactive"}],
        });
        assert!(crate::workspace::tests::install_test_switch(ws, "session", view, cx));
    }

    fn menu_fixture(name: &str, test: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) {
        crate::workspace::tests::with_test_workspace(module_path!(), name, |ws, cx| {
            ws.update(cx, |ws, window, cx| {
                fixture_tabs(ws, cx);
                ws.open_tab_menu("inactive", Place::Sidebar, point(px(50.), px(55.)), window, cx);
                test(ws, window, cx);
            })
            .unwrap();
        });
    }

    #[::core::prelude::v1::test]
    fn toolbar_menu_takes_keys_from_a_replaced_tab_or_session_menu() {
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "toolbar_menu_takes_keys_from_a_replaced_tab_or_session_menu",
            |handle, cx| {
                let at = point(px(60.), px(70.));
                for session in [false, true] {
                    handle
                        .update(cx, |ws, window, cx| {
                            fixture_tabs(ws, cx);
                            if session {
                                ws.open_session_menu("session", at, window, cx);
                            } else {
                                ws.open_tab_menu("inactive", Place::Sidebar, at, window, cx);
                            }
                            ws.open_toolbar_menu(at, cx);
                        })
                        .unwrap();
                    cx.update_window(handle.into(), |_, window, cx| {
                        window.draw(cx).clear(cx);
                        assert!(window.dispatch_keystroke(Keystroke::parse("down").unwrap(), cx));
                    })
                    .unwrap();
                    handle
                        .update(cx, |ws, _, _| {
                            let menu = ws.surface.menu.as_ref().unwrap();
                            assert_eq!(menu.selected.and_then(|row| menu.pick(row)), Some(Command::NewTab));
                            assert!(!ws.tab_menu_has_keys());
                        })
                        .unwrap();
                    cx.update_window(handle.into(), |_, window, cx| {
                        assert!(window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx));
                    })
                    .unwrap();
                    handle.update(cx, |ws, _, _| assert!(ws.palette.is_none())).unwrap();
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn escape_restores_the_filter_but_a_pane_click_does_not() {
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "escape_restores_the_filter_but_a_pane_click_does_not",
            |handle, cx| {
                let at = point(px(50.), px(55.));
                handle
                    .update(cx, |ws, _, cx| {
                        fixture_tabs(ws, cx);
                        ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                    })
                    .unwrap();
                for escape in [true, false] {
                    handle
                        .update(cx, |ws, window, cx| {
                            ws.focus_sidebar_filter(window, cx);
                            assert!(ws.sidebar_filter_focused(window, cx));
                            ws.open_tab_menu("inactive", Place::Sidebar, at, window, cx);
                            assert!(ws.surface.focus.is_focused(window));
                        })
                        .unwrap();
                    if escape {
                        cx.update_window(handle.into(), |_, window, cx| {
                            assert!(window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx));
                        })
                        .unwrap();
                    } else {
                        handle
                            .update(cx, |ws, window, cx| {
                                let press = MouseDownEvent {
                                    button: MouseButton::Left,
                                    position: point(px(550.), px(310.)),
                                    modifiers: Modifiers::default(),
                                    click_count: 1,
                                    first_mouse: false,
                                };
                                ws.press_elsewhere(&press, window, cx);
                            })
                            .unwrap();
                    }
                    handle
                        .update(cx, |ws, window, cx| {
                            assert!(!ws.tab_menu_has_keys());
                            assert_eq!(ws.sidebar_filter_focused(window, cx), escape);
                            assert_eq!(ws.surface.focus.is_focused(window), !escape);
                        })
                        .unwrap();
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn tab_menu_return_without_a_selection_does_nothing() {
        menu_fixture("tab_menu_return_without_a_selection_does_nothing", |ws, window, cx| {
            ws.tab_menu_key(&Keystroke::parse("enter").unwrap(), false, window, cx);
            let m = ws.tab_menu.as_ref().unwrap();
            assert_eq!(m.selected, None);
            assert!(!m.reveal.closing && !m.confirming);
            assert!(ws.palette.is_none());
        });
    }

    #[::core::prelude::v1::test]
    fn removed_tab_menu_takes_keys_through_redraw_until_dismissed() {
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "removed_tab_menu_takes_keys_through_redraw_until_dismissed",
            |handle, cx| {
                for (highlight, dismiss) in [(true, "enter"), (false, "enter"), (true, "escape")] {
                    let blink = handle
                        .update(cx, |ws, window, cx| {
                            use crate::workspace::tests::{focused_pane_view, install_test_switch};
                            let remaining = focused_pane_view("com.superlogical.terminal.shell");
                            let mut view = remaining.clone();
                            view["windows"].as_array_mut().unwrap().push(serde_json::json!({"window_id": "inactive"}));
                            assert!(install_test_switch(ws, "session", view, cx));
                            ws.open_tab_menu("inactive", Place::Sidebar, point(px(50.), px(55.)), window, cx);
                            if highlight {
                                ws.tab_menu_key(&Keystroke::parse("down").unwrap(), false, window, cx);
                                assert_eq!(ws.tab_menu.as_ref().unwrap().selected, Some(Item::Rename));
                            }
                            ws.on_view(remaining);
                            ws.assert_tab_menu_state(highlight.then_some(Item::Rename), false, false);
                            ws.surface.cursor_blink_gen
                        })
                        .unwrap();
                    cx.update_window(handle.into(), |_, window, cx| {
                        window.draw(cx).clear(cx);
                        for key in ["down", "x", dismiss] {
                            assert!(window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx));
                        }
                    })
                    .unwrap();
                    handle
                        .update(cx, |ws, _, _| {
                            assert_eq!(ws.surface.cursor_blink_gen, blink, "no key reached the pane");
                            assert!(!ws.tab_menu_has_keys());
                            assert!(ws.palette.is_none());
                        })
                        .unwrap();
                    cx.update_window(handle.into(), |_, window, cx| {
                        assert!(window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx));
                    })
                    .unwrap();
                    handle
                        .update(cx, |ws, _, _| {
                            assert_ne!(ws.surface.cursor_blink_gen, blink, "the next press reaches the pane");
                        })
                        .unwrap();
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn close_others_confirmation_keeps_the_original_targets() {
        menu_fixture("close_others_confirmation_keeps_the_original_targets", |ws, window, cx| {
            ws.run_tab_action("session".into(), "inactive".into(), Item::CloseOthers, window, cx);
            assert_eq!(ws.tab_menu.as_ref().unwrap().close_targets.as_ref().unwrap().1, ["active"]);
            ws.on_view(serde_json::json!({
                "session_id": "session", "revision": 2, "active_window_id": "active",
                "windows": [{"window_id": "active"}, {"window_id": "inactive"}, {"window_id": "new"}]
            }));
            assert_eq!(ws.tab_menu.as_ref().unwrap().close_targets.as_ref().unwrap().1, ["active"]);
            let rows = ws.tab_menu_rows().unwrap();
            assert!(matches!(rows.labels, Labels::Tab { others: 1, .. }));
            assert_eq!(tab_row(Place::Sidebar, Item::CloseOthers, false, true, 1).label, "Close 1 Other Tab?");
            assert!(enabled(&rows.items, Item::CloseOthers));
            ws.on_view(serde_json::json!({
                "session_id": "session", "revision": 3, "active_window_id": "new",
                "windows": [{"window_id": "inactive"}, {"window_id": "new"}]
            }));
            let rows = ws.tab_menu_rows().unwrap();
            assert!(matches!(rows.labels, Labels::Tab { others: 0, .. }));
            assert!(!enabled(&rows.items, Item::CloseOthers));
        });
    }

    #[::core::prelude::v1::test]
    fn close_others_first_pointer_frame_keeps_the_danger_foreground() {
        use crate::{
            marks::test_scene::SceneProbe,
            workspace::tests::{test_workspace_child, test_workspace_root},
        };
        let name = "close_others_first_pointer_frame_keeps_the_danger_foreground";
        if !test_workspace_child(module_path!(), name, |_, _| {}) {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let probe = SceneProbe::default();
        let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
        let mut app = probe.app_with_text_system(platform.text_system());
        let handle = app
            .open_window(size(px(900.), px(600.)), |window, cx| {
                gpui_kit::init(cx);
                cx.new(|cx| test_workspace_root(rt.handle(), window, cx))
            })
            .unwrap();
        let danger = handle
            .update(&mut app, |ws, window, cx| {
                fixture_tabs(ws, cx);
                let binding = ws.settings.shortcuts.iter_mut().find(|e| e.id == "client.tab.close_others").unwrap();
                binding.custom_keys = Some(vec!["Ctrl+Alt+F9".into()]);
                ws.keys = crate::keybind::Keymap::new(&ws.settings.shortcuts);
                ws.open_tab_menu("inactive", Place::Sidebar, point(px(50.), px(55.)), window, cx);
                for key in ["up", "up", "enter"] {
                    ws.tab_menu_key(&Keystroke::parse(key).unwrap(), false, window, cx);
                }
                assert!(ws.tab_menu.as_ref().unwrap().confirming);
                ws.interface_theme().danger
            })
            .unwrap();
        app.update_window(handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let row = window
                .painted_quads()
                .into_iter()
                .find(|q| {
                    q.background.as_solid() == Some(color(danger))
                        && q.bounds.size.height == px(ROW_H).scale(window.scale_factor())
                })
                .unwrap()
                .bounds;
            let position = row.center().map(|p| px(p.0 / window.scale_factor()));
            window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, ..Default::default() }), cx);
            window.draw(cx).clear(cx);
            let scene = probe.capture(window);
            let ink = Theme::on_color(danger);
            assert!(scene.quads.iter().any(|q| q.bounds == row && q.background.as_solid() == Some(color(danger))));
            let glyphs: Vec<_> = scene.glyphs.iter().filter(|g| row.contains(&g.bounds.center())).collect();
            assert!(glyphs.len() >= 18, "expected the icon, confirmation and shortcut");
            assert!(glyphs.iter().all(|g| g.color == ink), "the first hover frame must use the selected foreground");
        })
        .unwrap();
    }

    #[::core::prelude::v1::test]
    fn held_return_does_not_confirm_closing_tabs_or_a_session() {
        menu_fixture("held_return_does_not_confirm_closing_tabs_or_a_session", |ws, window, cx| {
            let up = Keystroke::parse("up").unwrap();
            let enter = Keystroke::parse("enter").unwrap();
            for close in [Item::CloseOthers, Item::CloseSession] {
                ws.tab_menu_key(&up, false, window, cx);
                if close == Item::CloseOthers {
                    ws.tab_menu_key(&up, true, window, cx);
                }
                assert_eq!(ws.tab_menu.as_ref().unwrap().selected, Some(close));
                ws.tab_menu_key(&enter, false, window, cx);
                assert!(ws.tab_menu.as_ref().unwrap().confirming);
                for _ in 0..3 {
                    ws.tab_menu_key(&enter, true, window, cx);
                    assert!(ws.tab_menu_has_keys());
                }
                ws.tab_menu_key(&enter, false, window, cx);
                assert!(!ws.tab_menu_has_keys(), "a separate press confirms the action");
                if close == Item::CloseOthers {
                    ws.on_view(
                        serde_json::json!({"session_id": "session", "active_window_id": "active", "windows": []}),
                    );
                    ws.open_session_menu("session", point(px(50.), px(55.)), window, cx);
                }
            }
        });
    }

    /// A tab other than the one in front carries the Mac's rows in its
    /// order: the name, then muting and marking, then moving, then closing.
    const ANOTHER_TAB: [Item; 10] = [
        Item::Rename,
        Item::Mute,
        Item::Unread,
        Item::MoveLeft,
        Item::MoveRight,
        Item::MoveToNewWindow,
        Item::Float,
        Item::MoveIntoCurrent,
        Item::CloseOthers,
        Item::Close,
    ];

    /// Every row of a session's menu, in the Mac's order.
    const SESSION: [Item; 5] =
        [Item::NewTab, Item::RenameSession, Item::MoveSessionUp, Item::MoveSessionDown, Item::CloseSession];

    /// The tab in front has nothing to move into itself, so it has no such
    /// row, as on the Mac.
    const CURRENT_TAB: [Item; 9] = [
        Item::Rename,
        Item::Mute,
        Item::Unread,
        Item::MoveLeft,
        Item::MoveRight,
        Item::MoveToNewWindow,
        Item::Float,
        Item::CloseOthers,
        Item::Close,
    ];

    #[::core::prelude::v1::test]
    fn a_tabs_menu_is_in_the_macs_order() {
        for (index, count, into_current, expected) in [
            (1, 3, true, ANOTHER_TAB.as_slice()),
            (0, 1, false, CURRENT_TAB.as_slice()),
            (0, 3, true, ANOTHER_TAB.as_slice()),
        ] {
            assert_eq!(
                order(items(index, count, false, into_current, count > 1, count > 1)),
                expected,
                "{index} of {count}"
            );
        }
        let separators = items(1, 3, false, true, true, true).into_iter().filter(Option::is_none).count();
        assert_eq!(separators, 3, "one between each group");
    }

    #[::core::prelude::v1::test]
    fn the_sidebar_says_up_and_down_and_the_toolbar_left_and_right() {
        let label = |place, item| tab_row(place, item, false, false, 1).label;
        assert_eq!(label(Place::Sidebar, Item::MoveLeft), "Move Tab Up");
        assert_eq!(label(Place::Sidebar, Item::MoveRight), "Move Tab Down");
        assert_eq!(label(Place::Toolbar, Item::MoveLeft), "Move Tab Left");
        assert_eq!(label(Place::Toolbar, Item::MoveRight), "Move Tab Right");
        for item in ANOTHER_TAB.into_iter().filter(|i| !matches!(i, Item::MoveLeft | Item::MoveRight)) {
            assert_eq!(label(Place::Sidebar, item), label(Place::Toolbar, item), "{item:?} is named the same");
        }
    }

    #[::core::prelude::v1::test]
    fn every_row_says_what_it_does_with_an_icon() {
        let icon = |place, item, muted| tab_row(place, item, muted, false, 1).icon;
        assert_eq!(icon(Place::Sidebar, Item::Rename, false), IconName::Pencil);
        assert_eq!(icon(Place::Sidebar, Item::MoveIntoCurrent, false), IconName::SquareSplitHorizontal);
        assert_eq!(icon(Place::Sidebar, Item::Mute, false), IconName::VolumeOff);
        assert_eq!(icon(Place::Sidebar, Item::Mute, true), IconName::Bell, "its row unmutes, so it rings");
        assert_eq!(icon(Place::Toolbar, Item::Close, false), IconName::X);
        let session = |item| session_row(item, false).icon;
        assert_eq!(session(Item::NewTab), IconName::Plus);
        assert_eq!(session(Item::RenameSession), IconName::Pencil);
        assert_eq!(session(Item::MoveSessionUp), IconName::SquareArrowUp);
        assert_eq!(session(Item::MoveSessionDown), IconName::SquareArrowDown);
        assert_eq!(session(Item::CloseSession), IconName::X);
        let label = |item| session_row(item, false).label;
        assert_eq!(label(Item::NewTab), "New Tab in Session");
        assert_eq!(label(Item::MoveSessionUp), "Move Session Up");
        assert_eq!(label(Item::MoveSessionDown), "Move Session Down");
    }

    /// The asset source bundles only the icons `icons.rs` lists, so a name
    /// outside that list draws nothing at all.
    fn bundled(name: IconName) {
        use gpui_kit::AssetSource;
        assert!(crate::icons::AppIcons.load(&name.path()).unwrap().is_some(), "{name:?} is not bundled");
    }

    #[::core::prelude::v1::test]
    fn every_menu_row_icon_is_bundled() {
        for item in ANOTHER_TAB.into_iter().chain(CURRENT_TAB).chain([Item::Read]) {
            for muted in [false, true] {
                bundled(tab_row(Place::Sidebar, item, muted, true, 1).icon);
            }
        }
        for item in SESSION {
            bundled(session_row(item, false).icon);
        }
    }

    #[::core::prelude::v1::test]
    fn only_the_shown_sessions_menu_carries_keys() {
        let keys = crate::keybind::Keymap::default();
        assert_eq!(tab_hint(true, Item::Unread, &keys).as_deref(), Some("Ctrl+Alt+Shift+U"));
        assert_eq!(tab_hint(true, Item::MoveIntoCurrent, &keys), None, "no key names a tab");
        for item in ANOTHER_TAB {
            assert_eq!(tab_hint(false, item, &keys), None, "{item:?} in another session");
        }
    }

    #[::core::prelude::v1::test]
    fn moves_are_offered_only_where_the_tab_can_go() {
        let enabled =
            |i, n| -> Vec<(Item, bool)> { items(i, n, false, true, n > 1, n > 1).into_iter().flatten().collect() };
        assert_eq!(
            enabled(0, 1),
            [
                (Item::Rename, true),
                (Item::Mute, true),
                (Item::Unread, true),
                (Item::MoveLeft, false),
                (Item::MoveRight, false),
                (Item::MoveToNewWindow, false),
                (Item::Float, false),
                (Item::MoveIntoCurrent, true),
                (Item::CloseOthers, false),
                (Item::Close, true),
            ]
        );
        let middle = enabled(1, 3);
        assert!(middle.contains(&(Item::MoveLeft, true)) && middle.contains(&(Item::MoveRight, true)));
        assert!(middle.contains(&(Item::MoveToNewWindow, true)));
        assert!(enabled(2, 3).contains(&(Item::MoveRight, false)));
        assert!(items(0, 3, false, true, false, true).contains(&Some((Item::MoveToNewWindow, false))));
        assert!(items(0, 3, false, true, true, false).contains(&Some((Item::Float, false))));
    }

    /// The third row reads Mark as Read on a tab with a done or unread mark,
    /// and choosing it clears the mark; an idle tab keeps Mark as Unread.
    #[::core::prelude::v1::test]
    fn the_mark_row_reads_mark_as_read_on_a_marked_tab() {
        let item = |marked| {
            items(0, 1, marked, false, false, false)
                .into_iter()
                .flatten()
                .find(|(i, _)| matches!(i, Item::Unread | Item::Read))
        };
        assert_eq!(item(false), Some((Item::Unread, true)));
        assert_eq!(item(true), Some((Item::Read, true)), "toggles, so it stays available");
        assert_eq!(tab_row(Place::Toolbar, Item::Read, false, false, 1).label, "Mark as Read");
        assert_eq!(tab_row(Place::Toolbar, Item::Unread, false, false, 1).label, "Mark as Unread");
        let other =
            |marked| other_items(marked).into_iter().flatten().find(|(i, _)| matches!(i, Item::Unread | Item::Read));
        assert_eq!(other(false), Some((Item::Unread, true)));
        assert_eq!(other(true), Some((Item::Read, true)));
    }

    #[::core::prelude::v1::test]
    fn the_key_names_both_read_and_unread_rows() {
        let keys = crate::keybind::Keymap::default();
        let unread = tab_hint(true, Item::Unread, &keys);
        assert_eq!(unread, tab_hint(true, Item::Read, &keys), "the same key toggles both ways");
        assert_eq!(unread.as_deref(), Some("Ctrl+Alt+Shift+U"));
    }

    #[::core::prelude::v1::test]
    fn transferring_a_tab_uses_the_negotiated_revision_and_exact_target() {
        let view = serde_json::json!({
            "session_id": "shown",
            "active_window_id": "tab-a",
            "windows": [{"window_id": "tab-a"}, {"window_id": "tab-b"}],
        });
        let view = SessionView::of(&view);
        let transfer = |revision, tab| transfer_tab(revision, "shown", view, tab);
        assert_eq!(transfer(None, None), Err(TabMoveUnavailable::Disconnected));
        for revision in [9, 19, 21] {
            assert_eq!(transfer(Some(revision), None), Err(TabMoveUnavailable::RequiresRevision));
            assert_eq!(transfer(Some(revision), Some("tab-b")), Err(TabMoveUnavailable::RequiresRevision));
        }
        assert_eq!(transfer(Some(22), None), Err(TabMoveUnavailable::NoTab));
        assert_eq!(transfer(Some(22), Some("tab-a")), Ok("tab-a"));
        assert_eq!(transfer(Some(24), Some("tab-b")), Ok("tab-b"));
        assert_eq!(transfer(Some(24), Some("gone")), Err(TabMoveUnavailable::NoTab));
        assert_eq!(transfer_tab(Some(24), "other", view, Some("tab-b")), Err(TabMoveUnavailable::NoTab));
    }

    #[::core::prelude::v1::test]
    fn a_sole_tab_or_a_stale_or_missing_active_tab_cannot_move() {
        let view = serde_json::json!({
            "session_id": "shown",
            "active_window_id": "only-tab",
            "windows": [{"window_id": "only-tab"}],
        });
        let transfer = |view, tab| transfer_tab(Some(22), "shown", SessionView::of(view), tab);
        assert_eq!(transfer(&view, Some("only-tab")), Err(TabMoveUnavailable::OnlyTab));
        assert_eq!(
            transfer_tab(Some(22), "shown", SessionView::of(&view), Some("only-tab")),
            Err(TabMoveUnavailable::OnlyTab)
        );
        let mut stale = view.clone();
        stale["windows"].as_array_mut().unwrap().push(serde_json::json!({"window_id": "second-tab"}));
        stale["active_window_id"] = serde_json::json!("gone");
        assert_eq!(transfer(&stale, Some("gone")), Err(TabMoveUnavailable::NoTab));
        assert_eq!(transfer_tab(Some(22), "shown", SessionView::of(&stale), Some("only-tab")), Ok("only-tab"));
        assert_eq!(
            transfer(&serde_json::json!({"session_id": "shown", "windows": []}), None),
            Err(TabMoveUnavailable::NoTab)
        );
    }

    #[::core::prelude::v1::test]
    fn other_session_menu_targets_its_session_and_tab() {
        assert_eq!(
            other_items(false).into_iter().flatten().map(|(i, _)| i).collect::<Vec<_>>(),
            [Item::Go, Item::Mute, Item::Unread, Item::Close]
        );
        let view = serde_json::json!({"session_id": "other", "windows": [{"window_id": "tab-b"}]});
        for item in [Item::Go, Item::Mute, Item::Unread, Item::Read] {
            assert_eq!(
                OtherTarget::checked("other".into(), "tab-b".into(), item, &view),
                Some(OtherTarget { session: "other".into(), window: "tab-b".into(), item })
            );
            assert_eq!(OtherTarget::checked("shown".into(), "tab-b".into(), item, &view), None);
            assert_eq!(OtherTarget::checked("other".into(), "gone".into(), item, &view), None);
        }
    }

    /// The Mac's session menu: a new tab and a new name, the two moves, close.
    #[::core::prelude::v1::test]
    fn a_session_rows_menu_is_in_the_macs_order() {
        for at in [None, Some(0), Some(1), Some(2)] {
            assert_eq!(
                order(session_items(true, at, 3)),
                [Item::NewTab, Item::RenameSession, Item::MoveSessionUp, Item::MoveSessionDown, Item::CloseSession],
                "{at:?} of 3"
            );
        }
        let separators = session_items(true, Some(1), 3).into_iter().filter(Option::is_none).count();
        assert_eq!(separators, 2, "one after the names, one before closing");
    }

    #[::core::prelude::v1::test]
    fn a_session_rows_menu_acts_on_that_session() {
        let step = |item| session_step("other", item, false, true, true);
        assert_eq!(step(Item::NewTab), Some(SessionStep::NewTab("other".into())));
        assert_eq!(step(Item::RenameSession), Some(SessionStep::Rename("other".into())));
        assert_eq!(step(Item::MoveSessionUp), Some(SessionStep::Move("other".into(), false)));
        assert_eq!(step(Item::MoveSessionDown), Some(SessionStep::Move("other".into(), true)));
        assert_eq!(step(Item::Close), None, "a tab's item on a session's menu");
        // A listed host's rows are read-only here, so nothing acts on them
        // but a new tab.
        for item in [Item::RenameSession, Item::MoveSessionUp, Item::MoveSessionDown, Item::CloseSession] {
            assert_eq!(session_step("other", item, false, true, false), None, "{item:?}");
        }
        assert_eq!(session_step("other", Item::NewTab, false, true, false), Some(SessionStep::NewTab("other".into())));
    }

    #[::core::prelude::v1::test]
    fn moves_are_offered_only_where_the_session_can_go() {
        let moves = |movable, at: Option<usize>, count| -> Vec<(Item, bool)> {
            session_items(movable, at, count)
                .into_iter()
                .flatten()
                .filter(|(i, _)| matches!(i, Item::MoveSessionUp | Item::MoveSessionDown))
                .collect()
        };
        assert_eq!(moves(true, Some(0), 3), [(Item::MoveSessionUp, false), (Item::MoveSessionDown, true)]);
        assert_eq!(moves(true, Some(1), 3), [(Item::MoveSessionUp, true), (Item::MoveSessionDown, true)]);
        assert_eq!(moves(true, Some(2), 3), [(Item::MoveSessionUp, true), (Item::MoveSessionDown, false)]);
        assert_eq!(moves(true, Some(0), 1), [(Item::MoveSessionUp, false), (Item::MoveSessionDown, false)]);
        assert_eq!(moves(true, None, 3), [(Item::MoveSessionUp, false), (Item::MoveSessionDown, false)]);
        assert_eq!(moves(false, Some(1), 3), [(Item::MoveSessionUp, false), (Item::MoveSessionDown, false)]);
    }

    #[::core::prelude::v1::test]
    fn a_session_on_another_host_offers_only_a_new_tab() {
        let enabled: Vec<(Item, bool)> = session_items(false, Some(1), 3).into_iter().flatten().collect();
        assert_eq!(
            enabled,
            [
                (Item::NewTab, true),
                (Item::RenameSession, false),
                (Item::MoveSessionUp, false),
                (Item::MoveSessionDown, false),
                (Item::CloseSession, false),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn closing_a_session_from_its_menu_asks_only_when_needed() {
        let step = |confirming, tabs| {
            let ask = crate::closing::needs_session_confirmation(tabs);
            session_step("other", Item::CloseSession, confirming, ask, true)
        };
        assert_eq!(step(false, Some(3)), Some(SessionStep::Close("other".into())));
        assert_eq!(step(false, Some(0)), Some(SessionStep::Ask));
        assert_eq!(step(true, Some(0)), Some(SessionStep::Close("other".into())));
        assert_eq!(step(false, None), Some(SessionStep::Ask), "an unknown session may already be empty");
        assert_eq!(session_row(Item::CloseSession, true).label, "Discard Held Panes & Close?");
    }

    #[::core::prelude::v1::test]
    fn a_menu_is_as_wide_as_its_widest_row_and_keeps_its_shortcut() {
        // A stand-in shaper, 0.6 of the size per character, so widths can be checked by hand.
        let mut shape = |text: &str, size: f32| text.chars().count() as f32 * 0.6 * size;
        let viewport = size(px(1200.0), px(800.0));
        let mut unread = tab_row(Place::Toolbar, Item::Unread, false, false, 1);
        unread.hint = Some("Ctrl+Alt+Shift+U".to_owned());
        let width = menu_width(&[unread.clone()], false, viewport, &mut shape);
        assert!(width > WIDTH, "the shortcut widens the card past the minimum");
        assert!(width >= row_width(&unread, &mut shape), "neither the label nor the shortcut is cut off");
        let short = [RowText { label: "Close Tab".to_owned(), icon: IconName::X, hint: None, reason: None }];
        assert_eq!(menu_width(&short, false, viewport, &mut shape), WIDTH);
    }

    #[::core::prelude::v1::test]
    fn the_menu_stays_inside_the_window() {
        let vp = size(px(800.0), px(600.0));
        let menu = size(px(WIDTH), px(160.0));
        assert_eq!(menu_origin(point(px(100.0), px(40.0)), menu, vp), point(px(100.0), px(40.0)));
        let corner = menu_origin(point(px(790.0), px(590.0)), menu, vp);
        assert_eq!(corner, point(px(800.0 - WIDTH - EDGE), px(590.0 - 160.0)));
        // From a tab along the bottom, it opens upward and stays clear of the pointer.
        let up = menu_origin(point(px(100.0), px(580.0)), menu, vp);
        assert_eq!(up.y + menu.height, px(580.0));
    }
}
