//! The menu a right click on a tab pill, or on a session's row in the
//! sidebar or the session picker, opens at the pointer.

use std::time::Instant;

use gpui_kit::{assets::IconName, prelude::*, *};
use rex_core::{session, view::SessionView};

use crate::{
    commands::{MOVE_TAB_TO_SESSION, RESTORE_TAB_WINDOW, SHOW_TAB_WINDOW},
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
    /// Close Session was chosen once and asks to be chosen again.
    confirming: bool,
    selected: Option<Item>,
    hovered: Option<Item>,
    prior_focus: Option<FocusHandle>,
    /// The card's width, measured when the menu opens rather than on every
    /// frame.
    width: Option<f32>,
    move_reasons: [Option<&'static str>; 2],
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
    MoveToSession,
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
fn items(
    index: usize,
    count: usize,
    marked: bool,
    into_current: bool,
    to_new_window: bool,
    to_session: bool,
    can_float: bool,
) -> Items {
    let mut list = vec![
        Some((Item::Rename, true)),
        None,
        Some((Item::Mute, true)),
        Some((if marked { Item::Read } else { Item::Unread }, true)),
        None,
        Some((Item::MoveLeft, index > 0)),
        Some((Item::MoveRight, index + 1 < count)),
        Some((Item::MoveToNewWindow, to_new_window)),
        Some((Item::MoveToSession, to_session)),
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
        muted: bool,
        move_reasons: [Option<&'static str>; 2],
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
fn tab_row(place: Place, item: Item, muted: bool) -> RowText {
    let (up, down) = place.moves();
    let (label, icon) = match item {
        Item::Go => ("Go to Tab".to_owned(), IconName::AppWindow),
        Item::Rename => ("Rename Tab…".to_owned(), IconName::Pencil),
        Item::MoveLeft => (up.to_owned(), IconName::SquareArrowUp),
        Item::MoveRight => (down.to_owned(), IconName::SquareArrowDown),
        Item::MoveToNewWindow => ("Move Tab to New Window".to_owned(), IconName::ExternalLink),
        Item::MoveToSession => (MOVE_TAB_TO_SESSION.to_owned(), IconName::Move),
        Item::ShowInOwnWindow => (SHOW_TAB_WINDOW.to_owned(), IconName::AppWindow),
        Item::RestoreToThisWindow => (RESTORE_TAB_WINDOW.to_owned(), IconName::ArrowLeft),
        Item::Float => ("Float Tab".to_owned(), IconName::Layers2),
        Item::MoveIntoCurrent => ("Move into Current Tab".to_owned(), IconName::SquareSplitHorizontal),
        Item::Mute if muted => ("Unmute Tab".to_owned(), IconName::Bell),
        Item::Mute => ("Mute Tab".to_owned(), IconName::VolumeOff),
        Item::Unread => ("Mark as Unread".to_owned(), IconName::Mail),
        Item::Read => ("Mark as Read".to_owned(), IconName::Check),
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
        | Item::MoveToSession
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
    Ok(tab)
}

impl Workspace {
    /// Checks an exact tab when given, or the active tab when not.
    pub(crate) fn tab_for_session_move(&self, tab: Option<&str>) -> Result<&str, TabMoveUnavailable> {
        if self.tab_move_pending() {
            return Err(TabMoveUnavailable::MovePending);
        }
        self.tab_for_transfer(tab)
    }

    pub(crate) fn tab_for_new_window(&self, tab: Option<&str>) -> Result<&str, TabMoveUnavailable> {
        self.tab_for_session_move(tab).and_then(|tab| self.with_other_tabs(tab))
    }

    pub(crate) fn with_other_tabs<'a>(&self, tab: &'a str) -> Result<&'a str, TabMoveUnavailable> {
        (self.snapshot().windows().nth(1).is_some()).then_some(tab).ok_or(TabMoveUnavailable::OnlyTab)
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
            selected: None,
            hovered: None,
            prior_focus,
            width: None,
            move_reasons: [None; 2],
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
            if matches!(
                item,
                Item::MoveToNewWindow
                    | Item::MoveToSession
                    | Item::ShowInOwnWindow
                    | Item::RestoreToThisWindow
                    | Item::Float
            ) {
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
        self.close_tab_menu_restoring_focus(cx);
        // A row of the Activity list closes it when the action it runs
        // navigates or opens something over it.
        if from_activity && matches!(item, Item::Go | Item::Rename | Item::MoveIntoCurrent | Item::MoveToSession) {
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
            Item::MoveToSession => self.open_tab_session_picker(Some(&id), window, cx),
            Item::ShowInOwnWindow => self.command(Command::ShowTabWindow(Some(id)), cx),
            Item::RestoreToThisWindow => self.command(Command::RestoreTabWindow(Some(id)), cx),
            Item::Float => self.command(Command::FloatTab(Some(id)), cx),
            Item::MoveIntoCurrent => self.command(Command::MoveIntoCurrentTab(id), cx),
            Item::CloseOthers => {
                let Some(connection) = self.close_connection() else { return };
                let keep = crate::closing::CloseOthers { tab: id, pane: None };
                let Some(targets) =
                    keep.targets(self.snapshot()).map(|targets| targets.into_iter().map(str::to_owned).collect())
                else {
                    return;
                };
                self.queue_close_others(keep, targets, &session, connection);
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
            return tabs.iter().any(|t| t.id == id).then(|| MenuRows {
                items: other_items(marked),
                labels: Labels::Tab {
                    other,
                    muted,
                    move_reasons: [None; 2],
                    float_reason: None,
                    presentation: TabPresentation::default(),
                },
            });
        }
        let view = self.snapshot();
        let ids: Vec<_> = view.windows().filter_map(|w| w.id()).collect();
        let index = ids.iter().position(|&w| w == id)?;
        let move_reasons = [
            self.tab_for_new_window(Some(id)).err().map(TabMoveUnavailable::message),
            self.tab_session_picker_target(Some(id)).err().map(|why| why.message()),
        ];
        let float_reason = self.can_float_tab(Some(id)).err();
        // A tab can only hand its panes to a different tab in front.
        let into_current = self.main_tab_id().is_some_and(|w| w != id);
        let presentation = TabPresentation {
            show_reason: self.tab_to_show_in_window(Some(id)).err(),
            can_restore: self.tab_window_to_restore(Some(id)).is_some(),
        };
        let mut rows = items(
            index,
            ids.len(),
            marked,
            into_current,
            move_reasons[0].is_none(),
            move_reasons[1].is_none(),
            float_reason.is_none(),
        );
        let before_float = rows.iter().position(|row| matches!(row, Some((Item::Float, _)))).unwrap();
        rows.splice(before_float..before_float, presentation.rows());
        Some(MenuRows { items: rows, labels: Labels::Tab { other, muted, move_reasons, float_reason, presentation } })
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
            Labels::Tab { move_reasons, float_reason, presentation, .. } => {
                if m.move_reasons != move_reasons || m.float_reason != float_reason || m.presentation != presentation {
                    m.move_reasons = move_reasons;
                    m.float_reason = float_reason;
                    m.presentation = presentation;
                    m.width = None;
                }
                None
            }
            Labels::Session { ask } => {
                m.confirming &= ask;
                m.confirming.then_some(Item::CloseSession)
            }
        };
        let (place, confirming, keys) = (m.place, m.confirming, &self.keys);
        let row = |item: Item| match labels {
            Labels::Tab { other, muted, move_reasons, float_reason, presentation } => {
                let mut text = tab_row(place, item, muted);
                let reason = match item {
                    Item::MoveToNewWindow => move_reasons[0],
                    Item::MoveToSession => move_reasons[1],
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
            confirmation,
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
            let has_reason = [Item::MoveToNewWindow, Item::MoveToSession, Item::Float, Item::ShowInOwnWindow]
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
            Item::MoveToSession => crate::bounds::watching(row, "tab-menu-move-to-session"),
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
mod tests;
