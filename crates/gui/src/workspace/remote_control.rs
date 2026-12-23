//! An ordinary client.perform is tied to the workspace and control socket
//! that received it, even if a tab lookup or a window update defers dispatch.

use std::collections::VecDeque;

use super::{transfer_tab::NotSent, *};
use crate::{
    commands::Scope,
    history::Location,
    palette::Mode,
    remote::{self, Code, Plan, Refusal},
    settings::{Settings, remote_control::HostIdentity},
};

#[cfg(test)]
mod tests;

const DENIED: &str = "This host isn't allowed to use Remote Control. Allow it in Settings > Remote Hosts.";
const DESTINATION: &str = "This request must name the host that sent it.";
const MOVED: &str = "The window changed before it could act.";
const TWO_WINDOWS: &str = "More than one window shows this session. Name a pane or restore the tab to the main window.";
const GONE: &str = "The window closed before it could act.";
const TAB_MOVE_NOT_READY: &str = "The window is changing sessions or waiting for an updated session view. Try again.";
const NOTICE_TIME: Duration = Duration::from_secs(5);
const NOTICE_LIMIT: usize = 4;

pub(super) struct State {
    host: Option<HostIdentity>,
    dispatch_connection: Option<u64>,
    awaiting_view: bool,
    undo_settled: Option<watch::Receiver<()>>,
    notices: VecDeque<(Instant, SharedString)>,
    notice_expiry: Option<Task<()>>,
}

impl State {
    pub(super) fn new(settings: &Settings, local: &str, server: &str) -> Self {
        Self {
            host: settings.remote_control_source(local, server),
            dispatch_connection: None,
            awaiting_view: false,
            undo_settled: None,
            notices: VecDeque::new(),
            notice_expiry: None,
        }
    }

    pub(super) fn has_notices(&self) -> bool {
        !self.notices.is_empty()
    }

    pub(super) fn pin_host(&mut self, host: Option<HostIdentity>) {
        // A replacement row must not acquire the old socket's attachment.
        self.host = host;
    }

    pub(super) fn host(&self) -> Option<&HostIdentity> {
        self.host.as_ref()
    }

    pub(super) fn dispatch_connection(&self) -> Option<u64> {
        self.dispatch_connection
    }

    pub(super) fn await_view(&mut self) {
        self.awaiting_view = true;
        self.undo_settled = None;
    }

    pub(super) fn accepted_view(&mut self) {
        self.awaiting_view = false;
    }

    pub(super) fn track_undo(&mut self) -> watch::Sender<()> {
        let (settled, receipt) = watch::channel(());
        // The ordered worker handles undo requests in FIFO order.
        self.undo_settled = Some(receipt);
        settled
    }

    fn undo_pending(&self) -> bool {
        self.undo_settled.as_ref().is_some_and(|receipt| receipt.has_changed().is_ok())
    }
}

pub(super) fn read_settings() -> Option<Settings> {
    Settings::settings_path().and_then(|path| Settings::load_from_path_checked(&path).ok())
}

struct Call {
    ctl: Control,
    connection: u64,
    rt: Handle,
    id: String,
}

impl Call {
    fn reply(&self, result: Result<(), &Refusal>) {
        reply(&self.rt, &self.ctl, self.connection, &self.id, result);
    }
}

fn reply(rt: &Handle, ctl: &Control, connection: u64, id: &str, result: Result<(), &Refusal>) {
    let wait = ctl.request_on_connection(connection, "client.reply", remote::reply(id, result));
    rt.spawn(async move {
        let _ = wait.await;
    });
}

#[derive(Debug, PartialEq, Eq)]
struct Destination {
    workspace: EntityId,
    incarnation: u64,
    navigation: u64,
    session: String,
    tab: Option<String>,
    pane: Option<Location>,
}

impl Destination {
    fn capture(ws: &Workspace, workspace: EntityId) -> Self {
        let tab = if ws.is_quick_terminal() { ws.stage_tab() } else { ws.snapshot().active_window() };
        let pane = tab.and_then(|tab| Some(Location::new(ws.shown_id(), tab.id()?, tab.focused_block_id()?)));
        Self {
            workspace,
            incarnation: ws.incarnation(),
            navigation: ws.navigation,
            session: ws.shown_id().to_owned(),
            tab: tab.and_then(|tab| tab.id()).map(str::to_owned),
            pane,
        }
    }
}

struct Pending {
    call: Call,
    destination: Destination,
    payload: Value,
}

fn refused(text: &str) -> Refusal {
    Refusal::new(Code::Refused, text)
}

fn authorize<'a>(
    settings: &Settings,
    expected: Option<&'a HostIdentity>,
    local: &str,
    source: &str,
) -> Result<&'a HostIdentity, Refusal> {
    if !settings.remote_control {
        return Err(refused(remote::OFF));
    }
    let host = expected.ok_or_else(|| refused(DENIED))?;
    if settings.remote_control_source(local, source).as_ref() != Some(host)
        || !settings.remote_control_granted(host)
        || matches!(host, HostIdentity::Saved { .. }) && settings.script_question_host(source).is_some_and(|h| h.paused)
    {
        return Err(refused(DENIED));
    }
    Ok(host)
}

pub(super) fn fresh_permissions(
    expected: Option<&HostIdentity>,
    local: &str,
    source: &str,
) -> Result<Settings, Refusal> {
    let settings = read_settings().ok_or_else(|| refused("Could not read Remote Control settings."))?;
    authorize(&settings, expected, local, source)?;
    Ok(settings)
}

fn restrict_host(
    plan: &mut Plan,
    settings: &Settings,
    hosts: &[crate::switcher::ListedHost],
    local: &str,
    source: &HostIdentity,
    workspace_settings: &Settings,
) -> Result<(), Refusal> {
    let Plan::Command { command: Command::Host(_, asked), .. } = plan else { return Ok(()) };
    // No argument would open the unrestricted host picker rather than resolve a destination.
    let name = asked.as_deref().ok_or_else(|| refused(DESTINATION))?.trim();
    let endpoint = rex_core::server::permission_endpoint(name);
    let host = hosts
        .iter()
        .find(|h| endpoint.is_some() && rex_core::server::permission_endpoint(&h.address) == endpoint)
        .or_else(|| hosts.iter().find(|h| h.name.eq_ignore_ascii_case(name)))
        .or_else(|| hosts.iter().find(|h| h.remote_id.as_deref() == Some(name)))
        .ok_or_else(|| refused(DESTINATION))?;
    // The native picker and host link use case-folded addresses. SSH consent
    // cannot use those aliases: OpenSSH may use the original destination.
    let unambiguous = |profile: &Settings| {
        profile.remote_control_source(local, &host.address).as_ref() == Some(source)
            && !profile.remote_hosts.iter().any(|row| {
                rex_core::server::same_server(&row.address, &host.address)
                    && profile.remote_control_source(local, &row.address).as_ref() != Some(source)
            })
    };
    let expected_row = match source {
        HostIdentity::Saved { id, .. } => Some(id.as_str()),
        HostIdentity::Local(_) => None,
    };
    let dispatched = crate::host_picker::find(hosts, &host.address);
    if !unambiguous(settings)
        || !unambiguous(workspace_settings)
        || dispatched.is_none_or(|row| !std::ptr::eq(row, host) || row.remote_id.as_deref() != expected_row)
    {
        return Err(refused(DESTINATION));
    }
    *asked = Some(host.address.clone());
    Ok(())
}

impl Workspace {
    fn remote_focus(&self) -> Option<String> {
        if self.is_quick_terminal() {
            self.quick_pane_target(self.main_focused_block()?).map(|target| target.block)
        } else {
            self.server_focused_block()
        }
    }

    pub(super) fn check_remote_send_key(&self, target: Option<&str>) -> Result<(), Refusal> {
        let focused = self.remote_focus();
        if target.is_some() && target != focused.as_deref() {
            return Err(Refusal::new(Code::Refused, "pane.send_key only works on the focused pane."));
        }
        if !focused.is_some_and(|block| self.is_terminal_block(&block)) {
            return Err(Refusal::new(Code::Refused, "pane.send_key needs a terminal pane."));
        }
        Ok(())
    }

    fn check_quick_plan(&self, plan: &Plan) -> Result<(), Refusal> {
        if let Plan::Command { command, block } = plan {
            if !self.allows_quick_command(command) {
                return Err(refused("This command is unavailable in Quick Terminal."));
            }
            if self.role == super::WorkspaceRole::Quick
                && block.as_deref().is_some_and(|id| self.quick_pane_target(id).is_none())
            {
                return Err(refused("That pane is not visible in Quick Terminal."));
            }
        }
        Ok(())
    }

    pub(super) fn perform(
        &mut self,
        plan: crate::remote::Plan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), crate::remote::Refusal> {
        use crate::remote::{Code, Plan, Refusal};
        self.check_quick_plan(&plan)?;
        match plan {
            Plan::Command { command: Command::Setting(name, value), .. } => {
                self.change_setting(name, value, true, window, cx).map_err(|err| Refusal::new(Code::Internal, err))?;
            }
            Plan::Command { command: Command::ApplyNamedTheme(name), .. } => {
                self.apply_named_theme(&name, window, cx)?
            }
            Plan::Command { command: Command::ImportTheme, .. } => self.show_theme_import_request(None, window, cx)?,
            Plan::Command { command: Command::ConfirmThemeImport(path), .. } => {
                self.show_theme_import_request(Some(path), window, cx)?;
            }
            Plan::Command { command: Command::Appearance(choice), .. } => {
                let scheme = crate::settings::ColorScheme::from_appearance(choice);
                self.commit_appearance(Some(scheme), window, cx).map_err(|err| Refusal::new(Code::Internal, err))?;
            }
            Plan::Command { command: Command::SwitchAppearance, .. } => {
                self.commit_appearance(None, window, cx).map_err(|err| Refusal::new(Code::Internal, err))?;
            }
            Plan::Command { command: Command::SendKey(key), block } => {
                if self.role == super::WorkspaceRole::Quick {
                    let target = self.main_surface_target(cx).ok_or_else(|| refused(MOVED))?;
                    if block.as_deref().is_some_and(|id| id != target.block) {
                        return Err(refused(MOVED));
                    }
                    self.send_main_surface_key(Some(target), key, &[], None, cx);
                } else {
                    self.send_remote_key(key, block.as_deref(), cx);
                }
            }
            // A held shortcut skips a move it can't send, but a remote caller would read that as success.
            Plan::Command { command: Command::MoveTabToSession(forward), .. } => {
                self.send_adjacent_tab_move(forward, cx).map_err(tab_transfer_refusal)?;
            }
            Plan::Command { command: Command::MoveTabToChosenSession, .. } => {
                let source = self.tab_session_picker_source(None).map_err(tab_transfer_refusal)?;
                if self.script_question_submitting() {
                    return Err(refused("Wait for the script question’s answer to finish sending."));
                }
                let mode = Mode::MoveTabToSession(source);
                if self.palette.as_ref().is_none_or(|p| p.mode != mode) {
                    self.open_palette(mode, window, cx);
                }
            }
            Plan::Command { command: Command::ShowTabWindow(tab), .. } => {
                self.show_tab_window(tab.as_deref(), cx).map_err(refused)?;
            }
            Plan::Command { command: Command::RestoreTabWindow(tab), .. } => {
                self.restore_tab_window(tab.as_deref(), cx).map_err(refused)?;
            }
            Plan::Command { command: Command::ShowPaneWindow, block } => {
                self.open_pane_window(block.as_deref(), window, cx).map_err(refused)?;
            }
            Plan::Command { command, block } => {
                if self.has_presenter_windows()
                    && let Some(block) = block.as_deref()
                {
                    if let Some(result) = self.perform_on_presented_pane(&command, block, cx) {
                        return result;
                    }
                    if !self.surface_presents(super::presenters::Presenter::Main, block) {
                        return Err(refused("That pane isn’t visible in either window. Select its tab first."));
                    }
                }
                let prior_target = block.map(|block| self.surface.target.replace(block));
                self.command_in_with_intent(command, SwitchIntent::Automatic, window, cx);
                if let Some(prior_target) = prior_target {
                    self.surface.target = prior_target;
                }
            }
            Plan::Mode { action, args } => {
                self.mode_action(action, args.as_ref());
            }
        }
        cx.notify();
        Ok(())
    }

    pub(super) fn send_remote_key(
        &mut self,
        key: rex_core::keys::RexKey,
        target: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(block) = self.remote_focus().filter(|block| self.is_terminal_block(block)) else { return };
        if target.is_some_and(|target| target != block) {
            return;
        }
        if self.focus_order.pane_input_pending(self.accepted_epoch()) {
            if let Some(block) = target {
                let deferred = self.input.as_ref().and_then(|input| {
                    input.addressed_key_after_focus(self.accepted_epoch(), self.shown_id(), block, key.to_json())
                });
                self.queue_ordered_key(deferred);
            } else {
                self.send_key_after_relative_focus(key, &[], None);
            }
            self.note_pane_key();
            return;
        }
        self.prepare_terminal_input(&block, cx);
        if let Some(input) = &self.input {
            if target.is_some() {
                input.key_to_block_on_connection(self.accepted_epoch(), self.shown_id(), &block, key.to_json(), &[]);
            } else {
                input.key(self.shown_id(), Some(&block), key.to_json(), &[]);
            }
            self.note_pane_key();
            self.ends.typed(&block, Instant::now());
        }
    }

    pub(crate) fn is_remote_control_dispatch(&self) -> bool {
        self.remote_control.dispatch_connection().is_some()
    }

    pub(super) fn perform_requested(&mut self, connection: u64, payload: &Value, cx: &mut Context<Self>) {
        if payload["action"] == rex_core::open_request::ACTION {
            self.open_requested(connection, payload, cx);
            return;
        }
        let (Some(id), Some(ctl)) = (payload["call_id"].as_str(), self.installed_control().cloned()) else { return };
        let call = Call { ctl, connection, rt: self.rt.clone(), id: id.to_owned() };
        // Granting Remote Control can't make an unknown action available.
        let action = payload["action"].as_str().unwrap_or_default();
        if self.actions.entry(action).is_none() {
            return call.reply(Err(&remote::unknown_action(action)));
        }
        let settings = match self.perform_permissions(connection) {
            Ok(settings) => settings,
            Err(why) => return call.reply(Err(&why)),
        };
        let (plan, read) = match self.remote_plan(payload, &settings, true, None) {
            Ok(prepared) => prepared,
            Err(why) => return call.reply(Err(&why)),
        };
        let mut payload = payload.clone();
        if let Plan::Command { command: Command::ShowPaneWindow, block } = plan {
            // Even when the requester omitted the pane, don't follow focus between receipt and dispatch.
            let Some(block) = block else { return call.reply(Err(&refused("Choose a floating pane"))) };
            payload["block_id"] = json!(block);
        }
        let Some(handle) = self.surface.window_handle.downcast::<Workspace>() else {
            return call.reply(Err(&Refusal::new(Code::Internal, GONE)));
        };
        let pending = Pending { call, destination: Destination::capture(self, cx.entity_id()), payload };
        if let Some(session) = read {
            let wait =
                pending.call.ctl.request_on_connection(connection, "session.view", json!({"session_id": session}));
            let read = self.rt.spawn(wait);
            cx.spawn(async move |_, cx| {
                let view = read.await.ok().and_then(Result::ok).map(session::unwrap_view);
                cx.update(|cx| pending.finish(handle, Some((&session, view.as_ref())), cx));
            })
            .detach();
        } else {
            // An occluded window might not draw a frame. Dispatch at the end of this update.
            cx.defer(move |cx| pending.finish(handle, None, cx));
        }
    }

    fn perform_permissions(&self, connection: u64) -> Result<Settings, Refusal> {
        if !self.current_control(connection) || !matches!(self.status(), Link::Up | Link::Restored(_)) {
            return Err(refused(MOVED));
        }
        let settings = fresh_permissions(self.remote_control.host(), &self.local_server, self.endpoint())?;
        if self.remote_control.awaiting_view {
            return Err(refused("The window is still recovering its session view."));
        }
        Ok(settings)
    }

    fn remote_plan(
        &self,
        payload: &Value,
        settings: &Settings,
        read_missing: bool,
        fetched: Option<(&str, &Value)>,
    ) -> Result<(Plan, Option<String>), Refusal> {
        let view = self.snapshot();
        let block_tabs: HashMap<_, _> = view
            .windows()
            .filter_map(|w| Some((w.id()?, w)))
            .flat_map(|(id, w)| w.blocks().filter_map(move |b| Some((b.id()?, id))))
            .filter(|(b, _)| !self.terminals.is_suppressed(b))
            .collect();
        let blocks: Vec<_> = block_tabs.keys().map(|b| (*b).to_owned()).collect();
        // Focused commands can discard an explicit address once it matches focus.
        // Resolve against the same stage at receipt and again at deferred dispatch.
        let focused = self.remote_focus().filter(|id| !self.terminals.is_suppressed(id));
        let sessions: Vec<_> = self.sessions.entries.iter().map(|e| e.id.clone()).collect();
        let mut tabs: HashMap<String, Vec<String>> = self
            .sessions
            .entries
            .iter()
            .filter_map(|entry| match self.sidebar_state.tabs_of(&entry.id) {
                Some(crate::sidebar::SessionTabsState::Loaded { tabs, .. }) => {
                    Some((entry.id.clone(), tabs.iter().map(|t| t.id.clone()).collect()))
                }
                _ => None,
            })
            .collect();
        tabs.insert(self.shown_id().to_owned(), view.windows().filter_map(|w| Some(w.id()?.to_owned())).collect());
        if let Some((id, view)) = fetched {
            tabs.insert(
                id.to_owned(),
                SessionView::of(view).windows().filter_map(|w| Some(w.id()?.to_owned())).collect(),
            );
        }
        let mut shown = remote::Shown {
            session_id: self.shown_id(),
            blocks: &blocks,
            block_tabs: &block_tabs,
            focused: focused.as_deref(),
            sessions: self.sessions.is_loaded().then_some(sessions.as_slice()),
            tabs: &tabs,
        };
        let read = read_missing.then(|| remote::tab_to_read(payload, &shown)).flatten().map(str::to_owned);
        let unread_tabs = HashMap::new();
        if read.is_some() {
            // Only session.select fetches tabs. Check its schema and session before reading the tab.
            shown.tabs = &unread_tabs;
        } else if !read_missing && fetched.is_none() && remote::tab_to_read(payload, &shown).is_some() {
            return Err(refused("The requested tab is no longer available."));
        }
        let mut plan = remote::check(payload, &shown, &self.actions, true)?;
        self.check_quick_plan(&plan)?;
        match &plan {
            Plan::Command { command: Command::Host(..), .. } => {
                let source = self.remote_control.host.as_ref().ok_or_else(|| refused(DENIED))?;
                restrict_host(&mut plan, settings, &self.listed_hosts(), &self.local_server, source, &self.settings)?;
            }
            Plan::Command { command: Command::GoToTabNumber(_) | Command::GoToLastTab, .. } if self.is_switching() => {
                return Err(refused("The window is changing sessions."));
            }
            _ => {}
        }
        let scope = self.actions.entry(payload["action"].as_str().unwrap_or_default()).map(|e| e.scope);
        let show_pane = matches!(plan, Plan::Command { command: Command::ShowPaneWindow, .. });
        let implicit_pane =
            (scope == Some(Scope::Pane) || show_pane) && payload["block_id"].as_str().is_none_or(str::is_empty);
        let focus_relative = implicit_pane || scope == Some(Scope::Focused);
        if self.has_presenter_windows() && (focus_relative || uses_current_tab(&plan)) {
            return Err(refused(TWO_WINDOWS));
        }
        if focus_relative && self.post_restore.is_some() {
            return Err(refused("The window is waiting for the restored tab’s session view."));
        }
        if focus_relative && self.announced_after(self.shown_id(), self.view_floor()) {
            return Err(refused("The window is waiting for an updated session view."));
        }
        if focus_relative
            && (self.is_switching()
                || self.pending_pane_focus().is_some()
                || self.focus_request_pending(self.accepted_epoch())
                || self.remote_control.undo_pending())
        {
            return Err(refused("The window is changing its focused pane."));
        }
        if focus_relative && focused.is_none() && (self.is_quick_terminal() || self.server_focused_block().is_some()) {
            return Err(refused(MOVED));
        }
        if scope == Some(Scope::Pane)
            && let Plan::Command { block, .. } = &mut plan
        {
            // The server may move focus before it handles this command, even if the app hasn't seen it yet.
            *block = block.take().or(focused);
        }
        Ok((plan, read))
    }

    pub(crate) fn show_remote_control_notice(&mut self, text: SharedString, cx: &mut Context<Self>) {
        let notices = &mut self.remote_control.notices;
        if notices.len() == NOTICE_LIMIT {
            notices.pop_front();
        }
        notices.push_back((Instant::now(), text));
        self.schedule_remote_notice_expiry(cx);
        cx.notify();
    }

    fn schedule_remote_notice_expiry(&mut self, cx: &mut Context<Self>) {
        if self.remote_control.notice_expiry.is_some() {
            return;
        }
        let Some((at, _)) = self.remote_control.notices.front() else { return };
        let wait = (*at + NOTICE_TIME).saturating_duration_since(Instant::now());
        self.remote_control.notice_expiry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |ws, cx| {
                let now = Instant::now();
                ws.remote_control.notices.retain(|(at, _)| now.saturating_duration_since(*at) < NOTICE_TIME);
                ws.remote_control.notice_expiry = None;
                ws.schedule_remote_notice_expiry(cx);
                cx.notify();
            });
        }));
    }

    pub(crate) fn remote_control_notices(&self, theme: &Theme, max_w: f32) -> Vec<AnyElement> {
        self.remote_control
            .notices
            .iter()
            .rev()
            .map(|(_, text)| {
                div()
                    .occlude()
                    .max_w(px(max_w))
                    .px(px(14.0))
                    .py(px(8.0))
                    .rounded(px(10.0))
                    .bg(color(theme.raised))
                    .border_1()
                    .border_color(alpha(theme.accent, 0.45))
                    .text_color(color(theme.text))
                    .child(text.clone())
                    .into_any_element()
            })
            .collect()
    }
}

impl Pending {
    fn finish(&self, handle: WindowHandle<Workspace>, fetched: Option<(&str, Option<&Value>)>, cx: &mut App) {
        let result = handle
            .update(cx, |ws, window, cx| self.dispatch(ws, fetched, window, cx))
            .unwrap_or_else(|_| Err(Refusal::new(Code::Internal, GONE)));
        self.call.reply(result.as_ref().map(|_| ()));
    }

    fn dispatch(
        &self,
        ws: &mut Workspace,
        fetched: Option<(&str, Option<&Value>)>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Result<(), Refusal> {
        if self.destination.workspace != cx.entity_id() {
            return Err(refused(MOVED));
        }
        if self.destination != Destination::capture(ws, cx.entity_id())
            || ws.has_chosen_host_switch()
            || ws.was_destroyed()
        {
            return Err(refused(MOVED));
        }
        let settings = ws.perform_permissions(self.call.connection)?;
        let fetched = match fetched {
            Some((id, Some(view)))
                if SessionView::of(view).supersedes(id, 0)
                    && matches!(view.get("windows"), Some(Value::Array(_) | Value::Null)) =>
            {
                Some((id, view))
            }
            Some(_) => return Err(refused("Could not read the requested tab's session.")),
            None => None,
        };
        let (mut plan, _) = ws.remote_plan(&self.payload, &settings, false, fetched)?;
        match &mut plan {
            Plan::Command { command: Command::MoveTabToNewWindow, .. } => {
                ws.tab_for_new_window(None).map_err(tab_move_refusal)?;
            }
            Plan::Command { command: Command::FloatTab(None), .. } => {
                ws.can_float_tab(None).map_err(refused)?;
            }
            Plan::Command { command: Command::UndoClose, .. } if ws.close_connection().is_none() => {
                return Err(refused(crate::commands::UNDO_CLOSE_DISCONNECTED));
            }
            Plan::Command { command: Command::SendKey(_), block } => {
                ws.check_remote_send_key(block.as_deref())?;
                // Do not let a relative key follow a later focus change in the input queue.
                if block.is_none() {
                    *block = ws.remote_focus();
                }
            }
            _ => {}
        }
        let entry = ws.actions.entry(self.payload["action"].as_str().unwrap_or_default()).unwrap();
        let host_name = settings.script_question_host(ws.endpoint()).map(|h| h.name.as_str()).unwrap_or("Remote Host");
        let host_name = match ws.remote_control.host {
            Some(HostIdentity::Local(_)) => "This Computer",
            _ if !attach_failure::safe_host_name(host_name) => "Remote Host",
            _ => host_name,
        };
        let notice = notice(host_name, &self.payload["requester"], entry.declared_title.unwrap_or(&entry.title));
        ws.remote_control.dispatch_connection = Some(self.call.connection);
        let result = ws.perform(plan, window, cx);
        ws.remote_control.dispatch_connection = None;
        if result.as_ref().err().is_none_or(|why| why.code == Code::Internal) {
            ws.show_remote_control_notice(notice.into(), cx);
        }
        if let Err(why) = &result
            && why.code == Code::Internal
        {
            ws.toast(why.message.clone(), true);
            cx.notify();
        }
        result
    }
}

fn tab_transfer_refusal(why: NotSent) -> Refusal {
    match why {
        NotSent::Unavailable(why) => tab_move_refusal(why),
        NotSent::NotReady => refused(TAB_MOVE_NOT_READY),
        NotSent::Disconnected | NotSent::OtherHost | NotSent::Closing | NotSent::SourceNotShown => {
            refused(why.message())
        }
    }
}

fn tab_move_refusal(why: crate::tab_menu::TabMoveUnavailable) -> Refusal {
    let code = match why {
        crate::tab_menu::TabMoveUnavailable::RequiresRevision => Code::NotSupported,
        _ => Code::Refused,
    };
    Refusal::new(code, why.message())
}

fn uses_current_tab(plan: &Plan) -> bool {
    matches!(
        plan,
        Plan::Command {
            command: Command::CloseCurrentTab
                | Command::RenameTab
                | Command::CloseOtherTabs
                | Command::NextTab
                | Command::PrevTab
                | Command::MoveTab(_)
                | Command::MoveTabToNewWindow
                | Command::MoveTabToSession(_)
                | Command::MoveTabToChosenSession
                | Command::ShowTabWindow(None)
                | Command::MoveIntoCurrentTab(_)
                | Command::FloatTab(None)
                | Command::NewFloat
                | Command::MinimizeFloats
                | Command::BalanceSplits
                | Command::MuteTab { window: None, .. }
                | Command::TabUnread { window: None, block: None, .. },
            ..
        }
    )
}

fn notice(host: &str, requester: &Value, action: &str) -> String {
    let info = &requester["info"];
    let who = match info["kind"].as_str() {
        Some("cli") => "CLI".to_owned(),
        Some("app") => clean(info["name"].as_str().unwrap_or_default(), "App"),
        Some("script") => "Script".to_owned(),
        _ => "Unknown requester".to_owned(),
    };
    // The server vouches for the principal; it is display-only under this policy.
    let principal = &requester["principal"];
    let identity = match (principal["kind"].as_str(), principal["transport"].as_str()) {
        (Some("peer"), Some("unix")) => "Unix peer",
        (Some("peer"), _) => "Peer",
        (Some("tailscale"), _) => "Tailscale",
        (Some("anonymous"), _) => "Anonymous",
        _ => "Unknown identity",
    };
    format!("{} · {who} ({identity}) · {action}", clean(host, "Remote Host"))
}

fn clean(text: &str, fallback: &str) -> String {
    let shown: String = text.chars().take(48).filter(|c| {
        !c.is_control() && !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '·')
    }).collect();
    let shown = shown.trim();
    if shown.is_empty() { fallback.to_owned() } else { shown.to_owned() }
}
