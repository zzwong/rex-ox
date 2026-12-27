//! The palette's commands, named, ordered and grouped as the Rex Mac app's
//! palette lists them. The rows the Mac reaches only from its menu bar sit
//! in the group they belong to, since this client has no menu bar.

use std::sync::LazyLock;

use crate::{
    ABOUT_REX_OX, QUIT_REX_OX, REX_OX_DIAGNOSTICS,
    actions::{CopyAction, KEY_FORWARD, MODE_ENTER, MODE_EXIT, MODE_EXIT_ALL},
    activity::Grouping,
    copymode::Act,
    host_picker::HostVerb,
    icons::IconName,
    palette::{Action, Glyph, Group, Item, Mode},
    workspace::Command,
};

pub const UNDO_CLOSE_DISCONNECTED: &str = "Not connected to Rex";
pub(crate) const NAVIGATE_BACK: &str = "Navigate Back";
pub(crate) const NAVIGATE_FORWARD: &str = "Navigate Forward";
pub(crate) const TOGGLE_SIDEBAR: &str = "Toggle Sidebar";
pub(crate) const VISIBILITY_ACTION: &str = "client.visibility.toggle";
pub(crate) const QUICK_TERMINAL_ACTION: &str = "client.quick_terminal.toggle";
pub(crate) const INSTALL_AND_RELAUNCH: &str = "client.update.install";
pub(crate) const RELAUNCH_WHEN_IDLE: &str = "client.update.accept_when_idle";
pub(crate) const MOVE_TAB_TO_SESSION: &str = "Move Tab to Session…";
pub(crate) const SHOW_TAB_WINDOW: &str = "Show Tab in Its Own Window";
pub(crate) const RESTORE_TAB_WINDOW: &str = "Restore to This Window";
pub(crate) const SHOW_TAB_WINDOW_ACTION: &str = "client.tab.show_in_own_window";
pub(crate) const RESTORE_TAB_WINDOW_ACTION: &str = "client.tab.restore_to_this_window";
pub(crate) const SHOW_PANE_WINDOW: &str = "Show Pane in Its Own Window";
pub(crate) const SHOW_PANE_WINDOW_ACTION: &str = "client.pane.show_in_own_window";

/// Names outside menus and palette rows don't signal a second step.
pub(crate) fn without_ellipsis(title: &str) -> &str {
    title.strip_suffix('…').or_else(|| title.strip_suffix("...")).unwrap_or(title)
}

/// Something this client does: a palette row, an action other clients and
/// key bindings reach by name, or both. A name or a shortcut ID finds its
/// entry; the title is only shown, so renaming a row changes nothing a
/// binding or another client relies on.
#[derive(Clone, Debug)]
pub struct Entry {
    /// What `client.keymap` declares and bindings name: the Mac app's name
    /// where it has one. `None` for a row nothing reaches by name.
    pub name: Option<&'static str>,
    pub title: String,
    /// The Mac app's title for the action where the row's differs.
    pub declared_title: Option<&'static str>,
    pub keywords: Option<&'static str>,
    /// The category `client.keymap` declares, independent of the palette group.
    pub category: Option<&'static str>,
    pub run: Run,
    /// Whether holding a shortcut for this action runs it again.
    pub repeats: bool,
    /// The Settings > Shortcuts entry that binds it, by ID.
    pub shortcut: Option<&'static str>,
    /// Whether the palette lists it.
    pub row: bool,
    /// The argument picker, if the palette opens one instead of running the action.
    pub palette_step: Option<Mode>,
    pub scope: Scope,
    /// The palette group its rows are listed in.
    pub group: Group,
}

/// Whether `client.perform` may run an action and, if so, what its
/// `session_id` and `block_id` must name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// The window, not a session's tabs or panes: lists, settings, the
    /// sidebar, switching sessions. A request's session and block don't
    /// apply.
    App,
    /// An action only a user at the window may invoke, not a remote request
    /// or a returned script action.
    LocalOnly,
    /// Refused by ordinary Remote Control, without changing which other
    /// invocation paths can use the action.
    Refused(&'static str),
    /// Key forwarding takes a key event, not a Remote Control request.
    KeyOnly,
    /// The shown session's tabs or layout, not one pane.
    Session,
    /// One pane: the focused one, or another a request names. Its command
    /// acts on `Workspace::target_block`.
    Pane,
    /// The focused pane, and no other.
    Focused,
    /// Refuse until the registry assigns a policy.
    #[default]
    Unclassified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fold {
    Collapse,
    Expand,
    CollapseOthers,
}

impl Fold {
    fn command(self) -> Command {
        match self {
            Self::Collapse => Command::CollapseSession,
            Self::Expand => Command::ExpandSession,
            Self::CollapseOthers => Command::CollapseOtherSessions,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Run {
    Command(Command),
    /// Takes `{"direction": d}` and runs the entry named `{name}.{d}`, so
    /// the directions are those entries' and no list of its own.
    Direction,
    ResizePane,
    SendKey,
    /// Enters the mode its `name` argument names.
    EnterMode,
    /// Shows the session its `session_id` argument names.
    SelectSession,
    /// Folds sidebar rows for the shown session or the one `session_id` names.
    FoldSession(Fold),
    /// Leaves a keymap mode, on the workspace's mode stack.
    Mode,
    /// Sends a key bound to a Lua function to `client.key`.
    Forward,
    /// Protocol-only action: bindings must not open desktop targets.
    OpenUrl,
    /// Decodes the arguments of an action that runs in copy mode.
    CopyMode(CopyAction),
    /// Asks which host, or takes `{"host": h}`, a host's name or address,
    /// and acts on that one without asking.
    Host(HostVerb),
    /// Sets mute with `muted`, or toggles it. Takes a `window_id` or uses the tab in front.
    MuteTab,
    /// Sets unread with `unread`, or toggles it. Takes `window_id`, the tab holding
    /// `block_id`, or the tab in front if neither is given.
    TabUnread,
    /// Shows the tab its `index` argument numbers, counting from 1.
    GoToTab,
    /// Scrolls the focused pane by its integer `count` of rows.
    ScrollLines,
    /// Scrolls the focused pane by its `count` of pages, such as `0.5`.
    ScrollPages,
    /// Moves every pane of the tab its `window_id` argument names into the
    /// tab in front.
    MoveIntoCurrentTab,
    /// Takes an optional `window_id` in the shown session.
    TabWindow {
        restore: bool,
    },
    /// Opens the picker or applies the theme `name` names.
    ChangeTheme,
    /// Opens the import dialog, optionally prefilled from `path`.
    ImportTheme,
    /// Toggles the effective appearance or sets the requested `mode`.
    SwitchAppearance,
    /// Changes the setting the entry's name names, to its `value` argument
    /// or as its palette row does. See `setting_actions`.
    Setting,
}

impl Entry {
    fn row(title: &str, cmd: Command) -> Self {
        Self::run_row(title, Run::Command(cmd))
    }

    fn run_row(title: &str, run: Run) -> Self {
        Self {
            name: None,
            title: title.to_owned(),
            declared_title: None,
            keywords: None,
            category: None,
            run,
            repeats: false,
            shortcut: None,
            row: true,
            palette_step: None,
            scope: Scope::default(),
            group: Group::default(),
        }
    }

    fn hidden(name: &'static str, title: &str, run: Run) -> Self {
        Self {
            name: Some(name),
            title: title.to_owned(),
            declared_title: None,
            keywords: None,
            category: None,
            run,
            repeats: false,
            shortcut: None,
            row: false,
            palette_step: None,
            scope: Scope::default(),
            group: Group::default(),
        }
    }

    fn named(self, name: &'static str) -> Self {
        Self { name: Some(name), ..self }
    }

    fn repeats(self) -> Self {
        Self { repeats: true, ..self }
    }

    fn shortcut(self, id: &'static str) -> Self {
        Self { shortcut: Some(id), ..self }
    }

    fn declared_as(self, title: &'static str) -> Self {
        Self { declared_title: Some(title), ..self }
    }

    fn with_search_metadata(self, category: &'static str, keywords: &'static str) -> Self {
        Self { category: Some(category), keywords: Some(keywords), ..self }
    }

    fn app(self) -> Self {
        Self { scope: Scope::App, ..self }
    }

    fn session(self) -> Self {
        Self { scope: Scope::Session, ..self }
    }

    fn pane(self) -> Self {
        Self { scope: Scope::Pane, ..self }
    }

    fn focused(self) -> Self {
        Self { scope: Scope::Focused, ..self }
    }

    fn local_only(self) -> Self {
        Self { scope: Scope::LocalOnly, ..self }
    }

    fn refused(self, reason: &'static str) -> Self {
        Self { scope: Scope::Refused(reason), ..self }
    }

    /// What the entry runs given no arguments, which is what its palette
    /// row and its shortcut run.
    pub fn command(&self) -> Option<Command> {
        match &self.run {
            Run::Command(cmd) => Some(cmd.clone()),
            Run::Host(verb) => Some(Command::Host(*verb, None)),
            Run::MuteTab => Some(Command::ToggleMuteTab(None)),
            Run::TabUnread => Some(Command::MarkTabUnread(None)),
            Run::TabWindow { restore: false } => Some(Command::ShowTabWindow(None)),
            Run::TabWindow { restore: true } => Some(Command::RestoreTabWindow(None)),
            Run::FoldSession(verb) => Some(verb.command()),
            Run::ChangeTheme => Some(Command::ChooseTheme),
            Run::ImportTheme => Some(Command::ImportTheme),
            Run::SwitchAppearance => Some(Command::SwitchAppearance),
            Run::Setting => self.name.map(|name| Command::Setting(name, None)),
            // A mode the server's keymap put the window in, which Settings can
            // bind as it binds any other action.
            Run::Mode => match self.name {
                Some(MODE_EXIT) => Some(Command::ModeExit),
                Some(MODE_EXIT_ALL) => Some(Command::ModeExitAll),
                _ => None,
            },
            Run::Direction
            | Run::ResizePane
            | Run::SendKey
            | Run::EnterMode
            | Run::SelectSession
            | Run::Forward
            | Run::OpenUrl
            | Run::CopyMode(..)
            | Run::GoToTab
            | Run::ScrollLines
            | Run::ScrollPages
            | Run::MoveIntoCurrentTab => None,
        }
    }

    /// The title `client.keymap` declares.
    pub fn declared_title(&self) -> &str {
        self.declared_title.unwrap_or(&self.title)
    }
}

/// Every entry, the rows in palette order: the Mac palette's order and its
/// groups, with each row only this client lists in the group it belongs to.
/// A new row is one line here, with its `Command` and the arm in the
/// workspace that runs it.
fn registry() -> Vec<Entry> {
    use Scope::{App, Refused};

    let row = Entry::row;
    let host = |title: &str, verb| Entry { run: Run::Host(verb), ..row(title, Command::Host(verb, None)).app() };
    let fold = |title: &str, verb: Fold| Entry { run: Run::FoldSession(verb), ..row(title, verb.command()).session() };
    let set = |scope, name: &str| crate::setting_actions::find(name).unwrap_or_else(|| panic!("{name}")).entry(scope);
    let sessions = [
        row("Change Session…", Command::OpenSessions)
            .app()
            .named("session.switch")
            .with_search_metadata("Session", "session switch jump go")
            .shortcut("app.sessions"),
        row("Rename Session", Command::RenameSession)
            .session()
            .named("session.rename")
            .with_search_metadata("Session", "rename session name title")
            .shortcut("session.rename"),
        row("Rename Tab", Command::RenameTab)
            .session()
            .named("client.tab.rename")
            .with_search_metadata("Tab", "rename tab window name title")
            .shortcut("tab.rename"),
        host("Switch Host", HostVerb::Switch)
            .named("client.host.switch")
            .with_search_metadata("Host", "host remote machine server switch go")
            .shortcut("client.host.switch"),
        row("Add Remote Host…", Command::AddRemoteHost)
            .app()
            .named("client.host.add")
            .with_search_metadata("Host", "host remote add server machine url http https connect")
            .shortcut("client.host.add"),
        host("Connect Host…", HostVerb::Connect)
            .named("client.host.connect")
            .with_search_metadata("Host", "connect resume start online turn on wake host remote server machine")
            .shortcut("client.host.connect"),
        host("Disconnect Host…", HostVerb::Disconnect)
            .named("client.host.disconnect")
            .with_search_metadata("Host", "disconnect pause stop offline turn off sleep host remote server machine")
            .shortcut("client.host.disconnect"),
        host("Remove Host…", HostVerb::Remove)
            .named("client.host.remove")
            .with_search_metadata("Host", "remove forget delete disconnect host remote server machine")
            .shortcut("client.host.remove"),
        row("Forward Port…", Command::ForwardPort)
            .session()
            .named("client.host.forward_port")
            .with_search_metadata(
                "Host",
                "port forward forwarding tunnel localhost open browser ssh -L local remote host",
            )
            .shortcut("client.host.forward_port"),
        row("Close Port Forward…", Command::ClosePortForward)
            .session()
            .named("client.host.close_port_forward")
            .with_search_metadata(
                "Host",
                "port forward forwarding tunnel close stop disable remove end kill cancel unforward",
            )
            .shortcut("client.host.close_port_forward"),
        row("New Session", Command::NewSession)
            .app()
            .named("session.new")
            .with_search_metadata("Session", "create session add")
            .shortcut("session.new"),
        host("New Session on Host…", HostVerb::NewSession)
            .named("session.new.on_host")
            .with_search_metadata("Session", "create session add host remote server machine choose")
            .shortcut("session.new_on_host"),
        row("New Tab", Command::NewTab)
            .session()
            .named("client.tab.new")
            .with_search_metadata("Tab", "create tab window add")
            .shortcut("tab.new"),
        row("Go to Directory…", Command::GoToDirectory)
            .focused()
            .named("pane.go_to_directory")
            .with_search_metadata("Pane", "go to directory folder path cd new tab open navigate")
            .shortcut("session.go_to_directory"),
        row("Go to Anything…", Command::OpenAnything)
            .app()
            .named("pane.go_to")
            .with_search_metadata(
                "Pane",
                "go to anything pane block tab session agent jump switch navigate find search tree overview",
            )
            .shortcut("app.anything"),
        Entry::hidden("pane.view_activity", "View Activity", Run::Command(Command::ViewActivity))
            .declared_as("View Activity…")
            .app()
            .with_search_metadata(
                "Pane",
                "view activity active working blocked failed done agents programs status priority",
            )
            .shortcut("pane.view_activity"),
        row("New Window", Command::NewWindow)
            .app()
            .named("client.window.new")
            .with_search_metadata("Window", "create workspace window")
            .shortcut("app.window_new"),
        row("Move Tab to New Window", Command::MoveTabToNewWindow)
            .session()
            .named("client.tab.move_to_new_window")
            .with_search_metadata("Tab", "move tab new window tear off detach separate pop out own")
            .shortcut("client.tab.move_to_new_window"),
        row("Move Tab to Previous Session", Command::MoveTabToSession(false))
            .session()
            .named("client.tab.move_to_previous_session")
            .repeats()
            .with_search_metadata("Tab", "move tab previous session back up transfer send")
            .shortcut("client.tab.move_to_previous_session"),
        row("Move Tab to Next Session", Command::MoveTabToSession(true))
            .session()
            .named("client.tab.move_to_next_session")
            .repeats()
            .with_search_metadata("Tab", "move tab next session forward down transfer send")
            .shortcut("client.tab.move_to_next_session"),
        row(MOVE_TAB_TO_SESSION, Command::MoveTabToChosenSession)
            .session()
            .named("client.tab.move_to_session")
            .with_search_metadata("Tab", "move tab choose destination session transfer send")
            .shortcut("client.tab.move_to_session"),
        row("Float Tab", Command::FloatTab(None))
            .session()
            .named("client.tab.float")
            .with_search_metadata("Tab", "float tab floating pane overlay")
            .shortcut("client.tab.float"),
        row("Show Previous Tab", Command::PrevTab)
            .session()
            .named("client.tab.previous")
            .repeats()
            .with_search_metadata("Tab", "cycle tab window back")
            .shortcut("tab.prev"),
        row("Show Next Tab", Command::NextTab)
            .session()
            .named("client.tab.next")
            .repeats()
            .with_search_metadata("Tab", "cycle tab window forward")
            .shortcut("tab.next"),
        row("Move Tab Backward", Command::MoveTab(false))
            .session()
            .named("client.tab.move.backward")
            .repeats()
            .with_search_metadata("Tab", "move tab window reorder left up earlier")
            .shortcut("client.tab.move.backward"),
        row("Move Tab Forward", Command::MoveTab(true))
            .session()
            .named("client.tab.move.forward")
            .repeats()
            .with_search_metadata("Tab", "move tab window reorder right down later")
            .shortcut("client.tab.move.forward"),
        row("Move Session Up", Command::MoveSession(false))
            .session()
            .named("session.move.up")
            .shortcut("session.move.up"),
        row("Move Session Down", Command::MoveSession(true))
            .session()
            .named("session.move.down")
            .shortcut("session.move.down"),
        Entry { run: Run::MuteTab, ..row("Mute Tab", Command::ToggleMuteTab(None)).session() }
            .named("client.tab.mute")
            .with_search_metadata("Tab", "mute unmute silence quiet tab sound notification alert badge")
            .shortcut("client.tab.mute"),
        Entry { run: Run::TabUnread, ..row("Mark as Unread", Command::MarkTabUnread(None)).session() }
            .named("client.tab.unread")
            .with_search_metadata("Tab", "mark unread read tab pane later remind come back dot flag inbox")
            .shortcut("tab.unread"),
        row("Close Tab", Command::CloseCurrentTab)
            .session()
            .named("client.tab.close")
            .with_search_metadata("Tab", "close tab window")
            .shortcut("tab.close"),
        row("Close Other Tabs", Command::CloseOtherTabs)
            .session()
            .named("client.tab.close_others")
            .with_search_metadata("Tab", "close other tabs windows kill only keep")
            .shortcut("client.tab.close_others"),
        row("Previous Session", Command::CycleSession(false))
            .app()
            .named("session.previous")
            .repeats()
            .with_search_metadata("Session", "cycle session back")
            .shortcut("session.previous"),
        row("Next Session", Command::CycleSession(true))
            .app()
            .named("session.next")
            .repeats()
            .with_search_metadata("Session", "cycle session forward")
            .shortcut("session.next"),
        row("Refresh Sessions", Command::RefreshSessions)
            .app()
            .named("session.refresh")
            .with_search_metadata("Session", "reload sync sessions")
            .shortcut("session.refresh"),
        fold("Collapse Session", Fold::Collapse)
            .named("session.collapse")
            .with_search_metadata("Session", "collapse fold hide session sidebar tabs")
            .shortcut("session.collapse"),
        fold("Expand Session", Fold::Expand)
            .named("session.expand")
            .with_search_metadata("Session", "expand unfold show open session sidebar tabs")
            .shortcut("session.expand"),
        fold("Collapse Other Sessions", Fold::CollapseOthers)
            .named("session.collapse_others")
            .with_search_metadata("Session", "collapse fold hide other all sessions sidebar focus")
            .shortcut("session.collapse_others"),
        row("Close Session", Command::CloseSession)
            .session()
            .named("session.close")
            .with_search_metadata("Session", "close kill destroy delete session")
            .shortcut("session.close"),
        // The client's undo history spans sessions.
        row("Undo Close", Command::UndoClose)
            .app()
            .named("session.undo_close")
            .with_search_metadata("Session", "undo close reopen restore closed pane split tab")
            .shortcut("session.undo_close"),
        row("Close Window", Command::CloseWindow)
            .app()
            .named("client.window.close")
            .with_search_metadata("Window", "close workspace window")
            .shortcut("app.window_close"),
        row("Enter Full Screen", Command::ToggleFullScreen)
            .app()
            .named("client.window.fullscreen.toggle")
            .with_search_metadata("Window", "full screen fullscreen enter exit window")
            .declared_as("Toggle Full Screen")
            .shortcut("app.fullscreen"),
        row(ABOUT_REX_OX, Command::About).app().named("client.about").shortcut("client.about"),
        row("Install Update and Relaunch", Command::InstallAndRelaunch)
            .local_only()
            .named(INSTALL_AND_RELAUNCH)
            .shortcut(INSTALL_AND_RELAUNCH),
        row("Relaunch when Idle", Command::RelaunchWhenIdle)
            .local_only()
            .named(RELAUNCH_WHEN_IDLE)
            .shortcut(RELAUNCH_WHEN_IDLE),
        row("Rex Help", Command::Help).app().named("client.help").shortcut("client.help"),
        row(QUIT_REX_OX, Command::Quit).app().named("client.quit").shortcut("app.quit"),
    ];
    let panes = [
        row("Split Pane Left", Command::SplitLeft)
            .pane()
            .named("pane.split.left")
            .with_search_metadata("Pane", "pane split terminal divide new left")
            .shortcut("pane.split_left"),
        row("Split Pane Right", Command::SplitRight)
            .pane()
            .named("pane.split.right")
            .with_search_metadata("Pane", "pane split terminal divide new right")
            .shortcut("pane.split_right"),
        row("Split Pane Up", Command::SplitUp)
            .pane()
            .named("pane.split.up")
            .with_search_metadata("Pane", "pane split terminal divide new above up")
            .shortcut("pane.split_up"),
        row("Split Pane Down", Command::SplitDown)
            .pane()
            .named("pane.split.down")
            .with_search_metadata("Pane", "pane split terminal divide new below down")
            .shortcut("pane.split_down"),
        row("Split Pane Best Fit", Command::SplitBestFit)
            .pane()
            .named("pane.split.auto")
            .with_search_metadata("Pane", "pane split terminal divide new automatic best fit")
            .shortcut("pane.split_auto"),
        row("Float Pane", Command::FloatPane)
            .pane()
            .named("pane.float")
            .with_search_metadata("Pane", "pane float floating window dock undock detach overlay pop out tile")
            .shortcut("pane.float"),
        row("New Floating Pane", Command::NewFloat)
            .session()
            .named("pane.new_floating")
            .with_search_metadata(
                "Pane",
                "pane new create open float floating window terminal overlay popup scratchpad",
            )
            .shortcut("pane.new_floating"),
        row("Minimize Floating Window", Command::MinimizePane)
            .pane()
            .named("pane.minimize_floating")
            .with_search_metadata(
                "Pane",
                "pane floating window hide show toggle minimize minimise restore taskbar capsule stash scratchpad",
            )
            .shortcut("pane.minimize_floating"),
        row("Minimize Floating Windows", Command::MinimizeFloats)
            .session()
            .named("pane.minimize_all_floating")
            .with_search_metadata(
                "Pane",
                "pane floating windows all hide show toggle minimize minimise restore taskbar capsule stash scratchpad",
            )
            .shortcut("pane.minimize_all_floating"),
        row("Zoom Pane", Command::Zoom)
            .pane()
            .named("pane.zoom")
            .with_search_metadata("Pane", "pane zoom maximize restore terminal")
            .shortcut("pane.zoom"),
        row("Focus Pane Left", Command::Focus("left"))
            .focused()
            .named("pane.focus.left")
            .repeats()
            .with_search_metadata("Pane", "pane focus navigate left")
            .shortcut("pane.focus_left"),
        row("Focus Pane Right", Command::Focus("right"))
            .focused()
            .named("pane.focus.right")
            .repeats()
            .with_search_metadata("Pane", "pane focus navigate right")
            .shortcut("pane.focus_right"),
        row("Focus Pane Up", Command::Focus("up"))
            .focused()
            .named("pane.focus.up")
            .repeats()
            .with_search_metadata("Pane", "pane focus navigate up above")
            .shortcut("pane.focus_up"),
        row("Focus Pane Down", Command::Focus("down"))
            .focused()
            .named("pane.focus.down")
            .repeats()
            .with_search_metadata("Pane", "pane focus navigate down below")
            .shortcut("pane.focus_down"),
        row("Focus Previous Pane", Command::CyclePane(false))
            .focused()
            .named("pane.focus_previous")
            .repeats()
            .with_search_metadata("Pane", "pane focus previous back")
            .shortcut("pane.focus_previous"),
        row("Focus Next Pane", Command::CyclePane(true))
            .focused()
            .named("pane.focus_next")
            .repeats()
            .with_search_metadata("Pane", "pane focus next forward")
            .shortcut("pane.focus_next"),
        row("Move Pane Left", Command::MovePane("left"))
            .pane()
            .named("pane.move.left")
            .repeats()
            .with_search_metadata("Pane", "pane move swap rearrange left")
            .shortcut("pane.move.left"),
        row("Move Pane Right", Command::MovePane("right"))
            .pane()
            .named("pane.move.right")
            .repeats()
            .with_search_metadata("Pane", "pane move swap rearrange right")
            .shortcut("pane.move.right"),
        row("Move Pane Up", Command::MovePane("up"))
            .pane()
            .named("pane.move.up")
            .repeats()
            .with_search_metadata("Pane", "pane move swap rearrange up above")
            .shortcut("pane.move.up"),
        row("Move Pane Down", Command::MovePane("down"))
            .pane()
            .named("pane.move.down")
            .repeats()
            .with_search_metadata("Pane", "pane move swap rearrange down below")
            .shortcut("pane.move.down"),
        row("Move Pane to Tab…", Command::MovePaneToTab)
            .pane()
            .named("pane.move_to_tab")
            .with_search_metadata("Pane", "pane block move tab window send other existing join")
            .shortcut("pane.move_to_tab"),
        row("Move Pane to New Tab", Command::MovePaneToNewTab)
            .pane()
            .named("pane.move_to_new_tab")
            .with_search_metadata("Pane", "pane block move new window tab detach split")
            .shortcut("pane.move_to_new_tab"),
        row("Balance Splits", Command::BalanceSplits)
            .session()
            .named("pane.balance")
            .with_search_metadata("Pane", "pane split balance equalize equalise evenly distribute resize layout")
            .shortcut("pane.balance"),
        row("Close Pane", Command::ClosePane)
            .pane()
            .named("pane.close")
            .with_search_metadata("Pane", "pane close remove terminal")
            .shortcut("pane.close"),
        row("Close Other Panes", Command::CloseOtherPanes)
            .focused()
            .named("pane.close_others")
            .with_search_metadata("Pane", "close other panes kill only keep focused")
            .shortcut("pane.close_others"),
        row(NAVIGATE_BACK, Command::NavigateBack)
            .app()
            .named("client.navigate.back")
            .repeats()
            .with_search_metadata("Pane", "navigate back history browser previous next pane tab session")
            .shortcut("app.navigate_back"),
        row(NAVIGATE_FORWARD, Command::NavigateForward)
            .app()
            .named("client.navigate.forward")
            .repeats()
            .with_search_metadata("Pane", "navigate forward history browser previous next pane tab session")
            .shortcut("app.navigate_forward"),
        row("Find…", Command::Find)
            .focused()
            .named("client.find.open")
            .with_search_metadata("Find", "find search text scrollback highlight")
            .shortcut("find.open"),
        row("Find Next", Command::FindNext(true))
            .focused()
            .named("client.find.next")
            .repeats()
            .with_search_metadata("Find", "find search next forward match")
            .shortcut("find.next"),
        row("Find Previous", Command::FindNext(false))
            .focused()
            .named("client.find.previous")
            .repeats()
            .with_search_metadata("Find", "find search previous back match")
            .shortcut("find.previous"),
        row("Jump to Previous Prompt", Command::PromptJump(true))
            .pane()
            .named("client.prompt.previous")
            .repeats()
            .with_search_metadata("Pane", "jump scroll previous prompt command mark shell integration up back history")
            .shortcut("pane.prompt_prev"),
        row("Jump to Next Prompt", Command::PromptJump(false))
            .pane()
            .named("client.prompt.next")
            .repeats()
            .with_search_metadata("Pane", "jump scroll next prompt command mark shell integration down forward")
            .shortcut("pane.prompt_next"),
        row("Scroll Page Up", Command::ScrollPage(true))
            .pane()
            .named("client.scroll.page_up")
            .repeats()
            .with_search_metadata("Pane", "scroll page up back scrollback history")
            .shortcut("client.scroll.page_up"),
        row("Scroll Page Down", Command::ScrollPage(false))
            .pane()
            .named("client.scroll.page_down")
            .repeats()
            .with_search_metadata("Pane", "scroll page down forward scrollback history")
            .shortcut("client.scroll.page_down"),
        row("Scroll to Top", Command::ScrollEdge(true)).pane().named("client.scroll.top").shortcut("client.scroll.top"),
        row("Scroll to Bottom", Command::ScrollEdge(false))
            .pane()
            .named("client.scroll.bottom")
            .shortcut("client.scroll.bottom"),
        // They need a count, so they have no row and no key of their own.
        Entry::hidden("client.scroll.lines", "Scroll by Lines", Run::ScrollLines)
            .pane()
            .repeats()
            .with_search_metadata("Pane", "scroll lines rows line by line up down back forward scrollback history"),
        Entry::hidden("client.scroll.pages", "Scroll by Pages", Run::ScrollPages)
            .pane()
            .repeats()
            .with_search_metadata("Pane", "scroll pages half page fraction up down back forward scrollback history"),
        row("Insert Path…", Command::InsertPath)
            .focused()
            .named("pane.insert_path")
            .with_search_metadata("Pane", "insert path file folder directory cursor type paste complete browse")
            .shortcut("pane.insert_path"),
        row("Insert File…", Command::InsertFile)
            .focused()
            .named("pane.insert_file")
            .with_search_metadata("Pane", "insert file document files finder upload attach send path")
            .shortcut("pane.insert_file"),
        Entry {
            scope: Scope::LocalOnly,
            ..row("Upload to Pane Folder…", Command::UploadToPane).named("pane.upload").shortcut("pane.upload")
        },
        Entry {
            scope: Scope::LocalOnly,
            ..row("Download from Pane…", Command::DownloadFromPane).named("pane.download").shortcut("pane.download")
        },
        row("Rename Pane", Command::RenamePane)
            .pane()
            .named("pane.rename")
            .with_search_metadata("Pane", "rename pane block name title label")
            .shortcut("pane.rename"),
        row(crate::workspace::resume_card::LABEL, Command::ShowProgramResume)
            .refused("Open Program Resume from the workspace to look up arguments.")
            .named("pane.show_program_resume")
            .shortcut("pane.show_program_resume"),
        row("Copy Block ID", Command::CopyPaneId)
            .pane()
            .named("pane.copy_id")
            .with_search_metadata("Pane", "pane block id identifier copy clipboard target agent capture")
            .shortcut("pane.copy_id"),
        row("Paste into Pane", Command::Paste)
            .focused()
            .named("pane.paste")
            .with_search_metadata("Pane", "paste clipboard insert text terminal")
            .shortcut("view.paste"),
        row("Copy from Pane", Command::Copy)
            .focused()
            .named("pane.copy")
            .with_search_metadata("Pane", "copy selection clipboard text terminal")
            .shortcut("view.copy"),
        row("Select All in Pane", Command::SelectAll)
            .pane()
            .named("pane.select_all")
            .with_search_metadata("Pane", "select all selection text terminal scrollback")
            .shortcut("view.select_all"),
        row("Enter Copy Mode", Command::CopyMode)
            .pane()
            .named("pane.copy_mode.enter")
            .with_search_metadata("Pane", "copy mode vim vi tmux keyboard select scrollback visual yank cursor")
            .shortcut("view.copy_mode"),
        row("Clear Terminal", Command::ClearTerminal).local_only().shortcut("pane.clear_terminal"),
        row("Reset Terminal", Command::ResetTerminal).local_only().shortcut("pane.reset_terminal"),
    ];
    let keys = [
        Entry {
            row: true,
            palette_step: Some(Mode::Modes),
            ..Entry::hidden(MODE_ENTER, "Enter Mode…", Run::EnterMode)
                .with_search_metadata("Keys", "mode enter key table prefix resize modal")
                .declared_as("Enter Mode")
                .app()
                .shortcut(MODE_ENTER)
        },
        Entry::run_row("Change Theme", Run::ChangeTheme)
            .app()
            .named("client.theme.change")
            .with_search_metadata("View", "theme colour color scheme palette appearance")
            .declared_as("Change Theme…")
            .shortcut("app.themes"),
        // The Mac lists this row but declares no action for it. It is named
        // here the way Import Theme File is, under a name of this client's own.
        row("Migrate theme from Ghostty config", Command::MigrateGhosttyTheme)
            .app()
            .named("client.theme.migrate_ghostty")
            .shortcut("client.theme.migrate_ghostty"),
        Entry::run_row("Import Theme File…", Run::ImportTheme)
            .app()
            .named("client.theme.import")
            .with_search_metadata("View", "theme import ghostty iterm file colour color scheme palette")
            .declared_as("Import Theme File")
            .shortcut("client.theme.import"),
        set(App, "client.setting.interface.appearance.tint"),
        set(App, "client.setting.interface.window.opacity"),
        row("More Opaque Window", Command::MoreOpaque).local_only().shortcut("view.more_opaque"),
        row("More Translucent Window", Command::LessOpaque).local_only().shortcut("view.more_translucent"),
        set(
            Refused("Change Startup Command from the workspace or Settings."),
            crate::setting_actions::STARTUP_COMMAND_ACTION,
        ),
        set(
            Refused("Change New Session Default Folder from the workspace or Settings."),
            crate::setting_actions::NEW_SESSION_DEFAULT_FOLDER_ACTION,
        ),
        set(App, "client.setting.terminal.typography.font"),
        set(App, "client.setting.terminal.typography.size"),
        row("Increase Font Size", Command::TextSize(Some(1.0)))
            .app()
            .named("client.font.increase")
            .repeats()
            .with_search_metadata("View", "terminal font size larger bigger increase zoom text typography")
            .shortcut("view.zoom_in"),
        row("Decrease Font Size", Command::TextSize(Some(-1.0)))
            .app()
            .named("client.font.decrease")
            .repeats()
            .with_search_metadata("View", "terminal font size smaller decrease zoom text typography")
            .shortcut("view.zoom_out"),
        row("Reset Font Size", Command::TextSize(None))
            .app()
            .named("client.font.reset")
            .with_search_metadata("View", "terminal font size reset default original text typography")
            .shortcut("view.zoom_reset"),
        set(App, "client.setting.interface.pane_padding.color"),
        set(App, "client.setting.terminal.selection.foreground"),
        set(App, "client.setting.terminal.selection.background"),
        set(App, "client.setting.terminal.selection.copy_on_select"),
        set(App, "client.setting.terminal.selection.corners"),
        set(App, "client.setting.terminal.advanced_fonts.character_spacing_px"),
        set(App, "client.setting.terminal.advanced_fonts.smoothing"),
        set(App, "client.setting.terminal.advanced_fonts.ligatures"),
        set(App, "client.setting.terminal.advanced_fonts.bold_weight"),
        set(App, "client.setting.terminal.advanced_fonts.bold_italic"),
        set(App, "client.setting.terminal.advanced_fonts.synthesize"),
        set(App, "client.setting.terminal.cursor.style"),
        set(App, "client.setting.terminal.cursor.force"),
        set(App, "client.setting.terminal.cursor.blink"),
        set(App, "client.setting.terminal.cursor.interval"),
        set(App, "client.setting.terminal.cursor.shaders"),
        set(App, "client.setting.terminal.cursor.shader"),
        set(App, "client.setting.interface.panes.density"),
        set(App, "client.setting.interface.splits_focus.autobalance"),
        set(App, "client.setting.interface.splits_focus.focus_follows_mouse"),
        set(App, "client.setting.interface.active_panes.active_border"),
        set(App, "client.setting.interface.active_panes.active_border_color"),
        set(App, "client.setting.interface.active_panes.active_border_opacity"),
        set(App, "client.setting.interface.active_panes.active_border_animation"),
        set(App, "client.setting.interface.active_panes.glow"),
        set(App, "client.setting.interface.toolbar.layout"),
        row("Switch to Vertical Tabs", Command::ToggleToolbarLayout)
            .app()
            .named("client.tab_style.toggle")
            .with_search_metadata("View", "toolbar layout tab style orientation sidebar horizontal vertical view")
            .declared_as("Toggle Toolbar Layout")
            .shortcut("view.toolbar_layout"),
        set(App, "client.setting.terminal.colors.contrast"),
        set(App, "client.setting.interface.panes.headers"),
        set(App, "client.setting.interface.panes.shadows"),
        set(App, "client.setting.interface.panes.progress"),
        set(App, "client.setting.interface.tabs.numbers"),
        set(App, "client.setting.interface.tab_behavior.fill"),
        // A script that can close work must not disable its confirmation.
        set(Scope::LocalOnly, crate::setting_actions::CONFIRM_CLOSE),
        set(App, crate::setting_actions::LAST_TAB_CLOSING_ACTION),
        set(App, "client.setting.interface.toolbar.auto_hide_toolbar"),
        set(App, "client.setting.interface.tabs.count"),
        set(App, "client.setting.interface.tabs.color"),
        set(App, "client.setting.interface.tabs.shell_icon_theme"),
        set(App, "client.setting.notifications.activity.each_process"),
        set(App, "client.setting.interface.window.back_forward_buttons"),
        set(App, "client.setting.interface.window.sidebar_text_size"),
        set(App, "client.setting.interface.window.window_width"),
        set(App, "client.setting.interface.window.sidebar_swipe"),
        set(App, "client.setting.interface.gestures.use_gestures"),
        set(App, "client.setting.interface.keyboard_trackpad.use_gestures"),
        set(App, "client.setting.interface.animation.style"),
        set(App, "client.setting.interface.launch.reopen_last_session"),
        set(App, "client.setting.interface.launch.show_window"),
        set(App, "client.setting.interface.pane_padding.program_background"),
        set(App, "client.setting.interface.active_panes.fade"),
        set(App, "client.setting.interface.active_panes.fade_amount"),
        set(App, "client.setting.interface.inactive_panes.content_opacity"),
        set(App, "client.setting.interface.inactive_panes.surface_opacity"),
        set(App, "client.setting.interface.active_panes.inactive_window"),
        set(App, crate::setting_actions::MINIMIZED_FLOAT_CORNER_ACTION),
        set(App, "client.setting.themes.light.palette"),
        set(App, "client.setting.themes.dark.palette"),
        set(App, "client.setting.themes.light.extended_palette"),
        set(App, "client.setting.themes.dark.extended_palette"),
        set(App, "client.setting.terminal.typography.style"),
        set(App, "client.setting.terminal.typography.weight"),
        set(App, "client.setting.terminal.advanced_fonts.character_spacing"),
        set(App, "client.setting.terminal.advanced_fonts.fallback_fonts"),
        set(App, "client.setting.terminal.typography.line_height"),
        set(App, "client.setting.interface.pane_padding.horizontal"),
        set(App, "client.setting.interface.pane_padding.vertical"),
        set(App, "client.setting.terminal.colors.palette"),
        set(App, "client.setting.terminal.colors.bold_bright"),
        set(App, "client.setting.terminal.keyboard.sequence_hints"),
        set(App, "client.setting.terminal.scrolling.smooth"),
        set(App, "client.setting.terminal.scrolling.momentum"),
        set(App, "client.setting.terminal.resizing.smooth"),
        set(App, "client.setting.terminal.selection.play_animation_on_copy"),
        set(
            Refused("Change Links That Open Apps from the workspace or Settings."),
            crate::setting_actions::CUSTOM_SCHEMES_ACTION,
        ),
        set(App, "client.setting.terminal.links.handling"),
        set(App, "client.setting.terminal.mouse.right_click_menu"),
        set(App, "client.setting.terminal.path_browser.recent_paths"),
        set(App, "client.setting.terminal.titles.prefer_generated"),
        set(App, "client.setting.notifications.overview.position"),
        set(App, "client.setting.notifications.activity.tab_activity"),
        set(App, "client.setting.notifications.activity.system_notifications"),
        set(App, "client.setting.notifications.activity.dock_badge"),
        set(App, "client.setting.notifications.activity.sounds"),
        set(App, "client.setting.notifications.activity.sound_volume"),
        set(App, "client.setting.notifications.activity.idle_in_activity"),
        set(App, "client.setting.notifications.activity.animate_blocked"),
        set(App, "client.setting.notifications.activity.status_working"),
        set(App, "client.setting.notifications.activity.status_blocked"),
        set(App, "client.setting.notifications.activity.status_error"),
        set(App, "client.setting.notifications.activity.status_done"),
        set(App, "client.setting.notifications.macos.terminal_notifications"),
        // The agent socket signs every SSH connection this client makes.
        set(Scope::LocalOnly, crate::setting_actions::SSH_AGENT),
        set(Scope::LocalOnly, crate::setting_actions::SSH_AGENT_SOCKET),
        set(App, "client.setting.developer.experimental.terminal_anchor"),
        set(App, "client.setting.developer.experimental.new_quick_switcher"),
        set(App, "client.setting.developer.mode.enabled"),
        row(TOGGLE_SIDEBAR, Command::ToggleSidebar)
            .app()
            .named("client.sidebar.toggle")
            .with_search_metadata("View", "sidebar collapse expand fold hide show tabs")
            .shortcut("app.sidebar"),
        row("Show Activity", Command::ShowActivity)
            .app()
            .named("client.sidebar.activity.toggle")
            .with_search_metadata(
                "View",
                "activity mode view filter working waiting attention programs status sidebar tabs",
            )
            .declared_as("Toggle Activity")
            .shortcut("app.activity"),
        row("Show Activity by Session", Command::ActivityBy(Grouping::Session))
            .app()
            .named("client.sidebar.activity.by_session")
            .with_search_metadata("View", "activity mode view filter group grouping by session sessions sidebar tabs")
            .shortcut("client.sidebar.activity.by_session"),
        row("Show Activity by Priority", Command::ActivityBy(Grouping::Priority))
            .app()
            .named("client.sidebar.activity.by_priority")
            .with_search_metadata(
                "View",
                "activity mode view filter group grouping by priority blocked failed done working idle sidebar tabs",
            )
            .shortcut("client.sidebar.activity.by_priority"),
        row("Focus Tab Filter", Command::FocusTabFilter)
            .app()
            .named("client.sidebar.filter.focus")
            .with_search_metadata(
                "View",
                "filter search find type query focus keyboard sidebar activity tabs sessions hosts",
            )
            .shortcut("client.sidebar.filter.focus"),
        row("Focus Toolbar Tabs", Command::FocusToolbarTabs)
            .local_only()
            .named("client.toolbar.tabs.focus")
            .with_search_metadata("View", "focus keyboard toolbar tab strip navigation")
            .shortcut("client.toolbar.tabs.focus"),
        row("Reveal Toolbar", Command::RevealToolbar)
            .app()
            .named("client.toolbar.reveal")
            .with_search_metadata("View", "show reveal peek toolbar tab bar title row hover auto-hide hidden view")
            .shortcut("client.toolbar.reveal"),
        row("Reveal Pane Header", Command::RevealHeader)
            .pane()
            .named("client.pane_header.reveal")
            .with_search_metadata("View", "show reveal peek pane header title hover hidden focused pane view")
            .shortcut("client.pane_header.reveal"),
        set(App, "client.setting.interface.appearance.scheme"),
        set(App, "client.setting.interface.appearance.icon_style"),
        Entry::run_row("Switch Appearance Mode", Run::SwitchAppearance)
            .app()
            .named("client.appearance.switch_mode")
            .with_search_metadata("View", "appearance mode light dark toggle color scheme")
            .shortcut("client.appearance.switch_mode"),
        row("Pair Device with QR Code…", Command::PairDevice)
            .app()
            .named("client.pair_device")
            .with_search_metadata("App", "pair device qr code scan iphone ipad ios mobile tailscale connect link")
            .shortcut("client.pair_device"),
        row("Settings", Command::OpenSettings)
            .declared_as("Settings…")
            .app()
            .named("client.settings")
            .with_search_metadata("App", "preferences settings options configure")
            .shortcut("app.settings"),
        Entry::hidden("client.notice.dismiss", "Dismiss Notice", Run::Command(Command::DismissNotice))
            .app()
            .with_search_metadata("App", "dismiss notice banner alert hide")
            .shortcut("client.notice.dismiss"),
        row("Change Shortcut", Command::EditShortcuts)
            .declared_as("Change Shortcut…")
            .app()
            .named("client.shortcuts.edit")
            .with_search_metadata(
                "App",
                "keyboard key binding bindings keybinding keybindings rebind record hotkey shortcut",
            )
            .shortcut("client.shortcuts.edit"),
        row(REX_OX_DIAGNOSTICS, Command::Diagnostics)
            .app()
            .named("client.diagnostics")
            .with_search_metadata("App", "diagnostics logs debug troubleshoot server report")
            .shortcut("client.diagnostics"),
        row("Open Onboarding Session", Command::Onboarding)
            .declared_as("Open Onboarding Session…")
            .app()
            .named("client.onboarding")
            .with_search_metadata(
                "App",
                concat!(
                    "onboarding welcome setup get started tour walkthrough migrate import keybindings ",
                    "theme appearance ghostty tmux zellij agent",
                ),
            )
            .shortcut("client.onboarding"),
        row("Copy Version Info", Command::CopyVersionInfo)
            .app()
            .named("client.version.copy")
            .with_search_metadata("App", "version build number copy clipboard about app server release")
            .shortcut("client.version.copy"),
        row("Copy Debug Info", Command::CopyDebugInfo)
            .app()
            .named("client.debug.copy")
            .with_search_metadata(
                "App",
                concat!(
                    "debug debugging info report copy clipboard diagnostics troubleshoot ",
                    "support bug commit build environment",
                ),
            )
            .shortcut("client.debug.copy"),
        Entry {
            scope: Scope::LocalOnly,
            ..row("Install Rex for Agents", Command::InstallAgents)
                .named("client.agents.setup")
                .with_search_metadata(
                    "App",
                    "rex skill install agent agents coding ai claude code codex cursor copilot gemini hook hooks setup",
                )
                .shortcut("client.agents.setup")
        },
        Entry {
            scope: Scope::LocalOnly,
            ..row("Restart Server…", Command::RestartServer)
                .named("client.server.restart")
                .with_search_metadata(
                    "App",
                    "restart reload relaunch reboot stop start server rex daemon process local",
                )
                .shortcut("client.server.restart")
        },
        row("Copy Config File Path", Command::CopyConfigPath)
            .app()
            .named("client.config.copy_path")
            .with_search_metadata(
                "View",
                concat!(
                    "config configuration file path copy clipboard init.lua lua keybindings ",
                    "shortcuts settings location where",
                ),
            )
            .shortcut("client.config.copy_path"),
        row("Reload Config", Command::ReloadConfig)
            .app()
            .named("client.config.reload")
            .with_search_metadata(
                "View",
                "config configuration reload reread apply init.lua lua keybindings shortcuts settings",
            )
            .shortcut("client.config.reload"),
    ];
    let grouped = |entries: Vec<Entry>, group| entries.into_iter().map(move |e| Entry { group, ..e });
    let mut out: Vec<Entry> = grouped(sessions.into(), Group::Commands)
        .chain(grouped(panes.into(), Group::Pane))
        .chain(grouped(keys.into(), Group::Keys))
        .collect();
    out.extend([
        Entry::hidden(VISIBILITY_ACTION, "Toggle Visibility", Run::Command(Command::ToggleVisibility)).local_only(),
        Entry::hidden("client.palette.toggle", "Command Palette", Run::Command(Command::OpenPalette))
            .declared_as("Command Palette…")
            .with_search_metadata("App", "command palette search commands actions")
            .shortcut("app.palette")
            .app(),
        // The leader has no Mac name, so it binds under its shortcut ID.
        Entry::hidden("app.leader", "Leader Key", Run::Command(Command::Leader)).shortcut("app.leader").app(),
        Entry::hidden("pane.split", "Split Pane", Run::Direction)
            .with_search_metadata("Pane", "pane split terminal divide new")
            .pane()
            .shortcut("pane.split"),
        Entry::hidden("pane.focus", "Focus Pane", Run::Direction)
            .focused()
            .repeats()
            .with_search_metadata("Pane", "pane focus navigate")
            .shortcut("pane.focus"),
        Entry::hidden("pane.move", "Move Pane", Run::Direction)
            .repeats()
            .with_search_metadata("Pane", "pane move swap rearrange")
            .pane()
            .shortcut("pane.move"),
        Entry::hidden("pane.resize", "Resize Pane", Run::ResizePane)
            .focused()
            .repeats()
            .with_search_metadata("Pane", "pane resize grow shrink divider wider narrower taller shorter")
            .shortcut("pane.resize"),
        Entry::hidden("session.select", "Go to Session", Run::SelectSession)
            .with_search_metadata("Session", "session select show jump go identifier id")
            .app()
            .shortcut("session.select"),
        Entry::hidden("client.tab.goto", "Go to Tab", Run::GoToTab)
            .with_search_metadata("Tab", "tab window select number index jump go")
            .session()
            .shortcut("client.tab.goto"),
        Entry::hidden("client.tab.move_into_current", "Move into Current Tab", Run::MoveIntoCurrentTab)
            .session()
            .shortcut("client.tab.move_into_current"),
        Entry::hidden("client.tab.move", "Move Tab", Run::Direction)
            .repeats()
            .with_search_metadata("Tab", "move tab window reorder")
            .session()
            .shortcut("client.tab.move"),
        // Close Pane holds the Mac's key for it and is the row.
        Entry::hidden("client.close", "Close", Run::Command(Command::Close))
            .with_search_metadata("Window", "close pane tab window focused")
            .pane()
            .shortcut("app.close"),
        Entry::hidden(MODE_EXIT, "Exit Mode", Run::Mode)
            .with_search_metadata("Keys", "mode exit leave quit key table escape")
            .app()
            .shortcut("client.mode.exit"),
        Entry::hidden(MODE_EXIT_ALL, "Exit All Modes", Run::Mode)
            .with_search_metadata("Keys", "mode exit leave quit all key table escape")
            .app()
            .shortcut("client.mode.exit_all"),
        Entry::hidden(crate::hints::SHOW_KEY_HINTS, "Show Key Hints", Run::Command(Command::ShowKeyHints))
            .with_search_metadata("Keys", "keys hints which key sequence prefix shortcuts bindings help cheat sheet")
            .app(),
        Entry::hidden("client.list.next", "Highlight Next List Row", Run::Command(Command::HighlightListRow(true)))
            .repeats()
            .with_search_metadata("Keys", "list row item next down move highlight select switcher palette vim j")
            .app(),
        Entry::hidden(
            "client.list.previous",
            "Highlight Previous List Row",
            Run::Command(Command::HighlightListRow(false)),
        )
        .repeats()
        .with_search_metadata("Keys", "list row item previous up move highlight select switcher palette vim k")
        .app(),
        Entry {
            scope: Scope::KeyOnly,
            ..Entry::hidden(KEY_FORWARD, "Send Key to Server", Run::Forward)
                .repeats()
                .with_search_metadata("Pane", "send key forward server script lua binding")
        },
        Entry::hidden(rex_core::open_request::ACTION, "Open URL or File", Run::OpenUrl)
            .refused("Open URLs and files from the server's Rex CLI."),
    ]);
    out.extend(copy_mode());
    out.push(Entry::hidden("pane.send_key", "Send Key", Run::SendKey).focused().repeats());
    out.extend([
        Entry::run_row(SHOW_TAB_WINDOW, Run::TabWindow { restore: false })
            .named(SHOW_TAB_WINDOW_ACTION)
            .session()
            .shortcut(SHOW_TAB_WINDOW_ACTION),
        Entry::run_row(RESTORE_TAB_WINDOW, Run::TabWindow { restore: true })
            .named(RESTORE_TAB_WINDOW_ACTION)
            .session()
            .shortcut(RESTORE_TAB_WINDOW_ACTION),
    ]);
    out.push(
        row(SHOW_PANE_WINDOW, Command::ShowPaneWindow)
            .named(SHOW_PANE_WINDOW_ACTION)
            .with_search_metadata("Pane", "floating pane separate desktop window detach pop out")
            .session()
            .shortcut(SHOW_PANE_WINDOW_ACTION),
    );
    out.push(
        Entry::row("Toggle Quick Terminal", Command::ToggleQuickTerminal)
            .named(QUICK_TERMINAL_ACTION)
            .shortcut(QUICK_TERMINAL_ACTION)
            .local_only()
            .with_search_metadata(
                "App",
                "quick terminal quake dropdown drop down hotkey window global summon toggle_quick_terminal",
            ),
    );
    out
}

/// Copy mode's actions, by the Mac app's names. In copy mode its own keys
/// run them; these are for `init.lua`, scripts and other clients. Copy
/// mode is only ever on the focused pane.
fn copy_mode() -> [Entry; 11] {
    use Scope::Focused;

    let run = |act| Run::Command(Command::InCopyMode(act, None));
    let pick = Run::CopyMode;
    let hidden = |scope, name, title, run| Entry { scope, ..Entry::hidden(name, title, run) };
    [
        hidden(Focused, "pane.copy_mode.exit", "Exit Copy Mode", run(Act::Exit))
            .with_search_metadata("Pane", "copy mode leave cancel quit escape"),
        hidden(Focused, "pane.copy_mode.move", "Move Copy Mode Cursor", pick(CopyAction::Move))
            .repeats()
            .with_search_metadata("Pane", "copy mode cursor motion word line page scroll history paragraph"),
        hidden(Focused, "pane.copy_mode.select", "Select in Copy Mode", pick(CopyAction::Select))
            .with_search_metadata("Pane", "copy mode visual selection character line block rectangle"),
        hidden(Focused, "pane.copy_mode.swap_ends", "Swap Copy Mode Selection Ends", run(Act::SwapEnds))
            .with_search_metadata("Pane", "copy mode selection other end anchor swap"),
        hidden(Focused, "pane.copy_mode.yank", "Yank Copy Mode Selection", run(Act::Yank))
            .with_search_metadata("Pane", "copy mode yank selection clipboard"),
        hidden(Focused, "pane.copy_mode.copy_to_line_end", "Yank to End of Line in Copy Mode", run(Act::YankToLineEnd))
            .with_search_metadata("Pane", "copy mode yank end of line clipboard"),
        hidden(Focused, "pane.copy_mode.search", "Search in Copy Mode", pick(CopyAction::Search))
            .with_search_metadata("Pane", "copy mode search find forward backward"),
        hidden(Focused, "pane.copy_mode.search_again", "Repeat Copy Mode Search", pick(CopyAction::SearchAgain))
            .repeats()
            .with_search_metadata("Pane", "copy mode search next previous match repeat"),
        hidden(Focused, "pane.copy_mode.find", "Find Character in Copy Mode", pick(CopyAction::Find))
            .with_search_metadata("Pane", "copy mode find character line till jump"),
        hidden(Focused, "pane.copy_mode.find_again", "Repeat Copy Mode Character Find", pick(CopyAction::FindAgain))
            .repeats()
            .with_search_metadata("Pane", "copy mode find character repeat reverse"),
        hidden(Focused, "pane.copy_mode.count", "Type Copy Mode Count", pick(CopyAction::Count))
            .with_search_metadata("Pane", "copy mode count repeat number prefix"),
    ]
}

static REGISTRY: LazyLock<Vec<Entry>> = LazyLock::new(registry);

pub fn entries() -> &'static [Entry] {
    &REGISTRY
}

/// Whether repeating a shortcut for this command should run it again.
pub fn repeats(cmd: &Command) -> bool {
    let cmd = match cmd {
        Command::FocusNoWrap(direction) => Command::Focus(direction),
        _ => cmd.clone(),
    };
    entries().iter().any(|entry| entry.repeats && entry.command().as_ref() == Some(&cmd))
}

/// The entry a Settings > Shortcuts ID binds.
///
/// An ID can carry the value an action's argument takes, as
/// `client.tab.goto=1`, which is how the page lists an action that needs an
/// argument once per value it can take.
pub fn by_shortcut(id: &str) -> Option<&'static Entry> {
    entries().iter().find(|e| e.shortcut == Some(split_shortcut_id(id).0))
}

pub(crate) fn shortcut_available(id: &str) -> bool {
    // Keep the same inventory across settings reads and saves. Both the selected
    // and the earlier tarball support relaunch after a release switch.
    static RELAUNCH: LazyLock<bool> = LazyLock::new(|| crate::updates::RunningCopy::detect().can_relaunch());
    !matches!(id, INSTALL_AND_RELAUNCH | RELAUNCH_WHEN_IDLE) || *RELAUNCH
}

/// An action's ID and the value its argument takes, if the ID names one.
pub fn split_shortcut_id(id: &str) -> (&str, Option<&str>) {
    match id.split_once('=') {
        Some((base, value)) => (base, Some(value)),
        None => (id, None),
    }
}

/// What an ID runs: the action itself, or the action with the argument its
/// ID names.
pub fn shortcut_command(id: &str) -> Option<Command> {
    let (base, value) = split_shortcut_id(id);
    let entry = by_shortcut(base)?;
    match (&entry.run, value) {
        (Run::Setting, None) if crate::setting_actions::find(entry.name?)?.requires_text_argument() => None,
        (_, None) => entry.command(),
        (Run::GoToTab, Some(index)) => index.parse::<usize>().ok().map(Command::GoToTabNumber),
        (Run::Setting, Some(value)) => Some(Command::Setting(entry.name?, Some(serde_json::json!(value)))),
        _ => None,
    }
}

/// The name of the argument an ID's value fills, as Settings > Shortcuts
/// shows it beneath its action: `index: 2`, `value: dark`.
pub fn shortcut_argument(id: &str) -> Option<&'static str> {
    let (base, value) = split_shortcut_id(id);
    value?;
    match &by_shortcut(base)?.run {
        Run::GoToTab => Some("index"),
        Run::Setting => Some("value"),
        Run::CopyMode(action) => Some(action.argument()),
        _ => None,
    }
}

/// The action a binding for an ID performs for the server: the name
/// `client.keymap` knows, and the arguments its ID names.
pub fn shortcut_action(id: &str) -> Option<(&'static str, Option<serde_json::Value>)> {
    let (base, value) = split_shortcut_id(id);
    let entry = by_shortcut(base)?;
    let name = entry.name?;
    match (value, &entry.run) {
        (None, Run::Setting) if crate::setting_actions::find(name)?.requires_text_argument() => None,
        (None, _) => Some((name, None)),
        (Some(index), Run::GoToTab) => Some((name, Some(serde_json::json!({"index": index.parse::<u64>().ok()?})))),
        (Some(value), Run::Setting) => {
            let value = crate::setting_actions::find(name)?.shortcut_value(value);
            Some((name, Some(serde_json::json!({"value": value}))))
        }
        _ => None,
    }
}

/// The Settings > Shortcuts ID that binds `cmd`, if an entry has one.
pub fn shortcut_for(cmd: &Command) -> Option<&'static str> {
    entries().iter().find(|e| e.shortcut.is_some() && e.command().as_ref() == Some(cmd)).and_then(|e| e.shortcut)
}

/// The name **Settings > Shortcuts** has for `cmd`.
pub(crate) fn shortcut_title(cmd: &Command) -> Option<&'static str> {
    Some(without_ellipsis(&by_shortcut(shortcut_for(cmd)?)?.title))
}

fn command_icon(entry: &Entry) -> IconName {
    use Command::*;
    match &entry.run {
        Run::ChangeTheme | Run::ImportTheme => IconName::Palette,
        Run::Setting => IconName::SlidersHorizontal,
        Run::Host(HostVerb::NewSession) => crate::icons::NEW_SESSION,
        Run::Host(_) => IconName::Globe,
        Run::Command(command) => match command {
            RenameSession | RenameTab | RenamePane => IconName::Pencil,
            AddRemoteHost => IconName::Server,
            ForwardPort => IconName::Plug,
            ClosePortForward => IconName::X,
            NewSession => crate::icons::NEW_SESSION,
            NewTab => crate::icons::NEW_TAB,
            NewWindow => crate::icons::NEW_WINDOW,
            NewFloat => crate::icons::NEW_PANE,
            GoToDirectory => IconName::FolderOpen,
            OpenAnything => IconName::Search,
            MoveTabToNewWindow | MoveTabToSession(_) | MoveTabToChosenSession => IconName::Move,
            SplitUp | SplitDown => IconName::Rows2,
            SplitLeft | SplitRight => IconName::Columns2,
            Copy => IconName::Copy,
            Paste => IconName::ClipboardPaste,
            OpenSettings => IconName::Settings,
            Zoom => IconName::Maximize2,
            _ => match entry.category {
                Some("Session") => IconName::Layers2,
                Some("Pane") => IconName::Terminal,
                Some("Tab" | "Window") => IconName::AppWindow,
                Some("Find") => IconName::Search,
                Some("View") => IconName::PanelLeft,
                _ => IconName::Command,
            },
        },
        _ => IconName::Command,
    }
}

/// Every entry's rows in palette order, each in its entry's group, as they
/// read with these settings.
pub fn commands(keys: &crate::keybind::Keymap, settings: &crate::settings::Settings) -> Vec<Item> {
    entries()
        .iter()
        .filter(|e| e.row)
        // An experimental row waits for Developer Mode, as its row in
        // Settings does.
        .filter(|e| {
            e.name.and_then(crate::setting_actions::find).is_none_or(|d| {
                !crate::setting_actions::DEVELOPER_ONLY_FIELDS.contains(&d.field) || settings.developer_mode
            })
        })
        .flat_map(|e| {
            let item = |title: &str, action| Item {
                keywords: e.keywords.unwrap_or_default().to_owned(),
                ..Item::new(title, action)
            };
            let items = match (&e.palette_step, &e.run, e.name.and_then(crate::setting_actions::find)) {
                (Some(mode), ..) => vec![item(&e.title, Action::OpenStep(mode.clone()))],
                (_, Run::Setting, Some(decl)) => decl.rows(keys, settings),
                _ => e.command().map_or_else(Vec::new, |cmd| {
                    let title = row_title(e, &cmd, settings);
                    let keys = keys.hint(&cmd);
                    // The layout can change again before a palette choice is dispatched.
                    let action = match cmd {
                        Command::ToggleToolbarLayout => Action::SetTabLayout(settings.toolbar_layout.flipped()),
                        _ => Action::Run(cmd),
                    };
                    vec![Item { keys, ..item(title, action) }]
                }),
            };
            items.into_iter().map(|i| {
                let glyph = if i.glyph == Glyph::None { Glyph::Icon(command_icon(e)) } else { i.glyph };
                Item { group: e.group, glyph, ..i }
            })
        })
        .collect()
}

/// A row's title where it reads differently with some settings.
fn row_title<'a>(e: &'a Entry, cmd: &Command, s: &crate::settings::Settings) -> &'a str {
    match cmd {
        Command::ToggleToolbarLayout if s.toolbar_layout.has_sidebar() => "Switch to Horizontal Tabs",
        _ => &e.title,
    }
}

/// Whether choosing the command opens another list inside the palette,
/// which its row shows with a chevron.
pub fn opens_list(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::OpenSessions
            | Command::OpenAnything
            | Command::ChooseTheme
            | Command::MovePaneToTab
            | Command::MoveTabToChosenSession
            | Command::RenameTab
            | Command::RenamePane
            | Command::RenameSession
            | Command::AddRemoteHost
            | Command::GoToDirectory
            | Command::InsertPath
            | Command::Host(_, None)
    ) || matches!(cmd, Command::Setting(name, None) if crate::setting_actions::row_asks(name))
}

/// Don't hint a chord that cycles a setting on a row that opens its picker.
pub(crate) fn palette_key_hint(cmd: &Command, keys: &crate::keybind::Keymap) -> Option<String> {
    if matches!(cmd, Command::Setting(name, None) if crate::setting_actions::find(name).is_some_and(|d| d.cycles())) {
        return None;
    }
    keys.hint(cmd)
}

// Linux titles that differ from the golden lists, keyed by action ID.
#[cfg(test)]
pub(crate) const LINUX_TITLE_OVERRIDES: &[(&str, &str, &str)] = &[
    ("client.about", "About Rex", "About Rex Ox"),
    ("client.quit", "Quit Rex", "Quit Rex Ox"),
    ("client.diagnostics", "Rex Diagnostics", "Rex Ox Diagnostics"),
];

#[cfg(test)]
mod tests;
