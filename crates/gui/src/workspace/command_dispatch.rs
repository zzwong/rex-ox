use std::time::Instant;

use gpui_kit::{Context, Window};
use rex_core::{
    focus_direction,
    session::{self, FocusRequest, PaneResize},
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{
    LEADER_WAIT, Opening, Workspace,
    clipboard::write_explicit_clipboard,
    file_transfer, image_paste, open_workspace,
    ordered_queue::Ordered,
    pane_focus::{FocusCall, command_direction},
    shell_creation::ShellPlace,
    switching::{SwitchIntent, TabTarget},
};
use crate::{commands::Fold, find::FindDirection, term::CopyStep};

/// What a sidebar action says in a layout without one.
pub(super) const NO_SIDEBAR: &str = "Sessions and tabs are in the toolbar; the Left and Right layouts have the sidebar";

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    NewTab,
    SplitRight,
    SplitDown,
    SplitLeft,
    SplitUp,
    ClosePane,
    CloseTab(String),
    Zoom,
    Focus(&'static str),
    FocusNoWrap(&'static str),
    ResizePane(&'static str, f64),
    SendKey(rex_core::keys::RexKey),
    NextTab,
    PrevTab,
    GoToTab(String),
    FocusBlock(String),
    NewSession,
    ToggleVisibility,
    ToggleQuickTerminal,
    ToggleSidebar,
    Copy,
    Paste,
    OpenPalette,
    OpenSettings,
    /// Settings > Terminal > Advanced Font Settings, where the fallback list
    /// is edited in the native picker.
    EditFallbackFonts,
    OpenSessions,
    OpenAnything,
    RenameTab,
    RenameSession,
    /// Dark, light, or `None` to follow the desktop.
    Appearance(Option<bool>),
    /// A tenth more, or less, of the window drawn over the desktop.
    MoreOpaque,
    LessOpaque,
    /// Show the keys that can follow, and take the next one.
    Leader,
    /// Show the keys that can follow the server keymap's keys typed so far.
    ShowKeyHints,
    /// Move the highlight in the open list one row down, or up.
    HighlightListRow(bool),
    ChooseTheme,
    ApplyNamedTheme(String),
    Find,
    /// Text size up or down by the step, or back to the default.
    TextSize(Option<f32>),
    /// Lift the focused pane out of the layout into a floating card.
    FloatPane,
    ShowPaneWindow,
    /// Move the target pane into another tab of the session, chosen from a list.
    MovePaneToTab,
    CopyMode,
    /// Something copy mode does, on the pane it's on; nothing outside it.
    InCopyMode(crate::copymode::Act, Option<u64>),
    RenamePane,
    /// Return to the pane visited before this one, in any tab or session.
    NavigateBack,
    /// Return to the pane Navigate Back left.
    NavigateForward,
    /// Select the focused pane's whole scrollback; Copy takes it from there.
    SelectAll,
    ClearTerminal,
    ResetTerminal,
    NewFloat,
    /// Tuck the focused floating pane away.
    MinimizePane,
    /// Bring back a minimized floating layer, by its layer ID.
    RestoreFloat(String),
    /// Scroll to the previous or next shell prompt.
    PromptJump(bool),
    /// Toggle the list of what programs are doing in every session.
    ShowActivity,
    /// Open the Activity list or focus it if it's already visible, keeping its grouping.
    ViewActivity,
    /// Dismiss the workspace toast, leaving other notices and prompts alone.
    DismissNotice,
    /// Open another workspace window, on a new session of this server.
    NewWindow,
    /// Close this workspace window. Its sessions keep running.
    CloseWindow,
    /// Open that list grouped this way.
    ActivityBy(crate::activity::Grouping),
    /// Set an explicit value, or invoke the setting action without arguments.
    Setting(&'static str, Option<Value>),
    /// Open the setting's picker without changing its value.
    OpenSettingStep(&'static str),
    OpenAddHostStep,
    /// Show the focused pane's header for a moment while headers are hidden.
    RevealHeader,
    /// Bring a hidden toolbar up for a moment.
    RevealToolbar,
    /// Split across the focused pane's longer side.
    SplitBestFit,
    /// Focus the next pane in layout order, or the previous one.
    CyclePane(bool),
    /// Trade places with the nearest tiled pane on that side.
    MovePane(&'static str),
    MinimizeFloats,
    CloseOtherPanes,
    /// Give every pane in a run of same-direction splits an equal share.
    BalanceSplits,
    CopyPaneId,
    ShowProgramResume,
    /// Scroll the focused pane's view a screen up, or down.
    ScrollPage(bool),
    /// Jump to the top of the pane's scrollback, or back to live output.
    ScrollEdge(bool),
    /// Scroll the focused pane's view by rows; negative scrolls back.
    ScrollLines(i32),
    /// Scroll the focused pane's view by thousandths of a page, an integer
    /// so `Command` can stay comparable; negative scrolls back.
    ScrollPages(i32),
    CloseCurrentTab,
    /// Move the current tab one place forward, or back.
    MoveTab(bool),
    /// Transfer the current tab to a session in a new workspace window.
    MoveTabToNewWindow,
    /// Transfer the current tab to the next session in the list, or the
    /// previous one, and show it there.
    MoveTabToSession(bool),
    MoveTabToChosenSession,
    ShowTabWindow(Option<String>),
    RestoreTabWindow(Option<String>),
    FloatTab(Option<String>),
    CloseOtherTabs,
    /// Mute or unmute a tab: the one named, or the one in front.
    ToggleMuteTab(Option<String>),
    /// Mark a tab as unread: the one named, or the one in front.
    MarkTabUnread(Option<String>),
    /// Set mute on the named tab or the one in front; toggle if no value is given.
    MuteTab {
        window: Option<String>,
        muted: Option<bool>,
    },
    /// Set or toggle unread on the named tab, the pane's tab, or the one in front.
    TabUnread {
        window: Option<String>,
        block: Option<String>,
        unread: Option<bool>,
    },
    /// Show the next session in the list, or the previous one.
    CycleSession(bool),
    RefreshSessions,
    CollapseSession,
    ExpandSession,
    CollapseOtherSessions,
    FoldSession(Fold, String),
    FocusTabFilter,
    FocusToolbarTabs,
    CloseSession,
    UndoClose,
    GoToDirectory,
    InsertPath,
    /// Send files from this device to the target pane's machine, which types
    /// their paths.
    InsertFile,
    /// Copy files or folders from this device into the target pane's
    /// directory, without typing anything in the pane.
    UploadToPane,
    /// Copy files or folders from the target pane's directory to this device.
    DownloadFromPane,
    /// Reach a port on the server's machine from this one.
    ForwardPort,
    ClosePortForward,
    /// Settings > Server, where the pairing code is.
    PairDevice,
    /// Settings > Shortcuts.
    EditShortcuts,
    /// Put the path of the server's `init.lua` on the clipboard.
    CopyConfigPath,
    ToggleFullScreen,
    /// Move the target pane into a tab of its own.
    MovePaneToNewTab,
    /// Move every pane of the tab named into the tab in front, which the
    /// emptied tab's closing leaves showing.
    MoveIntoCurrentTab(String),
    /// Put the version lines on the clipboard.
    CopyVersionInfo,
    /// Put the version lines and the environment on the clipboard.
    CopyDebugInfo,
    /// Settings > Developer, where the same report is shown.
    Diagnostics,
    /// Quit Rex Ox: every window, and the process. Sessions keep running on the
    /// server.
    Quit,
    /// Open the Rex documentation in the browser.
    Help,
    /// The versions of this window and its server, in a window of their own.
    About,
    InstallAndRelaunch,
    RelaunchWhenIdle,
    /// Open Settings > Integrations and install Rex agent skills/hooks.
    InstallAgents,
    /// Settings > Remote Hosts, with the new host's form open.
    AddRemoteHost,
    /// Show the walkthrough, creating its session on the first run.
    Onboarding,
    /// Show this session in the window, as choosing it in the switcher does,
    /// on the tab named when there is one.
    SelectSession(String, Option<String>),
    /// Act on a host, named by its address or name; `None` lists the hosts
    /// to choose from.
    Host(crate::host_picker::HostVerb, Option<String>),
    /// Show the session's tab at this place, counting from 1.
    GoToTabNumber(usize),
    GoToLastTab,
    /// Find's next (newer) match, or its previous (older) one; with find
    /// closed, open it on what it last looked for.
    FindNext(bool),
    ToggleToolbarLayout,
    /// Settings > Themes, with the import sheet open.
    ImportTheme,
    /// Ask before reading a local file named by an action.
    ConfirmThemeImport(String),
    /// Import the theme and colours from the user's Ghostty config.
    MigrateGhosttyTheme,
    /// Dark if the window is light, light if it's dark.
    SwitchAppearance,
    /// Have the server read `init.lua` again.
    ReloadConfig,
    RestartServer,
    /// Close the target pane, else the current tab, else the window.
    Close,
    /// Leave the keymap mode the server's keymap put the window in.
    ModeExit,
    /// Leave every keymap mode.
    ModeExitAll,
    /// Move the shown session one place earlier or later among its host's
    /// sessions, as the sidebar's session menu does.
    MoveSession(bool),
    /// Stop connecting to a host and close the connections this window and
    /// its sidebar hold to it, as Settings > Remote Hosts does.
    DisconnectHost(String),
    /// Connect to a host again after Disconnect Host.
    ReconnectHost(String),
    /// Settings > Remote Hosts, with the host's sheet open for editing.
    EditHost(String),
    /// List all hosts, the online ones, or the checked ones in the sidebar.
    SetHostFilter(crate::sidebar::HostFilter),
    /// Check or uncheck one host in the sidebar's filter menu.
    ToggleHostFilter(String),
}

impl Workspace {
    /// The pane a command acts on: the one it was aimed at, or the focused one.
    pub fn target_block(&self) -> Option<String> {
        if !self.main_stage_requires_address() {
            return self.target_block_ordinary();
        }
        self.surface.target.clone().or_else(|| self.main_focused_block().map(str::to_owned))
    }

    pub(super) fn displayed_command_block(&self) -> Option<String> {
        self.target_block().filter(|block| self.surface_presents(super::presenters::Presenter::Main, block))
    }

    fn target_block_ordinary(&self) -> Option<String> {
        self.surface.target.clone().or_else(|| self.focused_block())
    }

    pub(super) fn copy_block_id(&mut self, block: String, cx: &mut Context<Self>) {
        write_explicit_clipboard(block, cx);
        self.toast("Copied block ID", false);
        cx.notify();
    }

    /// Runs `cmd` on `block` rather than on the focused pane, so a click
    /// on another pane's button needn't wait for the server to move focus.
    pub fn command_on(&mut self, block: &str, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stage_input_in(window) || (self.is_quick_terminal() && !self.pointer_pane_current(block)) {
            return;
        }
        let before = self.surface.target.replace(block.to_owned());
        self.command_in(cmd, window, cx);
        self.surface.target = before;
    }

    /// Runs a command, including those that open something in the window.
    pub fn command_in(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.command_in_with_intent(cmd, SwitchIntent::Chosen, window, cx);
    }

    /// The method to call, or why not: panes such as the file browser look like terminals but can't be cleared.
    pub(super) fn terminal_method(&self, clear: bool, block: &str) -> Result<&'static str, &'static str> {
        match (clear, self.made_by_terminal(block)) {
            (true, true) => Ok("clear"),
            (false, true) => Ok("reset"),
            (true, false) => Err("Only a terminal pane can be cleared"),
            (false, false) => Err("Only a terminal pane can be reset"),
        }
    }

    pub(crate) fn quick_switcher_enabled(&self) -> bool {
        self.settings.developer_mode && self.settings.new_quick_switcher
    }

    pub(crate) fn is_quick_terminal(&self) -> bool {
        self.role == super::WorkspaceRole::Quick
    }

    /// Only commands that stay on the Quick Terminal's stage are available.
    /// Check again at dispatch: a picker or request can outlive its target.
    pub(crate) fn allows_quick_command(&self, cmd: &Command) -> bool {
        if !self.is_quick_terminal() {
            return true;
        }
        use Command::*;
        match cmd {
            FocusBlock(block) => self.surface_presents(super::presenters::Presenter::Main, block),
            FocusToolbarTabs => self.settings.quick_terminal_toolbar != crate::settings::ToolbarBehavior::Hidden,
            SplitRight | SplitDown | SplitLeft | SplitUp | SplitBestFit | Focus(_) | FocusNoWrap(_) | CyclePane(_)
            | ResizePane(..) | BalanceSplits | Zoom | FloatPane | MinimizePane | RestoreFloat(_) | MinimizeFloats
            | RevealHeader | RenamePane | ClosePane | Close | CloseWindow | OpenPalette | HighlightListRow(_)
            | DismissNotice | ModeExit | ModeExitAll | SendKey(_) | Copy | Paste | SelectAll | CopyMode
            | InCopyMode(..) | Find | FindNext(_) | ClearTerminal | ResetTerminal | PromptJump(_) | ScrollPage(_)
            | ScrollEdge(_) | ScrollLines(_) | ScrollPages(_) | TextSize(_) | CopyPaneId | ShowProgramResume
            | InsertPath | InsertFile | GoToDirectory | UploadToPane | DownloadFromPane | ToggleQuickTerminal => true,
            _ => false,
        }
    }

    pub(super) fn command_in_with_intent(
        &mut self,
        cmd: Command,
        intent: SwitchIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::palette::Mode;
        if !self.stage_input_in(window) || !self.allows_quick_command(&cmd) {
            return;
        }
        let cmd = match cmd {
            Command::Setting(name, None) if crate::setting_actions::find(name).is_some_and(|d| d.needs_value()) => {
                Command::OpenSettingStep(name)
            }
            _ => cmd,
        };
        if !intent.permits(&cmd) {
            return;
        }
        match cmd {
            Command::CycleSession(forward)
                if intent == SwitchIntent::Chosen
                    && !self.is_remote_control_dispatch()
                    && self.cycles_visible_sessions() =>
            {
                self.cycle_visible_session(forward, window, cx);
            }
            Command::ShowPaneWindow => self.show_pane_window(self.pane_window_command_block().as_deref(), window, cx),
            Command::Paste
                if image_paste::use_image_paste(
                    intent,
                    self.surface
                        .copy
                        .as_ref()
                        .is_some_and(|copy| self.surface.target.as_ref().is_none_or(|block| block == &copy.block)),
                    self.surface.find.is_some(),
                ) =>
            {
                self.queue_pane_clipboard(true, cx);
            }
            Command::OpenPalette if self.blocks_palette_toggle(window) => {}
            // A list opening over find takes the keys, so find goes.
            Command::OpenPalette
            | Command::OpenSessions
            | Command::OpenAnything
            | Command::ChooseTheme
            | Command::OpenAddHostStep
            | Command::ClosePortForward
            | Command::GoToDirectory
            | Command::InsertPath
            | Command::UploadToPane
            | Command::DownloadFromPane
                if self.surface.find.is_some() =>
            {
                self.with_palette_focus_change(window, cx, |ws, window, cx| {
                    ws.close_find(window, cx);
                    ws.command_in_with_intent(cmd, intent, window, cx);
                });
            }
            Command::OpenPalette => self.open_palette(Mode::Commands, window, cx),
            Command::OpenSettings => self.open_settings(None, window, cx),
            Command::EditFallbackFonts => {
                self.in_settings(crate::settings_window::Section::Terminal, window, cx, |sw, _, cx| {
                    sw.navigate(crate::settings_window::model::Page::AdvancedFont, cx);
                });
            }
            Command::AddRemoteHost => self.open_add_host_settings(None, window, cx),
            Command::DisconnectHost(address) => self.disconnect_host_link(&address, cx),
            Command::ReconnectHost(address) => self.reconnect_host_link(&address, cx),
            Command::EditHost(address) => self.edit_remote_host(&address, window, cx),
            Command::Host(verb, None) => self.open_palette(Mode::Hosts(verb), window, cx),
            Command::Host(verb, Some(asked)) => self.host_action(verb, &asked, window, cx),
            Command::ImportTheme => {
                if let Err(why) = self.show_theme_import_request(None, window, cx) {
                    self.toast(why.message, true);
                }
            }
            Command::ConfirmThemeImport(path) => {
                if let Err(why) = self.show_theme_import_request(Some(path), window, cx) {
                    self.toast(why.message, true);
                }
            }
            Command::MigrateGhosttyTheme => self.migrate_ghostty_theme(window, cx),
            Command::ToggleToolbarLayout => {
                let target = self.settings.toolbar_layout.flipped();
                self.commit_toolbar_layout(target, window, cx);
            }
            Command::TextSize(step) => self.zoom(step, window, cx),
            Command::SwitchAppearance => {
                if let Err(why) = self.commit_appearance(None, window, cx) {
                    self.toast(why, true);
                }
            }
            Command::FindNext(next) => match self.surface.find {
                Some(_) => self.find_step(FindDirection::from_next(next), cx),
                None => self.open_find(window, cx),
            },
            Command::Close => {
                if self.target_block().is_some() {
                    self.command(Command::ClosePane, cx);
                } else if self.stage_focused_block().is_some_and(|block| self.main_pane_is_lent(block)) {
                    self.hint_lent_pane(cx);
                } else if self.main_tab_id().is_some() {
                    self.command(Command::CloseCurrentTab, cx);
                } else {
                    self.command_in(Command::CloseWindow, window, cx);
                }
            }
            Command::Diagnostics => self.open_diagnostics(window, cx),
            Command::InstallAgents => {
                self.in_settings(crate::settings_window::Section::Integrations, window, cx, |sw, _, cx| {
                    sw.install_agents(crate::integrations::InstallRequest::Default, cx);
                });
            }
            // Copy Version Info and Copy Debug Info: the clipboard has the
            // report, and the toast names the versions it covered.
            Command::CopyVersionInfo => {
                let report = self.report(window);
                write_explicit_clipboard(report.version_info(), cx);
                self.copied_report_toast("Copied version info", report.copy_summary());
                cx.notify();
            }
            Command::CopyDebugInfo => {
                let report = self.report(window);
                write_explicit_clipboard(report.debug_info(), cx);
                self.copied_report_toast("Copied debug info", report.copy_summary());
                cx.notify();
            }
            Command::ModeExit => self.key_state.exit(),
            Command::ModeExitAll => self.key_state.exit_all(),
            Command::Quit => {
                crate::updates::idle::cancel(cx);
                self.request_transfer_quit(window, cx);
            }
            Command::Help => {
                self.report_link_failure(
                    crate::links::open_with_result(crate::links::REX_DOCS, cx),
                    "Couldn't open Rex Help. Check your default browser.",
                    cx,
                );
            }
            Command::ToggleVisibility => {
                if window.is_window_active() {
                    window.minimize_window();
                }
            }
            Command::ToggleQuickTerminal => {
                crate::quick_terminal::toggle(crate::quick_terminal::Trigger::local(window), cx);
            }
            Command::About => self.open_about(window, cx),
            Command::InstallAndRelaunch | Command::RelaunchWhenIdle => {
                if !crate::updates::RunningCopy::detect().can_relaunch() {
                    return;
                }
                let open = if cmd == Command::RelaunchWhenIdle {
                    crate::about::open_when_idle
                } else {
                    crate::about::open_and_relaunch
                };
                if let Err(error) = open(self.report(window), self.saved_theme.clone(), cx) {
                    self.toast(crate::window_open::report_failure("About", &error), true);
                    cx.notify();
                }
            }
            Command::OpenSessions if self.quick_switcher_enabled() => {
                self.open_quick_switcher(crate::palette::QuickSwitch::Session, window, cx);
            }
            // With the toolbar above, sessions change from the chip's dropdown.
            Command::OpenSessions => self.toggle_switcher(window, cx),
            Command::ShowActivity => self.toggle_activity(window, cx),
            Command::ViewActivity if self.quick_switcher_enabled() => {
                self.open_quick_switcher(crate::palette::QuickSwitch::Activity, window, cx);
            }
            Command::ViewActivity => self.view_activity(window, cx),
            Command::CloseWindow => {
                if !self.defer_transfer_close(window, cx) {
                    self.prune_after_close(cx);
                    window.remove_window();
                }
            }
            Command::ActivityBy(grouping) => self.show_activity_by(grouping, window, cx),
            Command::OpenSettingStep(name) => self.open_setting_step(name, window, cx),
            Command::OpenAddHostStep => self.open_palette(Mode::AddHost, window, cx),
            Command::Setting(name, value) => {
                // The window already shows a theme picked for the mode in use.
                let shown =
                    name == crate::setting_actions::theme_action(self.settings.effective_dark(self.system_dark));
                if let Err(err) = self.change_setting(name, value, !shown, window, cx) {
                    self.toast(err, true);
                    cx.notify();
                }
            }
            Command::OpenAnything => self.open_palette(Mode::Anything, window, cx),
            Command::ChooseTheme => self.open_palette(Mode::Themes, window, cx),
            Command::ApplyNamedTheme(name) => {
                if let Err(why) = self.apply_named_theme(&name, window, cx) {
                    self.toast(why.message, true);
                }
            }
            Command::MoveTabToChosenSession => self.open_tab_session_picker(None, window, cx),
            Command::MovePaneToTab => {
                if let Some(block) = self.target_block() {
                    self.open_palette(Mode::MoveToTab(block), window, cx);
                }
            }
            Command::GoToDirectory => self.open_palette(Mode::Dirs(crate::dirs::Purpose::Go), window, cx),
            Command::InsertPath => self.open_palette(Mode::Dirs(crate::dirs::Purpose::Insert), window, cx),
            Command::InsertFile => {
                self.with_palette_focus_change(window, cx, |ws, _, cx| ws.insert_file(cx));
            }
            Command::UploadToPane => self.start_transfer(file_transfer::Direction::Upload, window, cx),
            Command::DownloadFromPane => self.start_transfer(file_transfer::Direction::Download, window, cx),
            Command::ForwardPort => self.open_forward_port(window, cx),
            Command::ClosePortForward => self.open_close_forward_picker(window, cx),
            Command::PairDevice => {
                use crate::settings_window::{PairRequest, Section};
                let request = PairRequest::Workspace {
                    endpoint: self.endpoint().to_owned(),
                    report: Box::new(self.report(window)),
                };
                self.in_settings(Section::Server, window, cx, move |sw, window, cx| {
                    sw.request_pair(request, window, cx)
                });
            }
            Command::EditShortcuts => self.open_settings(Some(crate::settings_window::Section::Shortcuts), window, cx),
            Command::ToggleFullScreen => window.toggle_fullscreen(),
            Command::CloseSession => {
                let shown = self.shown_id().to_owned();
                self.close_session(&shown, cx);
            }
            Command::Find => self.open_find(window, cx),
            Command::InCopyMode(crate::copymode::Act::Search { back }, _) => self.open_copy_find(back, window, cx),
            Command::ShowProgramResume => self.open_resume_card(window, cx),
            Command::RestartServer => self.ask_server_restart(window, cx),
            Command::RenameTab => {
                if let Some(w) = self.main_tab_id() {
                    let target = crate::rename::Target::Tab(w.to_owned());
                    self.start_rename(target, window, cx);
                }
            }
            Command::RenameSession => {
                self.start_rename(crate::rename::Target::Session(self.shown_id().to_owned()), window, cx);
            }
            Command::ToggleSidebar => {
                self.command(Command::ToggleSidebar, cx);
                if !self.sidebar_open && self.sidebar_filter_focused(window, cx) {
                    self.surface.focus.focus(window, cx);
                }
            }
            Command::FocusTabFilter => self.focus_sidebar_filter(window, cx),
            Command::FocusToolbarTabs => self.focus_toolbar_tabs(window, cx),
            Command::FoldSession(Fold::Collapse, ref id)
                if self.settings.toolbar_layout.has_sidebar() && !self.sessions.entries.iter().any(|s| &s.id == id) => {
            }
            Command::CollapseSession | Command::FoldSession(Fold::Collapse, _) => {
                self.settle_open(window, cx);
                self.command(cmd, cx);
            }
            Command::RenamePane => {
                if let Some(b) = self.target_block() {
                    self.start_rename(crate::rename::Target::Pane(b), window, cx);
                }
            }
            Command::Appearance(choice) => {
                let scheme = crate::settings::ColorScheme::from_appearance(choice);
                if let Err(why) = self.commit_appearance(Some(scheme), window, cx) {
                    self.toast(why, true);
                }
            }
            // Steps land on whole tenths, so a saved opacity stays readable.
            Command::MoreOpaque => {
                let tenths = (self.settings.opacity * 10.0).round() + 1.0;
                self.set_opacity(tenths / 10.0, window, cx);
            }
            Command::LessOpaque => {
                let tenths = (self.settings.opacity * 10.0).round() - 1.0;
                self.set_opacity(tenths / 10.0, window, cx);
            }
            Command::Leader => {
                let at = Instant::now();
                self.leader = Some(at);
                self.key_hints = None;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(LEADER_WAIT).await;
                    let _ = this.update(cx, |ws, cx| {
                        if ws.leader == Some(at) {
                            ws.leader = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
            }
            Command::ShowKeyHints => self.show_key_hints(cx),
            Command::HighlightListRow(down) => self.highlight_list_row(down, window, cx),
            other => self.command(other, cx),
        }
    }

    pub fn command(&mut self, cmd: Command, cx: &mut Context<Self>) {
        if !self.surface.key.allows_stage_input() || !self.allows_quick_command(&cmd) {
            return;
        }
        let direction = command_direction(&cmd);
        if matches!(cmd, Command::Focus(_) | Command::FocusNoWrap(_)) && direction.is_none() {
            return;
        }
        // Paste refuses itself during a hold; any other command ends the hold before it acts.
        if cmd != Command::Paste {
            self.end_directional_hold(self.surface.key);
        }
        use crate::anything::Aim;
        self.leader = None;
        self.key_hints = None;
        // These commands derive a mutation from the stage's pane or tab. Don't
        // capture that address until the same fence used for typing clears.
        if self.main_window_input_pending()
            && matches!(
                cmd,
                Command::NewFloat
                    | Command::Zoom
                    | Command::SplitRight
                    | Command::SplitDown
                    | Command::SplitLeft
                    | Command::SplitUp
                    | Command::SplitBestFit
                    | Command::MinimizeFloats
            )
        {
            return;
        }
        let s = json!(self.shown_id());
        use session::create::{Direction, NewWindow, Side};
        let (method, payload) = match cmd {
            Command::ModeExit => {
                self.key_state.exit();
                return;
            }
            Command::ModeExitAll => {
                self.key_state.exit_all();
                return;
            }
            Command::UndoClose => {
                self.selecting_focus();
                return self.undo_close(cx);
            }
            Command::CloseOtherTabs => {
                self.close_others_command(false);
                return;
            }
            Command::CloseOtherPanes => {
                self.close_others_command(true);
                return;
            }
            Command::DismissNotice => return self.dismiss_toast(cx),
            Command::MoveTabToNewWindow => {
                return self.move_active_tab_to_new_window(gpui_linux::x11_user_event_time(), cx);
            }
            Command::MoveTabToSession(forward) => return self.move_active_tab_to_adjacent_session(forward, cx),
            cmd @ (Command::ShowTabWindow(_) | Command::RestoreTabWindow(_)) => {
                let result = match cmd {
                    Command::ShowTabWindow(tab) => self.show_tab_window(tab.as_deref(), cx),
                    Command::RestoreTabWindow(tab) => self.restore_tab_window(tab.as_deref(), cx),
                    _ => unreachable!(),
                };
                if let Err(message) = result {
                    self.toast(message, false);
                    cx.notify();
                }
                return;
            }
            Command::FloatTab(tab) => return self.float_tab(tab.as_deref(), cx),
            Command::ShowPaneWindow => return,
            Command::Onboarding => {
                self.restart_onboarding();
                return;
            }
            Command::SelectSession(id, window_id) => {
                self.switch_to_place(id, window_id.map(Aim::Tab));
                return;
            }
            Command::ToggleMuteTab(w) => {
                self.toggle_mute(w, cx);
                cx.notify();
                return;
            }
            Command::MarkTabUnread(w) => {
                self.toggle_unread(w, cx);
                cx.notify();
                return;
            }
            cmd @ (Command::MuteTab { .. } | Command::TabUnread { .. }) => {
                if let Some(update) = self.shown_tab_attention().command(cmd) {
                    self.finish_tab_attention(update, cx);
                    cx.notify();
                }
                return;
            }
            Command::NewTab => {
                return self.call_beside_focus(ShellPlace::Tab, cx);
            }
            Command::SplitRight | Command::SplitDown | Command::SplitLeft | Command::SplitUp => {
                let vertical = matches!(cmd, Command::SplitDown | Command::SplitUp);
                if !self.can_split_target(vertical) {
                    self.toast("Pane too small to split", false);
                    cx.notify();
                    return;
                }
                let side =
                    if matches!(cmd, Command::SplitLeft | Command::SplitUp) { Side::Before } else { Side::After };
                let direction = if vertical { Direction::Vertical } else { Direction::Horizontal };
                return self.call_beside_focus(ShellPlace::Split(direction, side), cx);
            }
            Command::SplitBestFit => {
                let wide = self
                    .target_block()
                    .and_then(|b| self.surface.placement.bounds_of(&b))
                    .is_none_or(|r| r.size.width >= r.size.height);
                self.command(if wide { Command::SplitRight } else { Command::SplitDown }, cx);
                return;
            }
            Command::ClosePane => {
                let Some(block) = self.target_block() else { return };
                ("block.close", json!({"session_id": s, "block_id": block}))
            }
            Command::CloseTab(window) => ("session.close_window", json!({"session_id": s, "window_id": window})),
            Command::Zoom => {
                if self.main_stage_requires_address() {
                    let Some(block) = self.displayed_command_block() else { return };
                    self.submit_focus_mutation("session.zoom_block", json!({"session_id": s, "block_id": block}));
                    return;
                }
                let payload = match &self.surface.target {
                    Some(block) => json!({"session_id": s, "block_id": block}),
                    None => json!({"session_id": s}),
                };
                if self.surface.target.is_some() && self.surface.target != self.focused_block() {
                    self.submit_focus_mutation("session.zoom_block", payload);
                    return;
                }
                ("session.zoom_block", payload)
            }
            Command::Focus(_) | Command::FocusNoWrap(_) => {
                if let Some((direction, wrap)) = direction {
                    self.submit_focus(FocusRequest::Direction { direction, wrap });
                }
                return;
            }
            Command::ResizePane(direction, amount) => {
                let block = if self.presenters.has_assignments() { self.target_block() } else { self.focused_block() };
                let Some(block) = block else { return };
                let Some(tab) = self.stage_tab() else { return };
                let gap = self.gap();
                // A view update can change the split tree or zoom before the stage is redrawn.
                let placement = crate::split::place_window_with_previews(
                    tab.raw(),
                    self.surface.stage_area,
                    gap,
                    self.geometry_previews(),
                );
                let inset = crate::header::tiled_inset(self.settings.pane_headers);
                let min = self.surface.metrics.as_ref().map_or((60.0, 60.0), |m| m.min_pane_size(inset));
                if let Some((divider, ratio)) = placement.resize_pane(&block, direction, amount, gap, min) {
                    self.call_ordered(PaneResize::METHOD, divider.resize(ratio).payload(self.shown_id()));
                }
                return;
            }
            Command::SendKey(key) => {
                self.send_key(key, cx);
                cx.notify();
                return;
            }
            Command::NextTab => return self.submit_focus(FocusRequest::NextWindow { wrap: true }),
            Command::PrevTab => return self.submit_focus(FocusRequest::PreviousWindow { wrap: true }),
            Command::CyclePane(true) => return self.submit_focus(FocusRequest::NextPane { wrap: true }),
            Command::CyclePane(false) => return self.submit_focus(FocusRequest::PreviousPane { wrap: true }),
            Command::GoToTab(window) => {
                self.go_to_tab(TabTarget::Id(window), SwitchIntent::Chosen);
                return;
            }
            Command::FocusBlock(block) => {
                if self.is_quick_terminal() {
                    self.submit_focus(FocusRequest::Block(block));
                    return;
                }
                self.switch_to_place(self.shown_id().to_owned(), Some(Aim::Pane(block)));
                return;
            }
            Command::NewSession => {
                self.new_session();
                return;
            }
            Command::NewWindow => {
                let (rt, local_server, server, cli) = (
                    self.rt.clone(),
                    self.local_server.clone(),
                    self.endpoint().to_owned(),
                    self.started_via_cli_server,
                );
                let source = cx.weak_entity();
                cx.defer(move |cx| {
                    if let Err(error) = open_workspace(
                        rt,
                        local_server,
                        server,
                        Opening::NewSession(Box::default()),
                        cli,
                        crate::activation::Publication::BestEffort,
                        cx,
                    ) {
                        let message = crate::window_open::report_failure("a new workspace window", &error);
                        let _ = source.update(cx, |ws, cx| {
                            ws.toast(message, true);
                            cx.notify();
                        });
                    }
                });
                return;
            }
            Command::ToggleSidebar if !self.settings.toolbar_layout.has_sidebar() => {
                self.toast(NO_SIDEBAR, false);
                cx.notify();
                return;
            }
            Command::ToggleSidebar => {
                self.set_sidebar_open(!self.sidebar_open);
                cx.notify();
                return;
            }
            Command::Copy => {
                self.copy_selection(None, cx);
                return;
            }
            Command::Paste => {
                self.queue_pane_clipboard(false, cx);
                return;
            }
            // These need the window; see command_in.
            Command::OpenPalette
            | Command::OpenSettings
            | Command::EditFallbackFonts
            | Command::CopyVersionInfo
            | Command::CopyDebugInfo
            | Command::Diagnostics
            | Command::Quit
            | Command::Help
            | Command::ToggleVisibility
            | Command::ToggleQuickTerminal
            | Command::About
            | Command::InstallAndRelaunch
            | Command::RelaunchWhenIdle
            | Command::InstallAgents
            | Command::OpenSessions
            | Command::OpenAnything
            | Command::RenameTab
            | Command::RenameSession
            | Command::RenamePane
            | Command::Appearance(_)
            | Command::MoreOpaque
            | Command::LessOpaque
            | Command::Leader
            | Command::ShowKeyHints
            | Command::HighlightListRow(_)
            | Command::ChooseTheme
            | Command::ApplyNamedTheme(_)
            | Command::MovePaneToTab
            | Command::MoveTabToChosenSession
            | Command::ShowActivity
            | Command::ViewActivity
            | Command::CloseWindow
            | Command::ActivityBy(_)
            | Command::Setting(..)
            | Command::OpenSettingStep(_)
            | Command::OpenAddHostStep
            | Command::GoToDirectory
            | Command::InsertPath
            | Command::InsertFile
            | Command::UploadToPane
            | Command::DownloadFromPane
            | Command::ForwardPort
            | Command::ClosePortForward
            | Command::PairDevice
            | Command::EditShortcuts
            | Command::ToggleFullScreen
            | Command::CloseSession
            | Command::AddRemoteHost
            | Command::DisconnectHost(_)
            | Command::ReconnectHost(_)
            | Command::EditHost(_)
            | Command::Host(..)
            | Command::ImportTheme
            | Command::ConfirmThemeImport(_)
            | Command::MigrateGhosttyTheme
            | Command::ToggleToolbarLayout
            | Command::TextSize(_)
            | Command::SwitchAppearance
            | Command::FindNext(_)
            | Command::Close
            | Command::FocusTabFilter
            | Command::FocusToolbarTabs
            | Command::ShowProgramResume
            | Command::RestartServer
            | Command::Find => return,
            Command::GoToTabNumber(n) => {
                self.go_to_tab(TabTarget::Number(n), SwitchIntent::Chosen);
                return;
            }
            Command::GoToLastTab => {
                self.go_to_tab(TabTarget::Last, SwitchIntent::Chosen);
                return;
            }
            Command::ReloadConfig => {
                self.reload_config();
                return;
            }
            Command::CopyMode => {
                let Some(block) = self.target_block() else { return };
                if self.surface.copy.as_ref().is_some_and(|c| c.block == block) {
                    return;
                }
                if let Some(copy) = self.surface.copy.take() {
                    self.leave_copy_mode(copy, cx);
                }
                self.reset_scrolling();
                self.surface.copy = self.terminals.present(&block).and_then(|mut t| t.enter_copy_mode(&block));
                cx.notify();
                return;
            }
            Command::InCopyMode(crate::copymode::Act::Search { .. }, _) => return,
            Command::InCopyMode(act, count) => {
                self.in_copy_mode(cx, CopyStep::Act(act, count));
                return;
            }
            Command::FloatPane => {
                let Some(block) = self.target_block() else { return };
                if self.floating_layer_id(&block).is_some() {
                    if !self.unfloat_block(&block) {
                        self.toast("No tiled pane to dock beside", false);
                    }
                    return;
                }
                self.submit_focus_mutation(
                    "session.float_block",
                    json!({"session_id": s, "block_id": block, "bounds": super::float_tab::FLOAT_BOUNDS}),
                );
                return;
            }
            Command::NavigateBack | Command::NavigateForward => {
                use crate::history::Direction;
                self.navigate(if cmd == Command::NavigateBack { Direction::Back } else { Direction::Forward });
                cx.notify();
                return;
            }
            Command::SelectAll => {
                let Some(block) = self.target_block() else { return };
                if let Some(mut t) = self.terminals.present(&block)
                    && t.select_all()
                {
                    t.refresh();
                    self.toast("Selected everything", false);
                    cx.notify();
                }
                return;
            }
            Command::PromptJump(back) => {
                let Some(block) = self.target_block() else { return };
                self.reset_pane_scroll(&block);
                let Some(mut t) = self.terminals.present(&block) else { return };
                if t.jump_prompt(back) {
                    t.refresh();
                } else if t.pane.prompt_rows().is_empty() {
                    self.toast("No prompt marks; the shell needs OSC 133", false);
                }
                cx.notify();
                return;
            }
            Command::ClearTerminal | Command::ResetTerminal => {
                let Some(block) = self.target_block() else { return };
                let method = match self.terminal_method(cmd == Command::ClearTerminal, &block) {
                    Ok(method) => method,
                    Err(why) => {
                        self.toast(why, false);
                        cx.notify();
                        return;
                    }
                };
                let Some(mut t) = self.terminals.present(&block) else { return };
                t.clear_selection();
                ("block.method", json!({"session_id": s, "block_id": block, "method": method, "args": {}}))
            }
            Command::NewFloat => return self.call_beside_focus(ShellPlace::Floating, cx),
            Command::MinimizePane => {
                let Some(layer) = self.target_block().and_then(|b| self.floating_layer_id(&b)) else {
                    self.toast("Only a floating pane can be minimized", false);
                    cx.notify();
                    return;
                };
                let payload = json!({"session_id": s, "layer_id": layer, "state": "minimized"});
                self.submit_focus_mutation("session.set_layer_state", payload);
                return;
            }
            Command::RestoreFloat(layer) => {
                if let (Some(tab), Some(tx)) = (self.shelf_tab().cloned(), self.ordered_tx.clone())
                    && self
                        .stage_tab()
                        .is_some_and(|w| crate::float_shelf::minimized_layers(w.raw()).any(|l| l.id == layer))
                {
                    self.selecting_focus();
                    let completed = self.surface.find.as_mut().map(|find| {
                        let (completed, reply) = oneshot::channel();
                        find.float_restore =
                            Some(crate::float_shelf::FindRestore::new(tab.clone(), layer.clone(), reply));
                        completed
                    });
                    // Restore also changes focus, so a later pane choice must not overtake it.
                    let completed = self.expect_pane_focus(None, completed);
                    self.focus_order.queue(
                        &tx,
                        tab.connection,
                        FocusCall::mutation(
                            "session.set_layer_state",
                            json!({"session_id": s, "layer_id": layer, "state": "normal", "focus": true}),
                        ),
                        Some(completed),
                        false,
                    );
                }
                return;
            }
            Command::RevealHeader => {
                self.reveal_header(cx);
                return;
            }
            Command::RevealToolbar => {
                self.reveal_toolbar(cx);
                return;
            }
            Command::MovePane(side) => {
                let Some(block) = self.target_block() else { return };
                if self.surface.placement.float_of(&block).is_some() {
                    self.toast("Only a tiled pane can move", false);
                    cx.notify();
                    return;
                }
                let Some(other) = crate::split::neighbor(&self.surface.placement, &block, side) else {
                    self.toast(format!("No pane to the {side}"), false);
                    cx.notify();
                    return;
                };
                let payload = json!({"session_id": s, "block_id": block, "other_block_id": other});
                if self.presenters.has_assignments() {
                    self.queue_focus_mutation("session.swap_blocks", payload);
                    return;
                }
                ("session.swap_blocks", payload)
            }
            Command::MinimizeFloats => {
                let tab = self.stage_tab();
                let lent = tab.and_then(|tab| tab.id()).map_or_else(Default::default, |id| self.stage_lent_layers(id));
                let layers: Vec<String> = tab
                    .and_then(|tab| tab.raw()["layers"].as_array())
                    .into_iter()
                    .flatten()
                    .filter(|l| l["kind"] != "tiled" && l["state"] != "minimized")
                    .filter_map(|l| l["layer_id"].as_str())
                    .filter(|id| !lent.contains(id))
                    .map(str::to_owned)
                    .collect();
                if layers.is_empty() {
                    self.toast("No floating panes", false);
                    cx.notify();
                    return;
                }
                self.selecting_focus();
                for layer in layers {
                    self.queue_focus_mutation(
                        "session.set_layer_state",
                        json!({"session_id": s, "layer_id": layer, "state": "minimized"}),
                    );
                }
                return;
            }
            Command::BalanceSplits => {
                let Some(layout) = self.stage_tab().and_then(|w| {
                    w.raw()["layers"].as_array()?.iter().find(|l| l["kind"] == "tiled").map(|l| &l["layout"])
                }) else {
                    return;
                };
                let resizes = crate::split::balance(layout);
                if resizes.is_empty() {
                    self.toast("No splits to balance", false);
                    cx.notify();
                    return;
                }
                for split in resizes {
                    let resize = PaneResize::from(split);
                    self.call_ordered(PaneResize::METHOD, resize.payload(self.shown_id()));
                }
                return;
            }
            Command::CopyConfigPath => {
                match self.server_keymap.as_ref().and_then(|m| m.config_path.clone()) {
                    Some(path) => {
                        write_explicit_clipboard(path, cx);
                        self.toast("Copied the config file path", false);
                    }
                    None => self.toast("This Rex server doesn't say where its config file is.", true),
                }
                cx.notify();
                return;
            }
            Command::MovePaneToNewTab => {
                let Some(block) = self.target_block() else { return };
                self.selecting_focus();
                if let Some((tx, ctl)) = self.ordered_tx.clone().zip(self.installed_control()) {
                    let create = ctl
                        .prepare_creation(self.accepted_epoch())
                        .map(|action| action.with(NewWindow::new(self.shown_id(), session::shell_layout(None))));
                    let focus = self.expect_compound_focus();
                    let _ = tx.send(Ordered::MoveToNewTab {
                        connection: self.accepted_epoch(),
                        session: self.shown_id().to_owned(),
                        block,
                        create,
                        focus,
                    });
                }
                return;
            }
            Command::MoveIntoCurrentTab(source) => {
                // The panes land beside the tab in front's own, in their own
                // order, and the server closes the tab they leave once it is
                // empty.
                let here = self.stage_tab();
                if here.and_then(|tab| tab.id()) == Some(source.as_str()) {
                    self.toast("That tab is the current tab", false);
                    cx.notify();
                    return;
                }
                let blocks: Vec<String> = session::windows(self.snapshot().raw())
                    .find(|w| w["window_id"].as_str() == Some(source.as_str()))
                    .map(|w| {
                        session::window_blocks(w).filter_map(|b| b["block_id"].as_str()).map(str::to_owned).collect()
                    })
                    .unwrap_or_default();
                if blocks.is_empty() {
                    self.toast("That tab has no panes to move", false);
                    cx.notify();
                    return;
                }
                let anchor = here.and_then(|tab| session::tab_anchor(tab.raw()));
                let Some(anchor) = anchor else {
                    self.toast("No tiled pane in this tab to move them beside", false);
                    cx.notify();
                    return;
                };
                self.selecting_focus();
                if let Some(tx) = self.ordered_tx.clone() {
                    let focus = self.expect_compound_focus();
                    let _ = tx.send(Ordered::MoveIntoCurrentTab {
                        connection: self.accepted_epoch(),
                        session: self.shown_id().to_owned(),
                        blocks,
                        anchor,
                        focus,
                    });
                }
                return;
            }
            Command::CopyPaneId => {
                let Some(block) = self.target_block() else { return };
                return self.copy_block_id(block, cx);
            }
            Command::ScrollPage(_) | Command::ScrollEdge(_) | Command::ScrollLines(_) | Command::ScrollPages(_) => {
                let Some(block) = self.target_block() else { return };
                self.reset_pane_scroll(&block);
                let Some(mut t) = self.terminals.present(&block) else { return };
                match cmd {
                    Command::ScrollPage(up) => t.scroll_page(up),
                    Command::ScrollLines(count) => t.scroll_rows(count as isize),
                    Command::ScrollPages(thousandths) => t.scroll_pages(thousandths),
                    Command::ScrollEdge(top) => t.scroll_edge(top),
                    _ => {}
                }
                t.refresh();
                cx.notify();
                return;
            }
            Command::CloseCurrentTab => {
                let Some(w) = self.main_tab_id() else { return };
                ("session.close_window", json!({"session_id": s, "window_id": w}))
            }
            Command::MoveTab(forward) => {
                let mut ids: Vec<&str> =
                    session::windows(self.snapshot().raw()).filter_map(|w| w["window_id"].as_str()).collect();
                self.tab_reorder.project(self.shown_id(), &mut ids, |id| id);
                let Some(active) = self.main_tab_id() else { return };
                let Some(at) = ids.iter().position(|w| *w == active) else { return };
                let Some(payload) = move_tab_payload(&ids, at, forward, &s) else { return };
                ("session.move_window", payload)
            }
            Command::CycleSession(forward) => {
                let ids: Vec<&str> = self.sessions.entries.iter().map(|e| e.id.as_str()).collect();
                match focus_direction::cycle(&ids, self.shown_id(), forward, true) {
                    Some(id) => self.switch_to(id.to_owned()),
                    None => {
                        self.toast("No other session", false);
                        cx.notify();
                    }
                }
                return;
            }
            Command::RefreshSessions => {
                self.refresh_sessions();
                self.refresh_view();
                self.refresh_other_session_tabs();
                if self.remote_control.dispatch_connection().is_none() {
                    self.refresh_switcher_hosts();
                }
                return;
            }
            Command::CollapseSession => {
                self.fold_sidebar_sessions(Fold::Collapse, None, cx);
                return;
            }
            Command::ExpandSession => {
                self.fold_sidebar_sessions(Fold::Expand, None, cx);
                return;
            }
            Command::CollapseOtherSessions => {
                self.fold_sidebar_sessions(Fold::CollapseOthers, None, cx);
                return;
            }
            Command::FoldSession(verb, id) => {
                self.fold_sidebar_sessions(verb, Some(&id), cx);
                return;
            }
            Command::MoveSession(forward) => {
                let session = self.shown_id().to_owned();
                self.move_session(&session, forward);
                return;
            }
            Command::SetHostFilter(filter) => {
                self.set_sidebar_host_filter(filter, cx);
                return;
            }
            Command::ToggleHostFilter(canonical) => {
                self.toggle_sidebar_host_filter(&canonical, cx);
                return;
            }
        };
        if matches!(method, "session.close_window" | "block.close") {
            self.close_ordered(method, payload);
        } else {
            self.call(method, payload);
        }
    }
}

/// The `session.move_window` arguments that move the tab at `at` one place.
/// The server places a window before another, or at the end when none is
/// named. `None` when the tab is already at that end.
pub(super) fn move_tab_payload(ids: &[&str], at: usize, forward: bool, session: &Value) -> Option<Value> {
    let window = ids.get(at)?;
    if forward {
        let next = at + 1;
        if next >= ids.len() {
            return None;
        }
        Some(match ids.get(next + 1) {
            Some(before) => json!({"session_id": session, "window_id": window, "before_window_id": before}),
            None => json!({"session_id": session, "window_id": window}),
        })
    } else {
        let before = ids.get(at.checked_sub(1)?)?;
        Some(json!({"session_id": session, "window_id": window, "before_window_id": before}))
    }
}

/// The `session.move` arguments that move `session` one place. The server
/// places a session before another, or at the end when none is named. `None`
/// when the session is already at that end.
pub(crate) fn move_session_payload(ids: &[&str], session: &str, forward: bool) -> Option<Value> {
    let at = ids.iter().position(|id| *id == session)?;
    if forward {
        let next = at + 1;
        if next >= ids.len() {
            return None;
        }
        Some(match ids.get(next + 1) {
            Some(before) => json!({"session_id": session, "before_session_id": before}),
            None => json!({"session_id": session}),
        })
    } else {
        let before = ids.get(at.checked_sub(1)?)?;
        Some(json!({"session_id": session, "before_session_id": before}))
    }
}

#[cfg(test)]
mod tests;
