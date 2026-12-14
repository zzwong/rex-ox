//! The command palette: one floating list that filters as you type. Rows
//! with a chevron open another list in the same card, such as the sessions,
//! the themes or a directory browser. Escape, or Backspace in an empty
//! field, goes back to the list underneath.

use std::{rc::Rc, sync::Arc, time::Instant};

use gpui_kit::{
    component::input::{InputEvent, InputState},
    prelude::*,
    *,
};
use rex_core::{
    prompt::{Answer, Prompt},
    session,
};
use serde_json::{Value, json};

use crate::{
    closing::{CloseOthers, UndoableClose},
    commands::{UNDO_CLOSE_DISCONNECTED, asks_first, opens_list},
    dirs::{self, Purpose, RecentPaths, Step},
    fuzzy::Match,
    icons::IconName,
    motion::{Feel, Spring},
    rename::{RenameScope, RestoreBinding, SessionName, Target},
    settings::{ActivityKind, ActivityRule, Settings, SoundChoice, ToolbarLayout},
    switcher::{Entry as PickerEntry, PickerLabels, PickerSpeech, PickerSurface, SelectionKey},
    tab_menu::TabMoveUnavailable,
    workspace::{Command, ShownCommandTarget, Workspace},
};

mod browse_effects;
mod captions;
mod layout;
mod model;
mod presentation;
mod rows;

use captions::{confirm_title, shortcut_id};
use layout::card_top_for;
pub use layout::card_width;
pub use model::{Asking, Browse, Mode};
use model::{Field, Finished, HostSave, Line, Role, SessionStep, StepModel, key_role, ticked};
#[allow(unused_imports, reason = "Preserve the palette paths for these row providers.")]
pub use rows::{anything, sessions, themes};
use rows::{key_rows, mode_items, refresh_status_tails, rename_rows, setting_step, status_rows, status_sound_rows};

const ROW_H: f32 = 28.0;
/// A row with a second line under its title, such as a host's address.
const SUB_ROW_H: f32 = 40.0;
/// The most rows the list shows, however tall the window is.
const VISIBLE: usize = 15;
/// The card's width in a roomy window.
const WIDTH: f32 = 360.0;
/// Space kept between the card and the window's edges.
const EDGE: f32 = 16.0;
/// Space around the query field inside the card.
const CARD_PAD: f32 = 6.0;
const FIELD_H: f32 = 30.0;
/// Between the field and the first row.
const FIELD_GAP: f32 = 10.0;
/// Below the last row, above the footer's rule.
const LIST_PAD: f32 = 6.0;
/// The key hints along the card's foot, with the rule above them.
const FOOTER_H: f32 = 34.0;
/// A heading over the rows, such as Go to.
const SECTION_H: f32 = 28.0;
/// Where the card's top sits in a roomy window.
const TOP: f32 = 72.0;
/// Space kept below the card in a roomy window.
const BOTTOM_GAP: f32 = 16.0;
/// How far a list slides in from as it opens over another, or comes back.
const SLIDE: f32 = 28.0;
const ADD_HOST_PLACEHOLDER: &str = "ssh://me@host, https://host, /sock";

#[derive(Clone, Debug, PartialEq)]
pub enum CloseConfirmation {
    Ordinary(Command),
    Presenter { scope: ShownCommandTarget, others: Option<(CloseOthers, Vec<String>)> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Run(Command),
    RestoreLent(crate::float_shelf::Tab, crate::float_shelf::Lent),
    SetTabLayout(ToolbarLayout),
    OpenStep(Mode),
    Switch(String),
    PickSession(SelectionKey),
    AddHost(String),
    ChooseTailnetPeer {
        input: EntityId,
        request: u64,
        id: String,
    },
    /// A tab of the current session.
    Tab(String),
    /// An action the server's keymap knows by name, with its arguments: an
    /// `init.lua` action, or a mode change.
    Script(String, Option<serde_json::Value>),
    /// Move a pane into a tab: the block, then the window.
    MoveToTab(String, String),
    /// A pane of the current session.
    Pane(String),
    /// A tab or pane of any session: the session, then which.
    Go(String, crate::anything::Aim),
    /// A session or tab from a sidebar snapshot, keyed by its host rather than its display name.
    GoObserved {
        host: String,
        session: String,
        tab: Option<String>,
    },
    Theme(String),
    FollowedTheme,
    /// Name the target this; empty brings back a pane or tab's own title.
    Rename(Target, String),
    RestoreSessionName(String, RestoreBinding),
    /// Run a command that asked first.
    Confirmed(Box<CloseConfirmation>),
    RestartServer(crate::server_restart::Target),
    /// A row of an upload or download's step.
    Transfer(crate::workspace::file_transfer::Choice),
    /// Back to the list underneath.
    Back,
    Dir(Step),
    /// Answer the question on screen.
    Answer(Answer),
    /// Tick or untick a choice of a question that takes several.
    Tick(usize),
    /// Forward a host and port on the server's machine.
    Forward(String, u16),
    ForwardHint(crate::forward::Stamp, crate::forward::Listener),
    RefreshForwardHints(EntityId),
    /// Stop the forward through this tunnel block.
    StopForward(String),
    /// Remove one of an action's keys.
    ClearShortcut(String, String),
    EditStatus(ActivityKind, StatusEdit),
    OpenStatusSound(ActivityKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusEdit {
    Enabled,
    Tabs,
    Notifications,
    DockBadge,
    PlaySound,
    Sound(SoundChoice),
}

impl StatusEdit {
    fn apply(self, rule: &mut ActivityRule) {
        match self {
            Self::Enabled => rule.enabled = !rule.enabled,
            Self::Tabs => rule.tabs = !rule.tabs,
            Self::Notifications => rule.notifications = !rule.notifications,
            Self::DockBadge => rule.dock_badge = !rule.dock_badge,
            Self::PlaySound => rule.play_sound = !rule.play_sound,
            Self::Sound(sound) => rule.sound = sound,
        }
    }
}

pub(crate) enum PendingAction {
    Run(Action),
    Path { identity: Arc<()>, step: Step, choice: Option<u64> },
}

impl Action {
    pub(crate) fn shortcut_command(&self) -> Option<&Command> {
        match self {
            Self::Run(cmd) => Some(cmd),
            Self::SetTabLayout(_) => Some(&Command::ToggleToolbarLayout),
            _ => None,
        }
    }

    fn for_dispatch(self) -> Self {
        match self {
            // A queued picker can outlive the card that requested it. It must
            // never fall through to the setting's no-argument invocation.
            Self::Run(Command::Setting(name, None))
                if crate::setting_actions::find(name).is_some_and(|decl| decl.cycles()) =>
            {
                Self::OpenStep(Mode::Setting(name))
            }
            _ => self,
        }
    }

    pub(crate) fn opens_step(&self) -> bool {
        matches!(self, Self::OpenStep(_) | Self::OpenStatusSound(_))
            || matches!(self, Self::Run(cmd) if opens_list(cmd))
    }
}

/// What sits at a row's left edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    None,
    Icon(IconName),
    Folder,
    /// The directory being listed, drawn as an open outline.
    Here,
    File,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    pub keywords: String,
    /// A second line under the title, such as a host's address.
    pub sub: Option<String>,
    pub detail: Option<String>,
    pub keys: Option<String>,
    /// Short text at the row's far end, such as a file's status.
    pub tail: Option<String>,
    pub glyph: Glyph,
    pub action: Action,
    /// The theme or session in use, checked at the row's end.
    pub current: bool,
    pub theme_swatch: Option<[u32; 8]>,
    /// What Go to Anything knows about the row, which it ranks and draws by.
    pub place: Option<Box<crate::anything::Place>>,
    /// The command list's group it is listed in.
    pub group: Group,
    /// The section heading for a row in a setting's step.
    pub heading: Option<&'static str>,
}

/// A group of the command list, which the Mac palette heads by name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Group {
    /// The sessions, tabs, hosts and window: the first group, with no
    /// heading over it at rest.
    #[default]
    Commands,
    Pane,
    /// Modes, appearance, settings and the app itself.
    Keys,
    /// Other sessions, found by typing.
    Sessions,
    /// Tabs and panes, found by typing.
    Tabs,
}

impl Item {
    pub fn new(title: &str, action: Action) -> Self {
        Self {
            title: title.to_owned(),
            keywords: String::new(),
            sub: None,
            detail: None,
            keys: None,
            tail: None,
            glyph: Glyph::None,
            action,
            current: false,
            theme_swatch: None,
            place: None,
            group: Group::default(),
            heading: None,
        }
    }
}

#[derive(Clone, Debug)]
enum ClosedLine {
    Heading(String),
    Row(String, f32),
    Picker(PickerEntry),
}

/// The card as it looked when the palette closed, kept only long enough to
/// fade it out.
#[derive(Clone, Debug)]
pub struct ClosedPalette {
    pub query: String,
    pub placeholder: SharedString,
    pub section: Option<SharedString>,
    chip: Option<SharedString>,
    lines: Vec<ClosedLine>,
    new_session_keys: Option<String>,
    list_height: f32,
    list_message: Option<SharedString>,
    show_footer: bool,
    pub selected: Option<usize>,
    /// The card's size when it closed, so its ghost fades where it stood.
    pub width: f32,
    pub top: f32,
}

pub struct Palette {
    step: StepModel,
    quick_switch: Option<QuickSwitch>,
    pub input: Entity<InputState>,
    shown: Vec<(usize, Match)>,
    /// What the card lists: `shown` with the headings between its groups.
    lines: Vec<Line>,
    placeholder: SharedString,
    pub browse: Option<Browse>,
    browse_hint: Option<&'static str>,
    pub prompt: Option<Asking>,
    prior_focus: Option<FocusHandle>,
    sessions: SessionStep,
    session_speech: PickerSpeech,
    host_save: HostSave,
    tailnet: crate::tailnet::TailnetList,
    tailnet_request: u64,
    tailnet_load: Option<crate::tailnet::TailnetRequest>,
    /// A key the shortcut step refused, shown under its list until the next try.
    key_error: Option<SharedString>,
    /// Forward Port's suggestions and running forwards.
    pub forward: Option<crate::forward::Picker>,
    /// Something the rows are built from may have changed since they were.
    pub stale: bool,
    /// The first line in view. It follows the selection when the keyboard
    /// moves it out of view, and the wheel; hovering leaves it alone.
    pub first: usize,
    /// The thumb shows while `first` moves, and `thumb_first` is the value
    /// it last showed for.
    thumb: crate::scrollbar_style::Reveal,
    thumb_first: usize,
    /// The rows a setting's step opened with ticked. Typing replaces the
    /// rows, so the tick is kept here rather than read off them.
    ticks: Vec<String>,
    /// The window this opened in. It sizes the card, and keeps the wheel and
    /// the keyboard agreeing on what "in view" means.
    viewport: Size<Pixels>,
    /// What the last frame showed, including a reason that can add a second line.
    availability: CommandAvailability,
    restore_name: Option<RestoreBinding>,
    rename_scope: RenameScope,
    opened: Instant,
    /// The list's sideways offset as it slides in over, or back from
    /// under, another.
    slide: Spring,
    /// Keyboard selection owns the list until the pointer actually moves.
    keyboard_pointer: Option<Point<Pixels>>,
    /// GPUI can reuse a row's click state after the page or action changes.
    pressed_row: Option<Rc<RenderedRow>>,
    /// Wheel movement short of a whole row, kept so slow trackpad scrolls
    /// eventually move the list.
    scroll_rest: f32,
    /// The settings the step reads, such as the unit a bare Character
    /// Spacing number takes.
    settings: Settings,
    _subscription: Subscription,
}

// Keep field access for callers that inspect the active mode.
impl std::ops::Deref for Palette {
    type Target = StepModel;

    fn deref(&self) -> &Self::Target {
        &self.step
    }
}

impl std::ops::DerefMut for Palette {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.step
    }
}

impl Palette {
    pub(crate) fn has_list_navigation(&self) -> bool {
        self.shown.len() > 1
    }

    pub fn new(
        mode: Mode,
        items: Vec<Item>,
        typed_only: usize,
        placeholder: SharedString,
        viewport: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let prior_focus = window.focused(cx);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        input.update(cx, |i, cx| i.focus(window, cx));
        let subscription = cx.subscribe_in(&input, window, |ws, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change if ws.palette_input(cx).is_some() => {
                ws.refresh_anything_items(cx);
                if let Some(p) = ws.palette.as_mut() {
                    if matches!(p.host_save, HostSave::Failed(_)) {
                        p.host_save = HostSave::Ready;
                    }
                    p.refilter(cx);
                    p.keyboard_pointer = Some(window.mouse_position());
                }
                ws.refresh_palette_sessions(cx);
                ws.browse_list(cx);
                ws.preview_selected(cx);
                ws.redraw_entered_stage(cx);
            }
            InputEvent::PressEnter { secondary, .. } if ws.overlay_action_takes_key("enter") => {
                ws.palette_enter(*secondary, window, cx);
            }
            _ => {}
        });
        let ticks = ticked(&items);
        let mut p = Self {
            step: StepModel::new(mode, items, typed_only),
            quick_switch: None,
            input,
            shown: Vec::new(),
            lines: Vec::new(),
            placeholder,
            browse: None,
            browse_hint: None,
            prompt: None,
            prior_focus,
            sessions: SessionStep::default(),
            session_speech: PickerSpeech::default(),
            host_save: HostSave::default(),
            tailnet: crate::tailnet::TailnetList::Loading,
            tailnet_request: 0,
            tailnet_load: None,
            key_error: None,
            forward: None,
            stale: false,
            first: 0,
            thumb: Default::default(),
            thumb_first: 0,
            ticks,
            viewport,
            availability: CommandAvailability::default(),
            restore_name: None,
            rename_scope: RenameScope::default(),
            opened: Instant::now(),
            slide: Spring::pixels(0.0, Feel::Move),
            keyboard_pointer: Some(window.mouse_position()),
            pressed_row: None,
            scroll_rest: 0.0,
            settings: Settings::default(),
            _subscription: subscription,
        };
        p.refilter(cx);
        p
    }

    /// The list for a `rex.ui` question, its field holding the text the
    /// question starts with.
    pub fn ask(asking: Asking, viewport: Size<Pixels>, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let placeholder: SharedString = asking.prompt.placeholder.clone().unwrap_or_default().into();
        let value = asking.prompt.value.clone();
        let mode = Mode::Prompt(asking.prompt.call_id.clone());
        let mut p = Self::new(mode, Vec::new(), usize::MAX, placeholder, viewport, window, cx);
        p.prompt = Some(asking);
        if let Some(value) = value {
            p.input.update(cx, |i, cx| i.set_value(value, window, cx));
        }
        p.refilter(cx);
        p
    }

    fn refilter_tailnet(&mut self, query: &str) {
        self.items.clear();
        self.shown.clear();
        self.lines.clear();
        self.selected = 0;
        self.first = 0;
        if !query.is_empty() || matches!(self.host_save, HostSave::Saving { .. }) {
            return;
        }
        let crate::tailnet::TailnetList::Ready(peers) = &self.tailnet else { return };
        self.lines.push(Line::Heading("Tailnet Machines"));
        for peer in peers {
            let action = Action::ChooseTailnetPeer {
                input: self.input.entity_id(),
                request: self.tailnet_request,
                id: peer.id.clone(),
            };
            let address = peer.address();
            let i = self.items.len();
            self.lines.push(if address.is_some() {
                let row = self.shown.len();
                self.shown.push((i, Match { score: 0, positions: Vec::new() }));
                Line::Row(row)
            } else {
                Line::DisabledHost(i)
            });
            self.step.items.push(Item {
                sub: Some(address.unwrap_or_else(|| "No usable address".to_owned())),
                tail: crate::settings_window::peer_markers(peer, &self.settings.remote_hosts),
                glyph: Glyph::Icon(IconName::Globe),
                ..Item::new(&peer.name, action)
            });
        }
    }

    fn tailnet_selection(
        &self,
        input: EntityId,
        request: u64,
        id: &str,
        cx: &App,
    ) -> Option<crate::tailnet::TailnetList> {
        if self.mode != Mode::AddHost
            || self.input.entity_id() != input
            || self.tailnet_request != request
            || !self.query(cx).is_empty()
            || matches!(self.host_save, HostSave::Saving { .. })
        {
            return None;
        }
        let crate::tailnet::TailnetList::Ready(peers) = &self.tailnet else { return None };
        peers.iter().find(|p| p.id == id)?.address()?;
        Some(self.tailnet.clone())
    }

    /// Lists the keys a shortcut entry has now, once recording or removal
    /// changes them.
    pub fn refresh_shortcut_step(&mut self, entry: Option<&crate::settings::ShortcutEntry>, cx: &App) {
        if !matches!(self.mode, Mode::Keybinding { .. }) {
            return;
        }
        self.key_error = None;
        let (chosen, first) = (self.chosen(), self.first);
        self.items = key_rows(entry);
        self.refilter(cx);
        if chosen.is_some_and(|action| self.select_action(&action)) {
            self.first = first;
            self.keep_selected_in_view();
        }
    }

    pub fn set_placeholder(&mut self, text: SharedString, window: &mut Window, cx: &mut Context<Workspace>) {
        self.placeholder = text.clone();
        self.input.update(cx, |i, cx| i.set_placeholder(text, window, cx));
    }

    #[cfg(test)]
    pub(crate) fn test_section(&self) -> Option<SharedString> {
        self.section()
    }

    fn matches_rendered_row(&self, row: &RenderedRow, cx: &App) -> bool {
        self.input.entity_id() == row.input
            && std::mem::discriminant(&self.mode) == row.mode
            && self.input.read(cx).value() == row.query
            && self.item_at(row.index).is_some_and(|i| i.action == row.action)
    }
}

#[derive(Clone, Copy, Default)]
struct CommandAvailability {
    connected: bool,
    tab_move: Option<TabMoveUnavailable>,
    /// Why the active tab can't move to the previous or the next session.
    tab_to_session: [Option<TabMoveUnavailable>; 2],
    tab_float: Option<&'static str>,
    tab_window_show: Option<&'static str>,
    tab_window_restore: bool,
    pane_window: Option<&'static str>,
    restart: Option<crate::server_restart::Unavailable>,
    transfer: Option<crate::workspace::file_transfer::Unavailable>,
}

impl CommandAvailability {
    fn why(self, action: &Action) -> Option<&'static str> {
        match action {
            Action::Run(Command::UndoClose) => (!self.connected).then_some(UNDO_CLOSE_DISCONNECTED),
            Action::Run(Command::MoveTabToNewWindow) => self.tab_move.map(TabMoveUnavailable::message),
            Action::Run(Command::MoveTabToSession(forward)) => {
                self.tab_to_session[usize::from(*forward)].map(TabMoveUnavailable::message)
            }
            Action::Run(Command::FloatTab(None)) => self.tab_float,
            Action::Run(Command::ShowTabWindow(None)) => self.tab_window_show,
            Action::Run(Command::RestoreTabWindow(None)) => {
                (!self.tab_window_restore).then_some("No tab is in its own window.")
            }
            Action::Run(Command::ShowPaneWindow) => self.pane_window,
            Action::Run(Command::RestartServer) => self.restart.map(crate::server_restart::Unavailable::message),
            Action::Run(Command::UploadToPane | Command::DownloadFromPane) => {
                self.transfer.map(crate::workspace::file_transfer::Unavailable::message)
            }
            _ => None,
        }
    }
}

struct RenderedRow {
    input: EntityId,
    mode: std::mem::Discriminant<Mode>,
    query: SharedString,
    index: usize,
    action: Action,
}

impl RenderedRow {
    fn new(palette: &Palette, query: SharedString, index: usize, item: &Item) -> Self {
        Self {
            input: palette.input.entity_id(),
            mode: std::mem::discriminant(&palette.mode),
            query,
            index,
            action: item.action.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuickSwitch {
    Session,
    Activity,
}

/// Whether `k` is a bare Ctrl chord that **Vim motions in list search
/// fields** gives to the list it filters, when `on`.
pub(crate) fn vim_motion(k: &Keystroke, on: bool) -> bool {
    let m = &k.modifiers;
    on && m.control && !m.alt && !m.shift && !m.platform
}

impl Workspace {
    pub(crate) fn has_script_question_card(&self) -> bool {
        self.palette.as_ref().is_some_and(|p| p.prompt.is_some())
    }

    pub(crate) fn show_script_question(
        &mut self,
        prompt: Prompt,
        host: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_action = None;
        self.preview_theme(None, cx);
        self.leave_palette_sessions();
        let viewport = crate::chrome::frame_viewport(window);
        let mut palette = Palette::ask(Asking::new(prompt, host), viewport, window, cx);
        if let Some(previous) = &self.palette {
            palette.prior_focus.clone_from(&previous.prior_focus);
        }
        self.palette = Some(palette);
        cx.notify();
    }

    fn cancel_prompt(&mut self, cx: &mut Context<Self>) {
        if self.has_script_question_card() {
            self.pending_action = None;
            self.cancel_shown_question(cx);
        }
    }

    fn confirm_question(&mut self, cmd: &Command) -> Option<(String, Action)> {
        let confirmation = if self.has_presenter_windows() {
            CloseConfirmation::Presenter { scope: self.shown_command_target()?, others: None }
        } else {
            CloseConfirmation::Ordinary(cmd.clone())
        };
        if *cmd == Command::CloseSession {
            let question =
                crate::closing::close_question(&self.session_label(), self.session_tab_count(self.shown_id()))?;
            return Some((question, Action::Confirmed(Box::new(confirmation))));
        }
        let CloseConfirmation::Presenter { scope, .. } = confirmation else {
            let count = match cmd {
                Command::CloseOtherTabs => self.snapshot().windows().count(),
                Command::CloseOtherPanes => self.stage_tab().map_or(0, |tab| session::window_blocks(tab.raw()).count()),
                _ => return None,
            };
            let question = self.close_others_question(*cmd == Command::CloseOtherPanes, count.saturating_sub(1))?;
            return Some((question, Action::Confirmed(Box::new(confirmation))));
        };
        let tab = self.stage_tab()?;
        let pane = match cmd {
            Command::CloseOtherTabs => None,
            Command::CloseOtherPanes => Some(tab.focused_block_id()?.to_owned()),
            _ => return None,
        };
        let keep = CloseOthers { tab: tab.id()?.to_owned(), pane };
        let targets = keep.targets(self.snapshot())?;
        let panes = keep.pane.is_some();
        let count = targets.len();
        let others = Some((keep, targets.into_iter().map(str::to_owned).collect()));
        let question = self.close_others_question(panes, count)?;
        Some((question, Action::Confirmed(Box::new(CloseConfirmation::Presenter { scope, others }))))
    }

    fn close_others_question(&mut self, panes: bool, count: usize) -> Option<String> {
        Some(match (panes, count) {
            (_, 0) => {
                self.toast(if panes { "No other panes" } else { "No other tabs" }, false);
                return None;
            }
            (false, 1) => "Close the other tab?".to_owned(),
            (false, n) => format!("Close the {n} other tabs?"),
            (true, 1) => "Close the other pane in this tab?".to_owned(),
            (true, n) => format!("Close the {n} other panes in this tab?"),
        })
    }

    pub fn open_palette(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.with_palette_focus_change(window, cx, |ws, window, cx| ws.replace_palette(mode, None, window, cx));
    }

    pub(crate) fn open_quick_switcher(&mut self, route: QuickSwitch, window: &mut Window, cx: &mut Context<Self>) {
        self.with_palette_focus_change(window, cx, |ws, window, cx| {
            ws.close_switcher(window, cx);
            ws.close_activity(window, cx);
            ws.close_find(window, cx);
            ws.replace_palette(Mode::Anything, Some(route), window, cx);
        });
    }

    fn replace_palette(
        &mut self,
        mode: Mode,
        quick_switch: Option<QuickSwitch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.as_ref().is_some_and(|p| p.mode == mode && p.quick_switch == quick_switch && p.depth() == 0) {
            self.dismiss_palette(window, cx);
            return;
        }
        self.refresh_sessions();
        let Some((items, typed_only, placeholder)) = self.page(&mode, quick_switch) else {
            cx.notify();
            return;
        };
        self.cancel_tiled_drag();
        self.cancel_prompt(cx);
        self.leave_palette_sessions();
        let viewport = crate::chrome::frame_viewport(window);
        let mut palette = Palette::new(mode.clone(), items, typed_only, placeholder, viewport, window, cx);
        if let Some(previous) = &self.palette {
            palette.prior_focus.clone_from(&previous.prior_focus);
        }
        palette.quick_switch = quick_switch;
        if matches!(mode, Mode::Rename(_)) {
            palette.rename_scope = RenameScope::capture(self);
        }
        if let Some(route) = quick_switch {
            let activity = match route {
                QuickSwitch::Session => None,
                QuickSwitch::Activity => self.first_activity_tab(),
            };
            let target = activity.map_or_else(
                || Action::Switch(self.shown_id().to_owned()),
                |(session, tab)| Action::Go(session, crate::anything::Aim::Tab(tab)),
            );
            palette.select_action(&target);
        }
        // A bare number in the Character Spacing step takes the unit in use.
        palette.settings = self.settings.clone();
        if let Mode::Setting(_) = mode {
            palette.select_current();
        }
        self.palette = Some(palette);
        self.sync_rename_step(cx);
        self.load_palette_tailnet(cx);
        if mode == Mode::Commands {
            self.probe_server_restart(cx);
            self.probe_transfer_support(cx);
        }
        if let Mode::Dirs(purpose) = mode {
            self.begin_browse(purpose, window, cx);
        }
        self.preview_selected(cx);
        self.redraw_entered_stage(cx);
    }

    pub(crate) fn begin_restart_check(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<EntityId> {
        if self.palette.as_ref().is_some_and(|p| matches!(p.mode, Mode::CheckingRestart | Mode::RestartServer(_))) {
            return None;
        }
        self.open_palette(Mode::CheckingRestart, window, cx);
        self.palette.as_ref().filter(|p| p.mode == Mode::CheckingRestart).map(|p| p.input.entity_id())
    }

    pub(crate) fn finish_restart_check(
        &mut self,
        check: EntityId,
        result: Result<crate::server_restart::Target, crate::server_restart::Unavailable>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.pending_action, Some(PendingAction::Run(Action::Back)))
            || !self.palette.as_ref().is_some_and(|p| p.mode == Mode::CheckingRestart && p.input.entity_id() == check)
        {
            return;
        }
        match result {
            Ok(target) => self.open_palette(Mode::RestartServer(target), window, cx),
            Err(why) => self.after_palette_closed(window, cx, |ws, _, _| ws.toast(why.message(), false)),
        }
    }

    pub(crate) fn refresh_mode_step(&mut self, cx: &App) {
        if let Some(p) = self.palette.as_mut().filter(|p| p.mode == Mode::Modes) {
            p.replace_items(mode_items(self.server_keymap.as_ref()), cx);
        }
    }

    fn load_palette_tailnet(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_mut().filter(|p| p.mode == Mode::AddHost) else { return };
        p.tailnet_request += 1;
        p.tailnet = crate::tailnet::TailnetList::Loading;
        p.refilter(cx);
        let (input, request) = (p.input.entity_id(), p.tailnet_request);
        let load = crate::tailnet::TailnetRequest::default();
        let read = load.work();
        p.tailnet_load = Some(load);
        cx.spawn(async move |this, cx| {
            let Some(list) = cx.background_executor().spawn(async move { read() }).await else { return };
            let _ = this.update(cx, |ws, cx| {
                let Some(p) = ws.palette.as_mut().filter(|p| {
                    p.mode == Mode::AddHost && p.input.entity_id() == input && p.tailnet_request == request
                }) else {
                    return;
                };
                p.tailnet_load = None;
                p.tailnet = list;
                p.settings.remote_hosts.clone_from(&ws.settings.remote_hosts);
                p.refilter(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens `mode` over the list on screen.
    fn push_page(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let Some((items, typed_only, placeholder)) = self.page(&mode, None) else {
            cx.notify();
            return;
        };
        let rename_scope =
            if matches!(mode, Mode::Rename(_)) { RenameScope::capture(self) } else { RenameScope::default() };
        let Some(p) = self.palette.as_mut() else { return };
        p.push(mode.clone(), items, typed_only, placeholder, window, cx);
        p.rename_scope = rename_scope;
        self.sync_rename_step(cx);
        self.load_palette_tailnet(cx);
        if mode == Mode::Sessions {
            self.refresh_sessions();
            self.prepare_session_picker(cx);
            self.refresh_palette_sessions(cx);
        }
        let Some(p) = self.palette.as_mut() else { return };
        if let Mode::Setting(_) = mode {
            p.select_current();
        }
        if let Mode::Dirs(purpose) = mode {
            self.begin_browse(purpose, window, cx);
        }
        self.preview_selected(cx);
        cx.notify();
    }

    pub(crate) fn leave_palette_sessions(&mut self) {
        if let Some(p) = self.palette.as_mut().filter(|p| p.mode == Mode::Sessions) {
            p.session_speech.cancel(None);
            self.host_sessions.cancel_in_flight();
        }
    }

    pub(crate) fn cancel_palette_picker_speech(&mut self) {
        if let Some(p) = self.palette.as_mut().filter(|p| p.mode == Mode::Sessions) {
            let entries = &p.sessions.entries;
            let selected = p.shown.get(p.selected).map(|(i, _)| *i);
            p.session_speech.cancel(Some(PickerLabels::new(entries).selected(entries, selected)));
        }
    }

    pub(crate) fn settle_palette_picker_speech(&mut self, input: EntityId, generation: u64, cx: &App) -> bool {
        let Some(p) = self.palette.as_ref().filter(|p| p.mode == Mode::Sessions && p.input.entity_id() == input) else {
            return false;
        };
        let query = p.query(cx);
        let rows = SessionStep::rows(self.picker_entries(&query), &query);
        if !p.sessions.same_results(&rows) {
            // Ask the ordinary render to refresh the rows; speech does not change selection.
            return true;
        }
        let Some(p) = self.palette.as_mut() else { return false };
        let entries = &p.sessions.entries;
        let selected = p.shown.get(p.selected).map(|(i, _)| *i);
        let current = PickerLabels::new(entries).selected(entries, selected);
        p.session_speech.settle(generation, &current)
    }

    /// Goes back to the list underneath. False when there is none.
    fn pop_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.palette.as_ref().is_some_and(|p| p.depth() > 0) {
            return false;
        }
        self.leave_palette_sessions();
        if let Some(p) = self.palette.as_mut() {
            p.pop(window, cx);
        }
        self.load_palette_tailnet(cx);
        if self.palette.as_ref().is_some_and(|p| p.mode == Mode::Commands)
            && matches!(self.server_restart_target(), Err(crate::server_restart::Unavailable::Checking))
        {
            self.probe_server_restart(cx);
        }
        self.refresh_mode_step(cx);
        self.refresh_status_palette(window, cx);
        self.preview_selected(cx);
        cx.notify();
        true
    }

    /// Check the live reply state at dispatch, even if the event targets a frame painted before submission.
    pub(crate) fn palette_input(&mut self, cx: &mut Context<Self>) -> Option<&mut Palette> {
        if self.script_question_submitting() {
            cx.stop_propagation();
            return None;
        }
        self.palette.as_mut()
    }

    /// A competing surface must leave the question focused so a rejected answer can be corrected.
    pub(crate) fn with_palette_focus_change<T>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> T,
    ) -> Option<T> {
        if self.stage_input_in(window) && self.script_question_submitting() {
            return None;
        }
        Some(change(self, window, cx))
    }

    /// Runs the next action only once the palette has yielded.
    pub(crate) fn after_palette_closed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        next: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) {
        if !self.stage_input_in(window) {
            return;
        }
        self.with_palette_focus_change(window, cx, |ws, window, cx| {
            if ws.palette.is_some() {
                ws.close_palette(window, cx);
            }
            next(ws, window, cx);
        });
    }

    /// Dismisses the palette without opening another surface or dispatching an action.
    pub(crate) fn dismiss_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.after_palette_closed(window, cx, |_, _, _| {});
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let restore_focus = !self.has_script_question_card() || !self.question_modal(window);
        self.preview_theme(None, cx);
        self.cancel_prompt(cx);
        self.leave_palette_sessions();
        if let Some(mut p) = self.palette.take() {
            let viewport = crate::chrome::frame_viewport(window);
            p.fit_view(viewport, self.palette_availability());
            let rows = p.visible();
            let selected = (p.selected < p.shown.len())
                .then(|| p.line_of(p.selected))
                .and_then(|line| line.checked_sub(p.first))
                .filter(|&i| i < rows);
            let lines = p.lines.iter().skip(p.first).take(rows).map(|l| match l {
                Line::Heading(title) => ClosedLine::Heading((*title).to_owned()),
                Line::Row(n) => {
                    let item = &p.items[p.shown[*n].0];
                    ClosedLine::Row(item.title.clone(), p.line_height(l))
                }
                Line::Picker(i) => ClosedLine::Picker(p.sessions.entries[*i].clone()),
                Line::DisabledHost(i) => ClosedLine::Row(p.items[*i].title.clone(), p.line_height(l)),
            });
            self.palette_snapshot = Some(ClosedPalette {
                query: p.query(cx),
                placeholder: p.placeholder.clone(),
                section: p.section(),
                chip: p.chip(),
                lines: lines.collect(),
                new_session_keys: (p.mode == Mode::Sessions).then(|| self.keys.hint(&Command::NewSession)).flatten(),
                list_height: p.list_layout().viewport_height(),
                list_message: p.list_message(cx),
                show_footer: p.mode != Mode::AddHost
                    || p.chosen().is_some()
                    || p.host_save.action(&p.query(cx)).is_some(),
                selected,
                width: card_width(viewport),
                top: card_top_for(viewport.height.as_f32()),
            });
            self.palette_closed = Some(Instant::now());
            if restore_focus {
                let previous = p.dialog_title().and(p.prior_focus.as_ref());
                previous.unwrap_or(&self.surface.focus).focus(window, cx);
            }
            self.redraw_entered_stage(cx);
        }
    }

    fn palette_availability(&self) -> CommandAvailability {
        CommandAvailability {
            connected: self.close_connection().is_some(),
            tab_move: self.tab_for_new_window(None).err(),
            tab_to_session: [false, true].map(|forward| self.adjacent_tab_transfer(forward).err()),
            tab_float: self.can_float_tab(None).err(),
            tab_window_show: self.tab_to_show_in_window(None).err(),
            tab_window_restore: self.tab_window_to_restore(None).is_some(),
            pane_window: self.pane_window_scope(self.pane_window_command_block().as_deref()).err(),
            restart: self.server_restart_target().err(),
            transfer: self.transfer_unavailable(self.target_block().as_deref()),
        }
    }

    pub fn palette_accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::workspace::file_transfer::{Choice, HostChange, Page};

        if self.palette_input(cx).is_none() {
            return;
        }
        self.refresh_anything_items(cx);
        let Some(action) = self.palette.as_ref().and_then(Palette::chosen) else { return };
        if self.palette_availability().why(&action).is_some() {
            cx.notify();
            return;
        }
        let exit_accepted = matches!(
            (&action, self.palette.as_ref().map(|p| &p.mode)),
            (
                Action::Transfer(Choice::Leave),
                Some(Mode::Transfer(Page::Leave { change: HostChange::CloseWindow | HostChange::Quit, .. }))
            )
        );
        self.palette_flash = Some(Instant::now());
        // Most actions run in the next frame, outside this input event's dispatch.
        self.palette_tab_move_time =
            matches!(action, Action::Run(Command::MoveTabToNewWindow)).then(gpui_linux::x11_user_event_time).flatten();
        // Invalidate the abandoned request in this input event. A portal
        // reply may arrive before the next frame closes the palette.
        let action = match (&action, self.palette.as_ref().map(|p| &p.mode)) {
            (
                Action::Transfer(crate::workspace::file_transfer::Choice::AbandonChooser),
                Some(Mode::Transfer(crate::workspace::file_transfer::Page::Chooser { flow, .. })),
            ) => {
                self.file_transfer.abandon_chooser(*flow);
                Action::Back
            }
            _ => action,
        };
        self.pending_transfer_input =
            matches!(action, Action::Transfer(_)).then(|| self.palette.as_ref().map(|p| p.input.entity_id())).flatten();
        if action == Action::Run(Command::Paste) {
            let allow_image = self.surface.copy.is_none() && self.surface.find.is_none();
            self.after_palette_closed(window, cx, |ws, _, cx| ws.queue_pane_clipboard(allow_image, cx));
            return;
        }
        let quick_toggle = action == Action::Run(Command::ToggleQuickTerminal);
        self.pending_action = self.palette_dispatch(action, cx);
        if exit_accepted || quick_toggle {
            // Commit an exit before another pointer event can finish a drag.
            // Capture the X11 gesture time before the toggle defers the open.
            self.run_pending(window, cx);
        }
        cx.notify();
    }

    fn palette_dispatch(&self, action: Action, cx: &mut Context<Self>) -> Option<PendingAction> {
        Some(match action {
            Action::Dir(step @ (Step::Go(_) | Step::Insert(_))) => {
                let browse = self.palette.as_ref()?.browse.as_ref()?;
                let choice = browse.host.as_ref().map(|_| RecentPaths::choice(cx));
                PendingAction::Path { identity: browse.identity.clone(), step, choice }
            }
            action => PendingAction::Run(action.for_dispatch()),
        })
    }

    #[cfg(test)]
    pub(crate) fn pick_float_tab_from_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Exercise the row without the unrelated refreshes on opening the palette.
        let mode = Mode::Commands;
        let (items, typed_only, placeholder) = self.page(&mode, None).unwrap();
        let viewport = crate::chrome::frame_viewport(window);
        let mut p = Palette::new(mode, items, typed_only, placeholder, viewport, window, cx);
        p.input.update(cx, |input, cx| input.set_value("Float Tab", window, cx));
        p.refilter(cx);
        let item = p.item_at(0).unwrap();
        assert_eq!(item.action, Action::Run(Command::FloatTab(None)));
        let row = RenderedRow::new(&p, p.input.read(cx).value(), 0, item);
        self.palette = Some(p);
        self.accept_rendered_palette_row(&row, window, cx);
        self.run_pending(window, cx);
    }

    fn accept_rendered_palette_row(&mut self, row: &RenderedRow, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.palette_input(cx).filter(|p| p.matches_rendered_row(row, cx)) else { return };
        p.selected = row.index;
        self.preview_selected(cx);
        self.palette_accept(window, cx);
    }

    /// The list a palette command opens in the card, if it opens one.
    fn list_for(&self, cmd: &Command) -> Option<Mode> {
        Some(match cmd {
            Command::OpenSessions if !self.quick_switcher_enabled() => Mode::Sessions,
            Command::AddRemoteHost => Mode::AddHost,
            Command::OpenAnything => Mode::Anything,
            Command::ChooseTheme => Mode::Themes,
            Command::MovePaneToTab => Mode::MoveToTab(self.target_block()?),
            Command::RenameSession => Mode::Rename(Target::Session(self.shown_id().to_owned())),
            Command::RenamePane => Mode::Rename(Target::Pane(self.target_block()?)),
            Command::RenameTab => {
                let w = self.main_tab_id()?;
                Mode::Rename(Target::Tab(w.to_owned()))
            }
            Command::GoToDirectory => Mode::Dirs(Purpose::Go),
            Command::InsertPath => Mode::Dirs(Purpose::Insert),
            Command::Host(verb, None) => Mode::Hosts(*verb),
            // This one refreshes the documented sockets before it opens, so
            // its rows follow agents that started since the window did.
            Command::Setting(name, None) if *name == crate::setting_actions::SSH_AGENT => return None,
            Command::Setting(name, None) => return setting_step(name),
            Command::CloseSession if !self.needs_session_close_confirmation(self.shown_id()) => return None,
            Command::RestartServer => Mode::RestartServer(self.server_restart_target().ok()?.clone()),
            c if asks_first(c) => Mode::Confirm(c.clone()),
            _ => return None,
        })
    }

    /// Runs what the palette chose. Called from a frame, where the window
    /// is in reach to move focus back to the terminal.
    pub fn run_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending = self.pending_action.take();
        let transfer_input = self.pending_transfer_input.take();
        let tab_move_time = self.palette_tab_move_time.take();
        if self.script_question_submitting() {
            return;
        }
        let action = match pending {
            Some(PendingAction::Run(action)) => action,
            Some(PendingAction::Path { identity, step, choice }) => {
                self.commit_browse_path(&identity, step, choice, window, cx);
                return;
            }
            None => return,
        };
        // A queued row can bypass command dispatch by opening a step or
        // submitting the picker's mutation directly.
        if action.shortcut_command().is_some_and(|cmd| !self.allows_quick_command(cmd))
            || (self.is_quick_terminal()
                && matches!(
                    action,
                    Action::MoveToTab(..)
                        | Action::Switch(_)
                        | Action::PickSession(_)
                        | Action::Tab(_)
                        | Action::Go(..)
                        | Action::GoObserved { .. }
                        | Action::AddHost(_)
                        | Action::Confirmed(_)
                        | Action::Rename(Target::Session(_) | Target::Tab(_), _)
                        | Action::RestoreSessionName(..)
                ))
        {
            return;
        }
        if matches!(action, Action::Transfer(_))
            && !self.palette.as_ref().is_some_and(|p| Some(p.input.entity_id()) == transfer_input)
        {
            return;
        }
        // The keymap can change between accepting a row and running it.
        if let Action::Script(script, Some(args)) = &action
            && script == crate::actions::MODE_ENTER
            && args["name"]
                .as_str()
                .is_some_and(|name| self.server_keymap.as_ref().and_then(|map| map.mode(name)).is_none())
        {
            self.toast("That mode is no longer available", false);
            cx.notify();
            return;
        }
        match &action {
            Action::RefreshForwardHints(input) => {
                self.refresh_forward_hints(*input, cx);
                return;
            }
            Action::ForwardHint(stamp, listener) => {
                if let Some((host, port)) = self.forward_hint_destination(*stamp, listener) {
                    self.after_palette_closed(window, cx, |ws, _, cx| ws.start_forward(host, port, cx));
                }
                return;
            }
            _ => {}
        }
        if self.palette.is_some() {
            let list = match &action {
                Action::Run(cmd) => self.list_for(cmd),
                Action::OpenStep(mode) => Some(mode.clone()),
                _ => None,
            };
            if let Some(mode) = list {
                self.push_page(mode, window, cx);
                return;
            }
            match action {
                Action::PickSession(key) => {
                    self.palette_session_activate(&key, window, cx);
                    return;
                }
                Action::ChooseTailnetPeer { input, request, id } => {
                    let Some(list) = self.palette.as_ref().and_then(|p| p.tailnet_selection(input, request, &id, cx))
                    else {
                        return;
                    };
                    self.after_palette_closed(window, cx, |ws, window, cx| {
                        ws.open_add_host_settings(Some((list, id)), window, cx);
                    });
                    return;
                }
                Action::AddHost(address) => {
                    let Some(p) = self.palette.as_mut().filter(|p| p.mode == Mode::AddHost) else { return };
                    if p.host_save.action(&p.query(cx)) != Some(Action::AddHost(address.clone())) {
                        return;
                    }
                    p.host_save = HostSave::Saving { show_result: true };
                    self.save_palette_host(address, window, cx);
                    cx.notify();
                    return;
                }
                Action::Back => {
                    if !self.pop_page(window, cx) {
                        self.dismiss_palette(window, cx);
                    }
                    return;
                }
                Action::Dir(Step::Open(path)) => {
                    self.browse_to(&path, window, cx);
                    return;
                }
                Action::Tick(choice) => {
                    if let Some(p) = self.palette.as_mut() {
                        p.tick(choice, cx);
                    }
                    cx.notify();
                    return;
                }
                Action::OpenStatusSound(kind) => {
                    self.push_page(Mode::StatusSound(kind), window, cx);
                    return;
                }
                Action::EditStatus(kind, edit) => {
                    self.edit_palette_status(kind, edit, window, cx);
                    return;
                }
                Action::Dir(Step::Pick { path, .. }) => {
                    if let Some(p) = self.palette.as_mut() {
                        p.pick(&path, cx);
                    }
                    cx.notify();
                    return;
                }
                Action::ClearShortcut(id, key) => {
                    let mut entries = self.settings.shortcuts.clone();
                    crate::keybind::remove_key(&mut entries, &id, &key);
                    self.save_palette_shortcuts(entries, window, cx);
                    return;
                }
                _ => {}
            }
        }
        if let Action::Answer(answer) = &action {
            self.answer_prompt(answer, cx);
            return;
        }
        if let Action::Theme(name) = &action
            && self.palette.as_ref().is_some_and(|p| p.mode == Mode::Themes)
            && let Err(err) = self.commit_picker_theme(name, window, cx)
        {
            self.toast(err, true);
        }
        let bound = self.palette.as_ref().and_then(|p| p.browse.as_ref()).and_then(|b| b.bound.clone());
        let transfer = self.palette.as_ref().and_then(|p| match &p.mode {
            Mode::Transfer(page) => Some(page.clone()),
            _ => None,
        });
        let rename_scope = self.palette.as_ref().map_or_else(RenameScope::default, |p| p.rename_scope.clone());
        self.after_palette_closed(window, cx, |ws, window, cx| {
            ws.dispatch_closed_palette(action, tab_move_time, rename_scope, transfer, bound, window, cx);
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_closed_palette(
        &mut self,
        action: Action,
        tab_move_time: Option<u32>,
        rename_scope: RenameScope,
        transfer: Option<crate::workspace::file_transfer::Page>,
        bound: Option<crate::workspace::file_transfer::BrowseTransfer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Action::Run(Command::MoveTabToNewWindow) => self.move_active_tab_to_new_window(tab_move_time, cx),
            Action::Run(cmd) => self.command_in(cmd, window, cx),
            Action::RestoreLent(tab, lent) => self.restore_lent_float(&tab, lent, cx),
            Action::SetTabLayout(target) => self.commit_toolbar_layout(target, window, cx),
            Action::Switch(id) => self.switch_to(id),
            Action::Tab(id) => self.command(Command::GoToTab(id), cx),
            Action::MoveToTab(block, window) => {
                if !self.move_block_to_tab(&block, &window) {
                    self.toast("That tab has no pane to move beside", false);
                }
            }
            Action::Theme(_)
            | Action::FollowedTheme
            | Action::OpenStep(_)
            | Action::Back
            | Action::Dir(Step::Open(_) | Step::Pick { .. } | Step::Go(_) | Step::Insert(_))
            | Action::Answer(_)
            | Action::Tick(_)
            | Action::PickSession(_)
            | Action::AddHost(_)
            | Action::ChooseTailnetPeer { .. }
            | Action::ClearShortcut(..)
            | Action::OpenStatusSound(_)
            | Action::EditStatus(..) => {}
            Action::Script(name, args) => {
                self.run_action(&name, args, crate::workspace::ActionOrigin::Palette, false, window, cx);
            }
            Action::Pane(block) => {
                if let Some(w) = self.snapshot().window_of(&block).and_then(|w| w.id()) {
                    self.command(Command::GoToTab(w.to_owned()), cx);
                }
                self.command(Command::FocusBlock(block), cx);
            }
            Action::Go(session, aim) => self.go_to_place(session, aim, cx),
            Action::GoObserved { host, session, tab } => self.choose_observed_place(&host, session, tab, window, cx),
            Action::Rename(target, label) => self.apply_rename(target, label, &rename_scope),
            Action::RestoreSessionName(id, binding) => {
                self.set_session_name(&id, SessionName::Generated(binding));
            }
            Action::Forward(host, port) => self.start_forward(host, port, cx),
            Action::ForwardHint(..) | Action::RefreshForwardHints(_) => unreachable!(),
            Action::StopForward(block) => self.stop_forward(&block, cx),
            Action::Confirmed(close) => self.run_confirmed(*close),
            Action::RestartServer(target) => self.restart_server(target, window, cx),
            Action::Transfer(choice) => {
                if let Some(page) = transfer {
                    self.transfer_choice(page, choice, window, cx);
                }
            }
            Action::Dir(Step::UploadTo(dir)) => {
                if let Some(browse) = bound {
                    self.upload_into(browse, dir, window, cx);
                }
            }
            Action::Dir(Step::Download { dir, names }) => {
                if let Some(browse) = bound {
                    self.offer_download(browse.binding, dir, names, window, cx);
                }
            }
        }
    }

    fn edit_palette_status(
        &mut self,
        kind: ActivityKind,
        edit: StatusEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.commit_status_change(window, cx, |settings| {
            let rule = match kind {
                ActivityKind::Working => &mut settings.working_rule,
                ActivityKind::Blocked => &mut settings.blocked_rule,
                ActivityKind::Error => &mut settings.error_rule,
                ActivityKind::Done => &mut settings.done_rule,
            };
            if !matches!(edit, StatusEdit::Sound(_)) || rule.play_sound {
                edit.apply(rule);
            }
        });
        match result {
            Ok(())
                if matches!(edit, StatusEdit::Sound(_))
                    && self.palette.as_ref().is_some_and(|p| p.mode == Mode::StatusSound(kind)) =>
            {
                self.pop_page(window, cx);
            }
            Err(err) => {
                self.toast(err, true);
                cx.notify();
            }
            Ok(()) => {}
        }
    }

    pub(crate) fn refresh_status_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_mut() else { return };
        // A step reads the settings in use, such as Character Spacing's bare
        // number, so a change from the Settings window or another client
        // must reach the copy the palette holds.
        let hosts_changed = p.settings.remote_hosts != self.settings.remote_hosts;
        let recent_changed = p.settings.recent_paths != self.settings.recent_paths;
        p.settings = self.settings.clone();
        // Font style lists the terminal font's faces, so a change of family
        // relists it rather than refiltering the old family's rows.
        let font_style = p.mode == Mode::Setting(crate::setting_actions::FONT_STYLE_ACTION);
        if font_style {
            self.refresh_font_style_step(cx);
            return;
        }
        match p.mode {
            Mode::Commands => refresh_status_tails(&mut p.items, &self.settings),
            Mode::AddHost if hosts_changed => {
                if let crate::tailnet::TailnetList::Ready(peers) = &p.tailnet {
                    for (item, peer) in p.step.items.iter_mut().zip(peers) {
                        item.tail = crate::settings_window::peer_markers(peer, &self.settings.remote_hosts);
                    }
                }
            }
            Mode::Anything => p.stale = true,
            Mode::StatusOptions(kind) => p.replace_items(status_rows(kind, self.settings.activity_rule(kind)), cx),
            Mode::StatusSound(kind) => {
                let rule = self.settings.activity_rule(kind);
                if rule.play_sound {
                    p.replace_items(status_sound_rows(kind, rule.sound), cx);
                } else {
                    self.pop_page(window, cx);
                }
            }
            Mode::Setting(_) => p.refilter(cx),
            Mode::Dirs(Purpose::Go | Purpose::Insert) if recent_changed => p.refilter_preserving_selection(cx),
            _ => {}
        }
    }

    /// Relists the Font Style step from the terminal font's cached faces, for
    /// a family change and for faces that arrive after the step opened with
    /// the four styles.
    pub(crate) fn refresh_font_style_step(&mut self, cx: &App) {
        let Some(p) = self.palette.as_mut() else { return };
        if p.mode != Mode::Setting(crate::setting_actions::FONT_STYLE_ACTION) {
            return;
        }
        p.settings = self.settings.clone();
        if let Some(decl) = crate::setting_actions::find(crate::setting_actions::FONT_STYLE_ACTION) {
            let items = decl.values(&p.settings);
            p.replace_items(items, cx);
        }
    }

    fn refresh_palette_sessions(&mut self, cx: &App) {
        let Some(p) = self.palette.as_ref().filter(|p| p.mode == Mode::Sessions) else { return };
        let query = p.query(cx);
        let step = SessionStep::rows(self.picker_entries(&query), &query);
        if let Some(p) = self.palette.as_mut() {
            p.replace_sessions(step);
        }
    }

    pub(crate) fn palette_session_hover(&mut self, key: &SelectionKey, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_mut().filter(|p| p.mode == Mode::Sessions && p.keyboard_pointer != Some(pointer))
        else {
            return;
        };
        let Some(row) = p
            .sessions
            .entries
            .iter()
            .position(|entry| entry.selection_key().as_ref() == Some(key))
            .and_then(|i| p.picker_row_index(i))
        else {
            return;
        };
        p.keyboard_pointer = None;
        if p.selected != row {
            p.selected = row;
            cx.notify();
        }
    }

    pub(crate) fn palette_session_activate(&mut self, key: &SelectionKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_ref().filter(|p| p.mode == Mode::Sessions) else { return };
        let query = p.query(cx);
        let rows = SessionStep::rows(self.picker_entries(&query), &query);
        if let Some(entry) = rows.entries.into_iter().find(|entry| entry.selection_key().as_ref() == Some(key)) {
            self.activate_picker_entry(entry, PickerSurface::Palette, window, cx);
        }
    }

    pub(crate) fn open_add_host_from_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_switcher(window, cx);
        self.open_palette(Mode::Commands, window, cx);
        self.push_page(Mode::AddHost, window, cx);
    }

    pub(crate) fn finish_palette_host(
        &mut self,
        input: EntityId,
        result: Result<&'static str, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The save outlives the step that started it. Esc goes back to the
        // list underneath and the palette can close, so a result nothing on
        // screen can show becomes a toast instead of disappearing.
        let showing = self.palette.as_ref().is_some_and(|p| p.input.entity_id() == input && p.mode == Mode::AddHost);
        let finished = self
            .palette
            .as_mut()
            .filter(|p| p.input.entity_id() == input)
            .map(|p| p.host_save.finish(showing, result.as_ref().err().map(String::as_str)));
        let in_step = finished == Some(Finished::InStep);
        match result {
            // A save the step can see still confirms itself with a toast, as
            // the Settings form does.
            Ok(message) => {
                self.toast(message, false);
                if in_step {
                    return self.dismiss_palette(window, cx);
                }
            }
            Err(_) if in_step => {}
            Err(error) => self.toast(error, true),
        }
        if showing && let Some(p) = self.palette.as_mut() {
            p.refilter(cx);
        }
        cx.notify();
    }

    fn apply_rename(&mut self, target: Target, label: String, scope: &RenameScope) {
        if self.set_target_name(&target, &label, scope) {
            self.renamed = Some((target.row_key(), Instant::now()));
        }
    }

    /// Runs a command that closes shells, once the palette has asked.
    fn run_confirmed(&mut self, confirmation: CloseConfirmation) {
        let (scope, others) = match confirmation {
            CloseConfirmation::Ordinary(cmd) => return self.run_ordinary_close(cmd),
            CloseConfirmation::Presenter { scope, others } => (scope, others),
        };
        if !scope.is_current(self) {
            self.toast("The session or connection changed. Open the confirmation again.", false);
            return;
        }
        let Some((keep, captured)) = others else {
            return self.close_session(&scope.session, true);
        };
        let Some(live) = keep.targets(self.snapshot()) else {
            self.toast("The tab or pane to keep is no longer in place.", false);
            return;
        };
        let jobs: Vec<_> = captured
            .iter()
            .filter(|id| live.contains(&id.as_str()))
            .map(|id| {
                UndoableClose::other(keep.clone(), &scope.session, id, scope.connection, self.implicit_end.clone())
            })
            .collect();
        for job in jobs {
            self.queue_close(job);
        }
    }

    fn run_ordinary_close(&mut self, cmd: Command) {
        let s = json!(self.shown_id());
        let active = self.stage_tab().map(|tab| tab.raw());
        let calls: Vec<(&str, Value)> = match cmd {
            Command::CloseSession => {
                let shown = self.shown_id().to_owned();
                return self.close_session(&shown, true);
            }
            Command::CloseOtherTabs => {
                let keep = active.and_then(|w| w["window_id"].as_str()).unwrap_or_default();
                session::windows(self.snapshot().raw())
                    .filter_map(|w| w["window_id"].as_str())
                    .filter(|w| *w != keep)
                    .map(|w| ("session.close_window", json!({"session_id": s, "window_id": w})))
                    .collect()
            }
            Command::CloseOtherPanes => {
                let keep = active.and_then(|w| w["focused_block_id"].as_str()).unwrap_or_default();
                active
                    .into_iter()
                    .flat_map(session::window_blocks)
                    .filter_map(|b| b["block_id"].as_str())
                    .filter(|b| *b != keep)
                    .map(|b| ("block.close", json!({"session_id": s, "block_id": b})))
                    .collect()
            }
            _ => Vec::new(),
        };
        for (method, payload) in calls {
            self.close_ordered(method, payload);
        }
    }

    /// In the theme picker, the selected theme shows at once.
    pub fn preview_selected(&mut self, cx: &mut Context<Self>) {
        let theme =
            self.palette.as_ref().filter(|p| p.mode == Mode::Themes).and_then(|p| match &p.chosen_item()?.action {
                Action::Theme(name) => crate::themes::load(name),
                _ => None,
            });
        self.preview_theme(theme, cx);
    }

    pub fn palette_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let ctrl = k.modifiers.control;
        if self.palette.as_ref().is_some_and(|p| matches!(p.mode, Mode::Keybinding { .. }))
            && self.palette_shortcut_key(k, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        let cmd = crate::workspace::shortcut_with_physical(k, crate::keys::current_physical(), &self.keys);
        if let Some(Command::NewSession) = cmd
            && let Some(p) = self.palette.as_ref().filter(|p| p.mode == Mode::Sessions)
        {
            if let Some(key) = p.sessions.new_session_shortcut_target(ev.is_held) {
                self.palette_session_activate(&key, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if let Some(Command::HighlightListRow(down)) = cmd {
            self.highlight_list_row(down, window, cx);
            cx.stop_propagation();
            return;
        }
        if let Some(
            cmd @ (Command::OpenPalette
            | Command::OpenSessions
            | Command::OpenAnything
            | Command::DismissNotice
            | Command::ViewActivity),
        ) = cmd
        {
            if !ev.is_held || crate::commands::repeats(&cmd) {
                self.command_in(cmd, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.palette_input(cx).is_none() {
            return;
        }
        if self.palette_role(&k.key, ctrl, window, cx) {
            cx.stop_propagation();
            return;
        }
        self.palette_list_key(k, window, cx);
    }

    pub(crate) fn palette_list_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let vim = self.settings.vim_list_motions;
        let Some(p) = self.palette_input(cx) else { return };
        if !p.list_key(k, vim) {
            return;
        }
        p.keyboard_pointer = Some(window.mouse_position());
        self.preview_selected(cx);
        cx.stop_propagation();
        cx.notify();
    }

    /// Moves the highlight in the list that is open: the palette's, in any
    /// of its lists and pickers, **Change Session…**'s or Activity's.
    pub fn highlight_list_row(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let by = if down { 1 } else { -1 };
        if self.switcher_is_open() {
            self.switcher_highlight(by, window, cx);
        } else if let Some(p) = self.palette.as_mut() {
            p.move_selection(by);
            p.keyboard_pointer = Some(window.mouse_position());
            self.preview_selected(cx);
            cx.notify();
        } else if self.activity_panel.is_some() {
            self.activity_move(by, cx);
        }
    }

    /// A key in the Change Keybinding step: arrows and Enter choose a key
    /// to remove, anything else is recorded through the same checks as
    /// Settings > Shortcuts. Esc is left to the list stack.
    fn palette_shortcut_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let plain = !k.modifiers.control && !k.modifiers.alt && !k.modifiers.shift && !k.modifiers.platform;
        if plain && k.key == "escape" {
            return false;
        }
        if plain && matches!(k.key.as_str(), "up" | "down" | "home" | "end" | "pageup" | "pagedown" | "tab") {
            let Some(p) = self.palette.as_mut() else { return true };
            if p.list_key(k, false) {
                p.keyboard_pointer = Some(window.mouse_position());
                cx.notify();
            }
            return true;
        }
        if plain && k.key == "enter" {
            if self.palette.as_ref().and_then(Palette::chosen).is_some() {
                self.palette_accept(window, cx);
            }
            return true;
        }
        // A modifier on its own names no chord; recording goes on.
        let Some(chord) = crate::keybind::Chord::from_keystroke(k) else { return true };
        let Some(id) = self.palette.as_ref().and_then(|p| match &p.mode {
            Mode::Keybinding { id, .. } => Some(*id),
            _ => None,
        }) else {
            return true;
        };
        let mut entries = self.settings.shortcuts.clone();
        match crate::keybind::record(&mut entries, id, &chord) {
            Ok(()) => self.save_palette_shortcuts(entries, window, cx),
            Err(reason) => {
                if let Some(p) = self.palette.as_mut() {
                    p.key_error = Some(reason.into());
                }
                cx.notify();
            }
        }
        true
    }

    /// Saves shortcut changes from the palette as Settings > Shortcuts
    /// does, then shows the result in the step and on the rows under it.
    fn save_palette_shortcuts(
        &mut self,
        entries: Vec<crate::settings::ShortcutEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entries != self.settings.shortcuts {
            self.apply_shortcuts(entries, window, cx);
        }
        let keys = self.keys.clone();
        let settings = self.settings.clone();
        if let Some(p) = self.palette.as_mut() {
            p.refresh_key_hints(&keys);
            if let Mode::Keybinding { id, .. } = &p.mode {
                let entry = settings.shortcuts.iter().find(|e| e.id == *id);
                p.refresh_shortcut_step(entry, cx);
            } else {
                p.key_error = None;
            }
        }
        cx.notify();
    }

    /// Does what `key` means to the list stack or the browser, if anything.
    /// The field's own editing keys come here first, as actions, so that
    /// Backspace at the end of a path climbs rather than deleting the slash.
    fn palette_role(&mut self, key: &str, ctrl: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(p) = self.palette.as_ref() else { return false };
        let query = p.query(cx);
        let field = Field {
            depth: p.depth(),
            root_search: matches!(p.mode, Mode::Commands | Mode::Anything),
            session_picker: p.mode == Mode::Sessions,
            browsing: matches!(p.mode, Mode::Dirs(_)),
            query: &query,
            at_end: {
                // A selection, as after ctrl+a, is the field's to edit.
                let selected = p.input.read(cx).selected_range();
                selected.is_empty() && selected.end >= query.len()
            },
        };
        match (key_role(key, ctrl, &field), p.chosen()) {
            (Some(Role::Back), _) => {
                self.pop_page(window, cx);
            }
            (Some(Role::Clear), _) => {
                self.browse_field(String::new(), window, cx);
                self.refresh_palette_sessions(cx);
            }
            (Some(Role::Close), _) => self.dismiss_palette(window, cx),
            (Some(Role::Up), _) => self.browse_up(window, cx),
            (Some(Role::Open), Some(Action::Dir(Step::Open(path) | Step::Pick { path, dir: true }))) => {
                self.browse_to(&path, window, cx);
            }
            (Some(Role::Finish), Some(Action::Dir(step))) => self.browse_finish(step, cx),
            // The arrows move the caret when there is nothing to open.
            _ => return false,
        }
        self.preview_selected(cx);
        self.redraw_entered_stage(cx);
        true
    }

    /// Enter in the field; with ctrl, a bindable row opens the shortcut
    /// step, and in the browser it finishes on the selected row instead of
    /// opening it.
    fn palette_enter(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_enter_at(secondary, gpui_linux::last_key_held(), Instant::now(), window, cx);
    }

    fn palette_enter_at(
        &mut self,
        secondary: bool,
        held: bool,
        now: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.palette_input(cx) else { return };
        if p.prompt.is_some() && !crate::workspace::script_questions::enter_allowed(p.opened, now, held) {
            return;
        }
        let browsing = self.palette.as_ref().is_some_and(|p| matches!(p.mode, Mode::Dirs(_)));
        let several = self.palette.as_ref().and_then(|p| p.prompt.as_ref()).filter(|a| a.prompt.multiple);
        if let (true, Some(asking)) = (secondary, several) {
            self.pending_action = Some(PendingAction::Run(Action::Answer(Answer::Ids(asking.ticked_ids()))));
            self.palette_flash = Some(Instant::now());
            cx.notify();
            return;
        }
        if let Some(p) = self.palette.as_ref().filter(|p| p.mode == Mode::AddHost) {
            if !secondary {
                if let Some(action) = p.host_save.action(&p.query(cx)) {
                    self.pending_action = Some(PendingAction::Run(action));
                    cx.notify();
                } else {
                    self.palette_accept(window, cx);
                }
            }
            return;
        }
        if secondary && browsing {
            if let Some(Action::Dir(step)) = self.palette.as_ref().and_then(Palette::chosen) {
                self.browse_finish(step, cx);
            }
            return;
        }
        if secondary {
            let step = self.palette.as_ref().and_then(|p| {
                let item = p.chosen_item()?;
                if self.palette_availability().why(&item.action).is_some() {
                    return None;
                }
                Some((shortcut_id(&item.action)?, item.title.clone()))
            });
            if let Some((id, title)) = step {
                self.push_page(Mode::Keybinding { id, title }, window, cx);
            }
            return;
        }
        self.palette_accept(window, cx);
    }

    /// A field editing action, offered to the list stack and the browser
    /// before the field takes it.
    fn palette_edit(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.palette_input(cx) else { return };
        if matches!(p.mode, Mode::Keybinding { .. }) {
            return;
        }
        if self.palette_role(key, false, window, cx) {
            cx.stop_propagation();
        }
    }

    pub(crate) fn invalidate_anything(&mut self) {
        if let Some(p) = self.palette.as_mut().filter(|p| p.mode == Mode::Anything) {
            p.stale = true;
        }
    }

    fn refresh_anything_items(&mut self, cx: &App) {
        let Some(p) = self.palette.as_ref().filter(|p| p.stale && p.mode == Mode::Anything) else { return };
        let items = crate::anything::items(self, p.quick_switch.is_some());
        let p = self.palette.as_mut().unwrap();
        p.stale = false;
        if p.items.iter().map(|i| &i.place).ne(items.iter().map(|i| &i.place)) {
            p.replace_items(items, cx);
        }
    }

    fn sync_rename_step(&mut self, cx: &App) {
        if !self.palette.as_ref().is_some_and(|p| matches!(p.mode, Mode::Rename(Target::Session(_)))) {
            return;
        }
        let restore = self.session_name_restore_binding();
        let p = self.palette.as_mut().unwrap();
        if p.restore_name != restore {
            p.restore_name = restore;
            p.refilter(cx);
        }
    }
}

#[cfg(test)]
mod directory_tests;

#[cfg(test)]
mod tests;
