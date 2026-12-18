//! The Rex Ox Diagnostics window: a window of its own, with a page list like
//! Settings', for the app's binaries, the connected server, and a console for
//! calling the control API.

pub(crate) mod binary;
mod model;
mod receipt;

pub(crate) use receipt::receipt_changed;

use std::{
    future::Future,
    time::{Duration, Instant, SystemTime},
};

use gpui_kit::{
    base::{TextSelectionLayer, TextView},
    component::input::{Input, InputEvent, InputState, Textarea, TextareaState},
    prelude::*,
    *,
};
use rex_core::{
    control::{ConnectionInfo, Control},
    session::{ServerStatus, ServerVersion},
};
use serde_json::{Value, json};

pub(crate) use self::model::{ConnectionId, Link, ReceiptDestination, Target, WorkspaceId};
use self::{
    binary::BinaryInfo,
    model::{Outcome, Page, Selection, ServerFacts, TargetChange, Ticket},
};
use crate::{
    chrome::{
        ButtonGroup, client_frame_insets, frame_corner_radii, frame_resize_clearance, watch_window_buttons,
        window_buttons, window_frame, window_menu,
    },
    icons::{IconName, compact},
    popover, scrollbars,
    settings_window::kit::{self, ButtonStyle, TileSize},
    theme::{Theme, alpha, color},
    workspace::{EditorThemePreview, Workspace, workspace_windows, write_explicit_clipboard},
};

const SIDEBAR_W: f32 = 208.0;
const HEADER_H: f32 = 48.0;
const CONTENT_MAX_W: f32 = 700.0;
const TOAST_TTL: Duration = Duration::from_millis(2600);
const TARGET_REFRESH: Duration = Duration::from_millis(400);
/// How often the Server page reads the server again while it is showing.
const SERVER_REFRESH: Duration = Duration::from_secs(2);
/// The completions shown under the method field at once.
const COMPLETIONS: usize = 8;

/// What invoking Rex Ox Diagnostics does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Show {
    /// Nothing is showing it: open a window.
    Open,
    /// One is: bring it forward.
    Raise,
}

/// Diagnostics shares one window across all workspaces.
pub fn show(open: usize) -> Show {
    if open == 0 { Show::Open } else { Show::Raise }
}

enum BinaryLoad {
    Loading,
    Ready(Vec<BinaryInfo>),
}

enum Methods {
    Idle,
    Loading,
    Ready(Vec<String>),
    Failed(String),
}

struct ApiState {
    method_input: Entity<InputState>,
    payload_input: Entity<TextareaState>,
    /// The method whose name the completion list is filtered by.
    query: String,
    methods: Methods,
}

impl ApiState {
    fn completions(&self) -> Vec<&str> {
        match &self.methods {
            Methods::Ready(methods) => model::completions(&self.query, methods, COMPLETIONS),
            _ => Vec::new(),
        }
    }
}

pub struct DiagnosticsWindow {
    page: Page,
    selection: Selection,
    targets: Vec<Target>,
    target_menu: bool,
    target_task: Option<Task<()>>,
    theme: Theme,
    focus: FocusHandle,
    scroll: ScrollHandle,
    target_scroll: ScrollHandle,
    title_press: bool,
    toast: Option<(SharedString, Instant)>,
    binary: BinaryLoad,
    server: ServerFacts,
    server_reading: bool,
    server_read_at: Option<Instant>,
    receipt: receipt::Disclosure,
    api: ApiState,
    _subs: Vec<Subscription>,
}

impl DiagnosticsWindow {
    fn new(target: Option<Target>, page: Page, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let method_input = cx.new(|cx| InputState::new(window, cx).placeholder("session.list"));
        let payload_input =
            cx.new(|cx| TextareaState::new(window, cx).rows(5).placeholder("Optional; blank sends no payload"));
        let subs = vec![
            cx.subscribe_in(&method_input, window, |diag, entity, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    diag.api.query = entity.read(cx).value().to_string();
                    cx.notify();
                }
            }),
            cx.observe_global::<EditorThemePreview>(|_, cx| cx.notify()),
            cx.observe_global::<kit::IconStyleNow>(|_, cx| cx.notify()),
            cx.observe_window_visibility(window, |diag, _, window, cx| diag.update_target_poll(window, cx)),
        ];
        let mut selection = Selection::default();
        selection.select(target);
        if let Some(ticket) = selection.receipt_ticket() {
            crate::workspace::revoke_other_receipt(Some(ticket.destination), cx);
        }
        cx.defer_in(window, |diag, window, cx| {
            diag.sync_targets(window, cx);
            diag.refresh_page(cx);
        });
        let bounds_window = window.window_handle().window_id().as_u64();
        cx.on_release(move |_, _| crate::bounds::close_window(bounds_window)).detach();
        let mut this = Self {
            page,
            selection,
            targets: Vec::new(),
            target_menu: false,
            target_task: None,
            theme,
            focus: focus.clone(),
            scroll: ScrollHandle::new(),
            target_scroll: ScrollHandle::new(),
            title_press: false,
            toast: None,
            binary: BinaryLoad::Loading,
            server: ServerFacts::default(),
            server_reading: false,
            server_read_at: None,
            receipt: receipt::Disclosure::new(cx),
            api: ApiState { method_input, payload_input, query: String::new(), methods: Methods::Idle },
            _subs: subs,
        };
        focus.focus(window, cx);
        this.update_target_poll(window, cx);
        this.load_binaries(cx);
        this
    }

    pub(crate) fn apply_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            cx.notify();
        }
    }

    pub(crate) fn select_target(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.target_menu = false;
        self.receipt.subject_menu = false;
        let change = self.selection.select(Some(target));
        self.apply_target_change(change, window, cx);
        cx.notify();
    }

    fn sync_targets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspaces = workspace_windows(cx);
        let mut targets: Vec<_> =
            workspaces.iter().filter_map(|&handle| workspace_target(handle, cx).map(|(_, target)| target)).collect();
        targets.sort_unstable_by_key(|target| target.id.window);
        let old = self.selection.target.clone();
        // A workspace can be leased while it opens Diagnostics. An unreadable
        // window is still open; keep the choice until it can be read again.
        let selected_unreadable = old.as_ref().is_some_and(|selected| {
            let id = selected.id.window;
            workspaces.iter().any(|handle| handle.window_id().as_u64() == id)
                && !targets.iter().any(|target| target.id.window == id)
        });
        if !selected_unreadable {
            let change = self.selection.refresh(&targets);
            self.apply_target_change(change, window, cx);
        }
        if self.targets != targets || self.selection.target != old {
            self.targets = targets;
            cx.notify();
        }
    }

    fn apply_target_change(&mut self, change: TargetChange, window: &mut Window, cx: &mut Context<Self>) {
        if change == TargetChange::Unchanged {
            return;
        }
        crate::workspace::revoke_other_receipt(self.selection.receipt_ticket().map(|ticket| ticket.destination), cx);
        self.server = ServerFacts::default();
        self.server_reading = false;
        self.server_read_at = None;
        self.api.methods = Methods::Idle;
        if change == TargetChange::Destination {
            self.receipt.reset_subject();
            // Setting the values also clears undo history, which belongs to the destination.
            self.api.query.clear();
            self.api.method_input.update(cx, |input, cx| input.set_value("", window, cx));
            self.api.payload_input.update(cx, |input, cx| input.set_value("", window, cx));
            self.toast = None;
        }
    }

    fn live_workspace<'a>(&self, ticket: Ticket, cx: &'a App) -> Option<&'a Workspace> {
        let (ws, live) = workspace_target(WindowHandle::new(WindowId::from(ticket.workspace.window)), cx)?;
        self.selection.accepts(ticket, &live).then_some(ws)
    }

    fn live_connection(&self, ticket: Ticket, cx: &App) -> Option<LiveConnection> {
        let ws = self.live_workspace(ticket, cx)?;
        Some(LiveConnection { ctl: ws.installed_control()?.clone(), rt: ws.rt.clone(), epoch: ticket.connection.epoch })
    }

    fn pick_target(&mut self, workspace: WorkspaceId, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_targets(window, cx);
        if let Some(live) = self.targets.iter().find(|live| live.id == workspace).cloned() {
            self.select_target(live, window, cx);
            self.refresh_page(cx);
        }
    }

    fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if page == self.page {
            return;
        }
        self.page = page;
        self.target_menu = false;
        self.receipt.subject_menu = false;
        if page == Page::Server {
            self.server_read_at = None;
        }
        if page == Page::Api && matches!(self.api.methods, Methods::Failed(_)) {
            self.api.methods = Methods::Idle;
        }
        self.sync_targets(window, cx);
        self.refresh_page(cx);
        self.update_target_poll(window, cx);
        cx.notify();
    }

    fn update_target_poll(&mut self, window: &Window, cx: &Context<Self>) {
        if self.page == Page::Binary || !window.is_visible() {
            self.target_task = None;
        } else if self.target_task.is_none() {
            self.target_task = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(TARGET_REFRESH).await;
                    if this
                        .update_in(cx, |diag, window, cx| {
                            diag.sync_targets(window, cx);
                            diag.refresh_page(cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
    }

    fn refresh_page(&mut self, cx: &mut Context<Self>) {
        match self.page {
            Page::Server => self.refresh_server(cx),
            Page::Api => self.load_methods(cx),
            Page::Binary => {}
        }
    }

    fn toast(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.toast = Some((message.into(), now));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_TTL).await;
            let _ = this.update(cx, |diag, cx| {
                if diag.toast.as_ref().is_some_and(|(_, at)| *at == now) {
                    diag.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn copy(&mut self, value: String, label: &str, cx: &mut Context<Self>) {
        write_explicit_clipboard(value, cx);
        self.toast(format!("Copied {label}"), cx);
    }

    fn dismiss_menus_on_press(&mut self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let target = std::mem::take(&mut self.target_menu);
        let subject = std::mem::take(&mut self.receipt.subject_menu);
        if target || subject {
            cx.notify();
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, m) = (&ev.keystroke.key, ev.keystroke.modifiers);
        let escape = key == "escape" && m == Modifiers::default();
        let close = m.control && !m.alt && !m.shift && !m.platform && key.eq_ignore_ascii_case("w");
        if escape && (self.target_menu || self.receipt.subject_menu) {
            self.target_menu = false;
            self.receipt.subject_menu = false;
            cx.notify();
            cx.stop_propagation();
        } else if escape || close {
            window.remove_window();
            cx.stop_propagation();
        } else if self.page == Page::Server && key == "tab" && !m.control && !m.alt && !m.platform {
            if m.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
        }
    }

    /// Reads both executables and hashes them off the UI thread.
    fn load_binaries(&mut self, cx: &mut Context<Self>) {
        self.binary = BinaryLoad::Loading;
        cx.spawn(async move |this, cx| {
            let infos = cx.background_executor().spawn(async { binary::read_all() }).await;
            let _ = this.update(cx, |diag, cx| {
                diag.binary = BinaryLoad::Ready(infos);
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_server(&mut self, cx: &mut Context<Self>) {
        if self.server_reading || self.server_read_at.is_some_and(|at| at.elapsed() < SERVER_REFRESH) {
            return;
        }
        let Some(ticket) = self.selection.ticket() else { return };
        let Some(live) = self.live_connection(ticket, cx) else { return };
        self.server_reading = true;
        // These independent reads are all dispatched now on the same handshake.
        // No reader can later wake up and issue another request after a switch.
        let info = live.ctl.connection_info();
        let status = live.call("server.status", json!({}));
        let version = live.call("server.version", json!({}));
        let clients = live.call("client.list", json!({}));
        cx.spawn(async move |this, cx| {
            let (status, version, clients) = futures::join!(status, version, clients);
            let _ = this.update(cx, |diag, cx| {
                if diag.live_workspace(ticket, cx).is_some() {
                    diag.server = server_facts(info, status, version, clients);
                    diag.server_reading = false;
                    diag.server_read_at = Some(Instant::now());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn load_methods(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.api.methods, Methods::Idle) {
            return;
        }
        let Some(ticket) = self.selection.ticket() else { return };
        let Some(live) = self.live_connection(ticket, cx) else { return };
        let reply = live.call("help.all", json!({}));
        self.api.methods = Methods::Loading;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |diag, cx| {
                if diag.live_workspace(ticket, cx).is_some() {
                    diag.api.methods = match result {
                        Ok(help) => Methods::Ready(model::method_names(&help)),
                        Err(err) => Methods::Failed(format!("{err:#}")),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Fills the method field from a completion and puts the caret back in it.
    fn pick_method(&mut self, method: &str, window: &mut Window, cx: &mut Context<Self>) {
        let method = method.to_owned();
        self.api.method_input.update(cx, |input, cx| input.set_value(method.clone(), window, cx));
        self.api.query = method;
        self.api.method_input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn send(&mut self, ticket: Ticket, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.pending_call().is_some() {
            return;
        }
        let Some(live) = self.live_connection(ticket, cx) else {
            self.sync_targets(window, cx);
            return;
        };
        let method = self.api.method_input.read(cx).value().trim().to_owned();
        if method.is_empty() {
            self.toast("Type a method to call", cx);
            return;
        }
        let started = Instant::now();
        let at = SystemTime::now();
        if model::manages_device_pairing(&method) {
            self.selection.log.error(
                &method,
                at,
                started.elapsed(),
                "Device pairing isn't available here. Use the Rex command line on the server to manage devices.",
            );
            cx.notify();
            return;
        }
        if method == "session.bootstrap" {
            // The console uses the workspace's connection, which is already set up.
            self.selection.log.error(
                &method,
                at,
                started.elapsed(),
                "This request needs a new connection. Use the Rex command line to send it.",
            );
            cx.notify();
            return;
        }
        if rex_core::program_resume::is_details_method(&method) {
            self.selection.log.error(&method, at, started.elapsed(), model::PRIVATE_DETAILS_REFUSAL);
            cx.notify();
            return;
        }
        let payload = match model::parse_payload(&self.api.payload_input.read(cx).value()) {
            Ok(payload) => payload,
            Err(message) => {
                // Nothing was sent, so the log says that rather than showing a
                // request the server never saw.
                self.selection.log.error(&method, at, started.elapsed(), message);
                cx.notify();
                return;
            }
        };
        // Diagnostics shares the workspace client, but not its close queue or undo holds.
        if matches!(method.to_ascii_lowercase().as_str(), "block.close" | "session.close_window" | "session.destroy")
            && payload.as_object().is_some_and(|args| {
                args.iter().any(|(key, value)| {
                    key.eq_ignore_ascii_case("undoable") && value == true
                        || key.eq_ignore_ascii_case("undoable_for_secs") && value.as_u64().is_some_and(|s| s > 0)
                })
            })
        {
            self.selection.log.error(
                &method,
                at,
                started.elapsed(),
                "For an undoable close, use Close Pane, Close Tab or Close Session in the workspace.",
            );
            cx.notify();
            return;
        }
        if rex_core::program_resume::is_details_request(&method, &payload) {
            self.selection.log.error(&method, at, started.elapsed(), model::PRIVATE_DETAILS_REFUSAL);
            cx.notify();
            return;
        }
        let Some(id) = self.selection.start_call(ticket, &method, started) else { return };
        let reply = live.call(&method, payload);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            // The log shows the server's reply, without the revision the connection adds to block rows.
            let result = reply.await.map(|mut reply| {
                rex_core::block_view::unstamp_rows(&mut reply);
                reply
            });
            let _ = this.update_in(cx, |diag, window, cx| {
                if diag.selection.pending_call() != Some(id) {
                    return;
                }
                if diag.live_workspace(ticket, cx).is_none() {
                    // Resolve the interruption even if Rex Binary has stopped polling.
                    diag.sync_targets(window, cx);
                    return;
                }
                diag.selection.finish_call(id, result);
                cx.notify();
            });
        })
        .detach();
    }

    fn render_sidebar(
        &self,
        theme: &Theme,
        decorations: Decorations,
        buttons: ButtonGroup,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let style = cx.try_global::<kit::IconStyleNow>().copied().unwrap_or_default().0;
        let icons = kit::IconFinish::new(style, theme);
        let hover_bg = kit::control_bg(theme);
        let sel_bg = if theme.dark { alpha(0xffffff, 0.10) } else { alpha(0x000000, 0.08) };
        let mut col = div().flex().flex_col().gap(px(2.0));
        for page in Page::ALL {
            let selected = self.page == page;
            col = col.child(
                div()
                    .id(SharedString::from(format!("diagnostics-nav-{}", page.slug())))
                    .h(px(34.0))
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(sel_bg))
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |diag, _, window, cx| diag.navigate(page, window, cx)))
                    .child(kit::symbol_tile(page.icon_bg(), page.glyph(), TileSize::Small, &icons))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .text_color(color(theme.text))
                            .child(page.label()),
                    ),
            );
        }

        kit::window_sidebar(px(SIDEBAR_W), theme, decorations)
            .child(
                div()
                    .h(px(HEADER_H))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, cx.listener(|diag, _, _, _| diag.title_press = true))
                    .on_mouse_move(cx.listener(|diag, _, window, _| {
                        if std::mem::take(&mut diag.title_press) {
                            window.start_window_move();
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|diag, _, _, _| diag.title_press = false))
                    .on_mouse_down(MouseButton::Right, |ev, window, _| window_menu(window, ev))
                    .children(buttons.render(true, theme, window))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(theme.muted))
                            .child("Diagnostics"),
                    ),
            )
            .child(div().px(px(8.0)).pt(px(2.0)).pb(px(12.0)).child(col))
    }

    fn render_header(
        &self,
        theme: &Theme,
        buttons: ButtonGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("diagnostics-header")
            .h(px(HEADER_H))
            .flex_shrink_0()
            .px(px(16.0))
            .border_b_1()
            .border_color(kit::hairline(theme))
            .flex()
            .items_center()
            .gap(px(12.0))
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, cx.listener(|diag, _, _, _| diag.title_press = true))
            .on_mouse_move(cx.listener(|diag, _, window, _| {
                if std::mem::take(&mut diag.title_press) {
                    window.start_window_move();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|diag, _, _, _| diag.title_press = false))
            .on_mouse_down(MouseButton::Right, |ev, window, _| window_menu(window, ev))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(theme.text))
                    .child(self.page.label()),
            )
            .children(buttons.render(false, theme, window))
    }

    fn render_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            Page::Binary => self.render_binary_page(theme, cx),
            Page::Server => self.render_server_page(theme, cx),
            Page::Api => self.render_api_page(theme, cx),
        }
    }

    fn copy_row(
        &self,
        id: &str,
        label: &'static str,
        value: String,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let copied = value.clone();
        let id = SharedString::from(format!("diag-copy-{id}-{label}"));
        kit::row(
            label,
            None,
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .max_w(px(430.0))
                        .truncate()
                        .font_family(crate::stage::FONT_FAMILY)
                        .text_size(px(11.5))
                        .text_color(color(theme.muted))
                        .child(value),
                )
                .child(kit::button(
                    id,
                    "Copy",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(move |diag, _, _, cx| diag.copy(copied.clone(), label, cx)),
                )),
            theme,
        )
        .into_any_element()
    }

    fn render_binary_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col();
        col = col.child(kit::section_heading("Installation", false, theme));
        match &self.binary {
            BinaryLoad::Loading => {
                col = col.child(kit::card(
                    theme,
                    vec![
                        div()
                            .px(px(14.0))
                            .py(px(12.0))
                            .text_size(px(12.5))
                            .text_color(color(theme.muted))
                            .child("Reading the binaries and their SHA-256…")
                            .into_any_element(),
                    ],
                ));
            }
            BinaryLoad::Ready(infos) => {
                for info in infos {
                    let id = info.kind.replace(' ', "-");
                    let mut rows = vec![self.copy_row(&id, "Kind", info.kind.to_owned(), theme, cx)];
                    rows.push(self.copy_row(&id, "Version", info.version.clone(), theme, cx));
                    if !info.commit.is_empty() {
                        rows.push(self.copy_row(&id, "Commit", info.commit.clone(), theme, cx));
                    }
                    rows.push(self.copy_row(&id, "Path", info.path.clone(), theme, cx));
                    if !info.sha256.is_empty() {
                        rows.push(self.copy_row(&id, "SHA-256", info.sha256.clone(), theme, cx));
                    }
                    col = col.child(kit::section_heading(info.kind, true, theme)).child(kit::card(theme, rows));
                }
            }
        }
        col.child(kit::footnote("SHA-256 is read from the file as it is now.", theme)).into_any_element()
    }

    fn render_connection(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let selected = self.selection.target.as_ref();
        let (dot, status) = match selected.map(|target| target.link) {
            Some(Link::Connected(_)) => (theme.ok, "Connected to Rex"),
            Some(Link::Connecting) => (theme.ansi[11], "Connecting to Rex…"),
            Some(Link::Reconnecting) => (theme.ansi[11], "Reconnecting to Rex…"),
            _ => (theme.muted, "Not connected to Rex"),
        };
        let trigger_text = selected.map_or_else(
            || "Choose host".to_owned(),
            |target| {
                let mut label: String = target.label.chars().take(18).collect();
                if label.len() < target.label.len() {
                    label.push('…');
                }
                match self.targets.iter().position(|t| t.id == target.id) {
                    Some(index) => format!("{label} · {}", index + 1),
                    None => label,
                }
            },
        );
        let trigger = kit::popup_trigger(
            "diag-target",
            "Server",
            &trigger_text,
            self.target_menu,
            theme,
            cx.listener(|diag, _, window, cx| {
                diag.sync_targets(window, cx);
                diag.target_menu = !diag.target_menu;
                if diag.target_menu {
                    diag.target_scroll.set_offset(Point::default());
                }
                diag.receipt.subject_menu = false;
                diag.refresh_page(cx);
                cx.notify();
            }),
        );
        let menu = self.target_menu.then(|| self.render_target_menu(theme, cx));
        let detail = selected.map_or("No workspace selected", |target| target.endpoint.as_str());
        let row = div()
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(div().size(px(8.0)).flex_shrink_0().rounded_full().bg(color(dot)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).truncate().child(status))
                    .child(
                        div().text_size(px(11.5)).text_color(color(theme.muted)).truncate().child(detail.to_owned()),
                    ),
            )
            .child(kit::dropdown(trigger, menu).flex_shrink_0());
        kit::card(theme, vec![row.into_any_element()]).mb(px(10.0))
    }

    fn render_target_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div()
            .id("diag-target-menu")
            .max_h(px(260.0))
            .overflow_y_scroll()
            .track_scroll(&self.target_scroll)
            .pr(scrollbars::TRACK_WIDTH)
            .flex()
            .flex_col()
            .gap(px(2.0));
        let selected = self.selection.target.as_ref().map(|target| target.id);
        let hover_bg = kit::control_hover(theme);
        if self.targets.is_empty() {
            rows = rows.child(kit::footnote("No workspace windows open", theme).pb(px(6.0)));
        }
        for (index, target) in self.targets.iter().enumerate() {
            let id = target.id;
            let label = format!("Window {} · {} — {}", index + 1, target.label, target.endpoint);
            rows = rows.child(
                div()
                    // A press must not transfer to another row when the list changes.
                    .id(format!("diagnostics-target-{}-{}", id.window, id.entity))
                    .h(px(26.0))
                    .flex_shrink_0()
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(12.5))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |diag, _, window, cx| diag.pick_target(id, window, cx)))
                    .child(
                        div()
                            .w(px(16.0))
                            .flex_shrink_0()
                            .when(selected == Some(id), |d| d.child(compact(IconName::Check))),
                    )
                    .child(div().min_w_0().truncate().child(label)),
            );
        }
        popover::card(theme, 1.0)
            .p(px(4.0))
            .min_w(px(180.0))
            .max_w(px(520.0))
            .child(div().relative().child(rows).child(scrollbars::vertical(&self.target_scroll, theme)))
            .into_any_element()
    }

    fn render_server_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let facts = &self.server;
        let endpoint = self.selection.target.as_ref().map_or("Unknown", |t| t.endpoint.as_str());
        let negotiated = self
            .selection
            .ticket()
            .and_then(|ticket| self.live_workspace(ticket, cx))
            .and_then(Workspace::current_control_revision);
        let revision = negotiated.map_or_else(|| "Not connected".to_owned(), |r| format!("r{r}"));
        let value = |text: String| div().text_size(px(12.5)).text_color(color(theme.muted)).child(text);
        let rows = vec![
            kit::row("Version", None, value(facts.version_label()), theme).into_any_element(),
            kit::row("Commit", None, value(facts.commit.clone().unwrap_or_else(|| "Unknown".to_owned())), theme)
                .into_any_element(),
            kit::row("Platform", None, value(facts.platform.clone().unwrap_or_else(|| "Unknown".to_owned())), theme)
                .into_any_element(),
            kit::row("Server API revisions", None, value(facts.offered()), theme).into_any_element(),
            kit::row("Client API offer", None, value(crate::diagnostics::offered_api_range()), theme)
                .into_any_element(),
            kit::row("API revision in use", None, value(revision), theme).into_any_element(),
            kit::row("Uptime", None, value(facts.uptime(SystemTime::now())), theme).into_any_element(),
            kit::row("Endpoint", None, value(endpoint.to_owned()), theme).into_any_element(),
            kit::row("Clients", None, value(facts.client_count()), theme).into_any_element(),
            kit::row(
                "Sessions",
                None,
                value(facts.sessions.map_or_else(|| "Unknown".to_owned(), |n| n.to_string())),
                theme,
            )
            .into_any_element(),
        ];

        div()
            .flex()
            .flex_col()
            .child(self.render_connection(theme, cx))
            .child(self.render_receipt(theme, cx))
            .child(kit::section_heading("Server", false, theme))
            .child(kit::card(theme, rows))
            .children(facts.error.as_deref().map(|error| kit::footnote(error, theme)))
            .child(kit::footnote("Live logs are not shown: the control API has no read-only method for them.", theme))
            .into_any_element()
    }

    fn method_field(&self, enabled: bool, theme: &Theme) -> impl IntoElement {
        let radius = px(8.0);
        div()
            .w(px(340.0))
            .h(px(30.0))
            .px(px(9.0))
            .rounded(radius)
            .bg(kit::control_bg(theme))
            .border_1()
            .border_color(kit::hairline(theme))
            .flex()
            .items_center()
            .child(
                Input::new(&self.api.method_input)
                    .disabled(!enabled)
                    .appearance(false)
                    .bordered(false)
                    .h(px(26.0))
                    .font_family(crate::stage::FONT_FAMILY),
            )
            .map(|frame| {
                crate::text_field_chrome::field_frame(
                    frame,
                    self.api.method_input.clone(),
                    radius,
                    theme,
                    theme.raised,
                    enabled,
                )
            })
    }

    fn render_completions(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ticket = self.selection.ticket()?;
        let names = self.api.completions();
        if names.is_empty() {
            return None;
        }
        let hover = kit::control_hover(theme);
        let mut list = div().flex().flex_col().gap(px(1.0));
        for name in names {
            let name = name.to_owned();
            let shown = name.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("diag-completion-{name}")))
                    .h(px(26.0))
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .font_family(crate::stage::FONT_FAMILY)
                    .text_size(px(12.0))
                    .text_color(color(theme.text))
                    .child(shown)
                    .on_click(cx.listener(move |diag, _, window, cx| {
                        if diag.live_workspace(ticket, cx).is_some() {
                            diag.pick_method(&name, window, cx);
                        }
                    })),
            );
        }
        Some(
            div()
                .px(px(14.0))
                .pb(px(8.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_size(px(10.5)).text_color(color(theme.muted)).child("Matching methods"))
                .child(list)
                .into_any_element(),
        )
    }

    fn render_api_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let ticket = self.selection.ticket().filter(|ticket| self.live_workspace(*ticket, cx).is_some());
        let method_note = match &self.api.methods {
            Methods::Loading => "Reading the method list…",
            Methods::Failed(error) => error,
            _ if ticket.is_none() => "Choose a connected workspace to send a call",
            _ => "Type a method; the list completes from the server's help",
        };
        let method_row = kit::row("Method", Some(method_note), self.method_field(ticket.is_some(), theme), theme);
        let radius = px(8.0);
        let payload_editor = div()
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(div().text_size(px(13.0)).text_color(color(theme.text)).child("JSON Payload"))
            .child(
                div()
                    .w_full()
                    .rounded(radius)
                    .bg(kit::control_bg(theme))
                    .border_1()
                    .border_color(kit::hairline(theme))
                    .px(px(9.0))
                    .py(px(6.0))
                    .child(
                        Textarea::new(&self.api.payload_input)
                            .disabled(ticket.is_none())
                            .appearance(false)
                            .bordered(false)
                            .h(px(120.0))
                            .font_family(crate::stage::FONT_FAMILY),
                    )
                    .map(|frame| {
                        crate::text_field_chrome::field_frame(
                            frame,
                            self.api.payload_input.clone(),
                            radius,
                            theme,
                            theme.raised,
                            ticket.is_some(),
                        )
                    }),
            )
            .child(kit::footnote("Blank input is distinct from an empty JSON object.", theme));

        let sending = self.selection.pending_call().is_some();
        let mut invoke_rows = vec![method_row.into_any_element()];
        if let Some(completions) = self.render_completions(theme, cx) {
            invoke_rows.push(completions);
        }
        invoke_rows.push(payload_editor.into_any_element());
        invoke_rows.push(
            div()
                .px(px(14.0))
                .py(px(10.0))
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(kit::button(
                    "diag-api-send",
                    if sending { "Sending…" } else { "Send" },
                    ButtonStyle::Primary,
                    !sending && ticket.is_some(),
                    theme,
                    cx.listener(move |diag, _, window, cx| {
                        if let Some(ticket) = ticket {
                            diag.send(ticket, window, cx);
                        }
                    }),
                ))
                .into_any_element(),
        );

        let count = self.selection.log.calls.len();
        let calls_heading = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(theme.muted))
                    .child(format!("{count} recorded")),
            )
            .child(kit::button(
                "diag-api-clear",
                "Clear",
                ButtonStyle::Neutral,
                count > 0,
                theme,
                cx.listener(|diag, _, _, cx| {
                    diag.selection.log.clear();
                    cx.notify();
                }),
            ));

        let mut log = div().flex().flex_col().gap(px(8.0));
        if self.selection.log.calls.is_empty() {
            log = log
                .child(div().py(px(6.0)).text_size(px(12.0)).text_color(color(theme.muted)).child("No API calls yet."));
        }
        for call in &self.selection.log.calls {
            let (outcome_color, outcome_bg) = match call.outcome {
                Outcome::Reply => (theme.ok, alpha(theme.ok, 0.14)),
                Outcome::Error => (theme.danger, alpha(theme.danger, 0.14)),
                Outcome::Unanswered => (theme.ansi[11], alpha(theme.ansi[11], 0.16)),
            };
            let mut entry =
                div().flex().flex_col().gap(px(4.0)).pb(px(8.0)).border_b_1().border_color(kit::hairline(theme)).child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .font_family(crate::stage::FONT_FAMILY)
                                .text_size(px(11.0))
                                .text_color(color(theme.muted))
                                .child(call.time()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(crate::stage::FONT_FAMILY)
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(color(theme.text))
                                .child(call.method.clone()),
                        )
                        .child(
                            div()
                                .px(px(7.0))
                                .py(px(1.0))
                                .rounded(px(5.0))
                                .bg(outcome_bg)
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(color(outcome_color))
                                .child(call.outcome.label()),
                        )
                        .child(div().text_size(px(10.5)).text_color(color(theme.muted)).child(call.elapsed_label())),
                );
            let selectable = if call.outcome == Outcome::Reply {
                Some(call.text.as_str())
            } else {
                entry = entry.child(div().text_size(px(11.5)).text_color(color(theme.muted)).child(call.text.clone()));
                call.details.as_deref()
            };
            if let Some(text) = selectable {
                entry = entry.child(
                    TextView::markdown(
                        ElementId::Name(SharedString::from(format!(
                            "diag-api-reply-{}-{}",
                            call.method,
                            call.at.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
                        ))),
                        model::fenced_code(text),
                    )
                    .selectable(true)
                    .text_size(px(11.5)),
                );
            }
            log = log.child(entry);
        }

        div()
            .flex()
            .flex_col()
            .child(self.render_connection(theme, cx))
            .child(kit::section_heading("Invoke", false, theme))
            .child(kit::card(theme, invoke_rows))
            .child(kit::section_heading("Calls", true, theme))
            .child(calls_heading)
            .child(div().pt(px(8.0)).child(log))
            .child(kit::footnote("Call times are UTC.", theme))
            .into_any_element()
    }

    fn render_toast(&self, theme: &Theme) -> Option<AnyElement> {
        let (message, _) = self.toast.as_ref()?;
        Some(
            div()
                .absolute()
                .bottom(px(16.0))
                .right(px(16.0))
                .px(px(12.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .bg(kit::card_bg(theme))
                .border_1()
                .border_color(kit::hairline(theme))
                .text_size(px(12.0))
                .text_color(color(theme.text))
                .child(message.clone())
                .into_any_element(),
        )
    }
}

fn workspace_target(handle: WindowHandle<Workspace>, cx: &App) -> Option<(&Workspace, Target)> {
    // `read` returns an error for a leased window; `entity` would panic.
    let ws = handle.read(cx).ok()?;
    let entity = handle.entity(cx).ok()?.entity_id();
    Some((ws, ws.diagnostics_target(handle.window_id(), entity)))
}

struct LiveConnection {
    ctl: Control,
    rt: tokio::runtime::Handle,
    epoch: u64,
}

impl LiveConnection {
    fn call(&self, method: &str, payload: Value) -> impl Future<Output = anyhow::Result<Value>> + use<> {
        // Queue the request in the same UI turn as the live-target check.
        // Poll the reply on the workspace's Tokio runtime for its deadline.
        let reply = self.ctl.request_on_connection(self.epoch, method, payload);
        let rt = self.rt.clone();
        async move { rt.spawn(reply).await.unwrap_or_else(|_| Err(anyhow::anyhow!("The call stopped before it answered."))) }
    }
}

/// One failed read doesn't hide the other facts.
fn server_facts(
    info: Option<ConnectionInfo>,
    status: anyhow::Result<Value>,
    version: anyhow::Result<Value>,
    clients: anyhow::Result<Value>,
) -> ServerFacts {
    let mut facts = ServerFacts::default();
    if let Some(info) = info.filter(|info| info.server_range_reported) {
        facts.offered_min = Some(info.server_min_revision);
        facts.offered_max = Some(info.server_max_revision);
    }
    match status {
        Ok(status) => {
            let status = ServerStatus::parse(&status);
            facts.started_at = Some(status.started_at);
            facts.sessions = Some(status.session_count);
            if status.api_revision > 0 {
                facts.offered_max = Some(status.api_revision);
            }
            if status.api_revision > 0 || status.api_min_revision > 0 {
                facts.offered_min = Some(status.api_min_revision);
            }
        }
        Err(err) => facts.error = Some(format!("{err:#}")),
    }
    if let Ok(version) = version {
        let version = ServerVersion::parse(&version);
        facts.version = Some(version.rex_version);
        facts.commit = Some(version.commit);
        facts.platform = Some(version.platform);
        if version.api_revision > 0 && version.api_min_revision <= version.api_revision {
            // A reply without a minimum leaves the floor reported by WELCOME or `server.status` in place.
            let floor = match version.api_min_revision {
                0 => facts.offered_min.filter(|min| *min <= version.api_revision).unwrap_or(0),
                min => min,
            };
            facts.offered_min = Some(floor);
            facts.offered_max = Some(version.api_revision);
        } else if version.api_min_revision > 0 && facts.offered_max.is_none() {
            facts.offered_min = Some(version.api_min_revision);
        }
    }
    if let Ok(clients) = clients {
        facts.clients = clients["clients"].as_array().map(Vec::len);
    }
    facts
}

impl Render for DiagnosticsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = EditorThemePreview::get(cx).unwrap_or(&self.theme).clone();
        let now = Instant::now();
        if self.toast.as_ref().is_some_and(|(_, at)| now.duration_since(*at) >= TOAST_TTL) {
            self.toast = None;
        }
        let decorations = window.window_decorations();
        let [left_buttons, right_buttons] = window_buttons(window, cx, false);
        let insets = client_frame_insets(decorations);
        let radii = frame_corner_radii(decorations);
        let Edges { right: resize_right, bottom: resize_bottom, .. } = frame_resize_clearance(decorations);
        let body = self.render_page(&theme, cx);
        let toast = self.render_toast(&theme);

        let root = div()
            .id("diagnostics-window")
            .key_context("RexDiagnostics")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::dismiss_menus_on_press))
            .overflow_hidden()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_br(radii.bottom_right)
            .rounded_bl(radii.bottom_left)
            .size_full()
            .flex()
            .flex_row()
            .bg(kit::content_bg(&theme))
            .text_color(color(theme.text))
            .font_family(".SystemUIFont")
            .text_size(px(13.0))
            .child(TextSelectionLayer)
            .child(self.render_sidebar(&theme, decorations, left_buttons, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .relative()
                    .child(self.render_header(&theme, right_buttons, window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .relative()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("diagnostics-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .mr(resize_right)
                                    .mb(resize_bottom)
                                    .pl(px(26.0))
                                    .pr(px(26.0) - resize_right)
                                    .pt(px(16.0))
                                    .pb(px(16.0) - resize_bottom)
                                    .child(div().w_full().max_w(px(CONTENT_MAX_W)).pb(px(24.0)).child(body)),
                            )
                            .child(
                                scrollbars::vertical(&self.scroll, &theme)
                                    .on_press(cx.listener(Self::dismiss_menus_on_press)),
                            ),
                    )
                    .children(toast),
            );

        window_frame(crate::bounds::frames(root), &theme, decorations, insets, window)
    }
}

pub(crate) fn open(target: Target, theme: Theme, cx: &mut App) -> anyhow::Result<()> {
    open_or_raise(Some(target), None, theme, cx)
}

pub(crate) fn open_binary(endpoint: &str, theme: Theme, cx: &mut App) -> anyhow::Result<()> {
    let target = workspace_windows(cx)
        .into_iter()
        .filter_map(|handle| workspace_target(handle, cx).map(|(_, target)| target))
        .find(|target| rex_core::server::same_server(endpoint, &target.endpoint));
    open_or_raise(target, Some(Page::Binary), theme, cx)
}

fn open_or_raise(target: Option<Target>, page: Option<Page>, theme: Theme, cx: &mut App) -> anyhow::Result<()> {
    let open: Vec<WindowHandle<DiagnosticsWindow>> = cx.windows().into_iter().filter_map(|w| w.downcast()).collect();
    if show(open.len()) == Show::Raise {
        for handle in open {
            if handle
                .update(cx, |diag, window, cx| {
                    if let Some(page) = page {
                        // Binary is independent of the selected workspace and its API call log.
                        diag.navigate(page, window, cx);
                    } else if let Some(target) = &target {
                        diag.select_target(target.clone(), window, cx);
                    }
                    window.activate_window();
                })
                .is_ok()
            {
                return Ok(());
            }
        }
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(860.0), px(600.0)), cx))),
        window_min_size: Some(size(px(640.0), px(460.0))),
        app_id: Some(crate::DESKTOP_APP_ID.into()),
        icon: crate::icons::window_icon(cx.compositor_name()),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        ..gpui_kit::component::TitleBar::window_options()
    };
    let handle = cx.open_window_sync(options, |window, cx| {
        watch_window_buttons(window);
        window.set_window_title(crate::REX_OX_DIAGNOSTICS);
        cx.new(|cx| DiagnosticsWindow::new(target, page.unwrap_or(Page::Server), theme, window, cx))
    })?;
    cx.activate(true);
    // The new window takes the keys, so Esc closes it without a click.
    let _ = handle.update(cx, |_, window, _| window.activate_window());
    Ok(())
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Keystroke, Modifiers};

    use super::*;

    #[::core::prelude::v1::test]
    fn diagnostics_scrollbar_drags_clear_of_the_frame_and_dismisses_menus() {
        crate::workspace::tests::with_test_native_input_workspace(
            module_path!(),
            "diagnostics_scrollbar_drags_clear_of_the_frame_and_dismisses_menus",
            |_, cx| {
                let handle = cx.update(|_, cx| {
                    open_or_raise(None, Some(Page::Api), Theme::kiln(), cx).unwrap();
                    cx.windows().into_iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap()
                });
                cx.simulate_window_resize(handle.into(), size(px(860.0), px(460.0)));
                cx.simulate_window_decorations_change(
                    handle.into(),
                    Decorations::Client { tiling: Default::default() },
                );
                let scroll = cx.update(|_, cx| handle.read(cx).unwrap().scroll.clone());
                let mut window = VisualTestContext::from_window(handle.into(), cx);
                let thumb = |window: &mut VisualTestContext| {
                    window.update(|window, cx| {
                        window.draw(cx).clear(cx);
                        window
                            .painted_quads()
                            .into_iter()
                            .find(|quad| {
                                quad.bounds.size.width == crate::scrollbar_style::WIDTH.scale(window.scale_factor())
                                    && quad.background.as_solid()
                                        == Some(crate::scrollbar_style::thumb_color(&Theme::kiln()))
                            })
                            .map(|quad| quad.bounds.center().map(|p| px(p.0 / window.scale_factor())))
                    })
                };
                assert!(thumb(&mut window).is_none(), "the bar hides at rest");
                let edge = |scroll: &ScrollHandle| point(scroll.bounds().right() - px(2.0), scroll.bounds().center().y);
                window.simulate_mouse_move(edge(&scroll), None, Default::default());
                // Off the bar again it holds, in its resting colour.
                window.simulate_mouse_move(scroll.bounds().center(), None, Default::default());
                let grab = thumb(&mut window).expect("overflowing API content needs a thumb");
                assert!(scroll.max_offset().y > px(0.0));
                cx.update(|_, cx| {
                    handle.update(cx, |diag, _, _| diag.receipt.subject_menu = true).unwrap();
                });
                window.simulate_mouse_down(grab, MouseButton::Left, Default::default());
                assert!(cx.update(|_, cx| !handle.read(cx).unwrap().receipt.subject_menu));
                let to = grab + point(px(0.0), px(60.0));
                window.simulate_mouse_move(to, MouseButton::Left, Default::default());
                window.simulate_mouse_up(to, MouseButton::Left, Default::default());
                assert!(scroll.offset().y < px(0.0), "the client frame must not consume thumb drags");
                cx.simulate_window_resize(handle.into(), size(px(860.0), px(1200.0)));
                assert!(thumb(&mut window).is_none());
                assert_eq!(scroll.max_offset().y, px(0.0));

                let target_scroll = cx.update(|_, cx| {
                    handle
                        .update(cx, |diag, _, cx| {
                            diag.targets = (0..20)
                                .map(|index| Target {
                                    id: WorkspaceId { window: index + 100, entity: index + 100 },
                                    destination_epoch: 0,
                                    label: format!("Lab {index:02}"),
                                    endpoint: "example.invalid".into(),
                                    link: Link::Disconnected,
                                })
                                .collect();
                            diag.target_menu = true;
                            cx.notify();
                            diag.target_scroll.clone()
                        })
                        .unwrap()
                });
                window.update(|window, cx| window.draw(cx).clear(cx));
                window.simulate_mouse_move(edge(&target_scroll), None, Default::default());
                window.simulate_mouse_move(target_scroll.bounds().center(), None, Default::default());
                let grab = thumb(&mut window).expect("an overflowing target menu needs its own thumb");
                window.update(|window, _| {
                    let scale = window.scale_factor();
                    let viewport = target_scroll.bounds();
                    assert!(
                        window.painted_quads().into_iter().any(|quad| {
                            quad.background.as_solid() == Some(color(Theme::kiln().raised))
                                && quad.bounds.left() < viewport.left().scale(scale)
                                && quad.bounds.right() > viewport.right().scale(scale)
                                && quad.bounds.top() < viewport.top().scale(scale)
                                && quad.bounds.bottom() > viewport.bottom().scale(scale)
                        }),
                        "the card must surround the entire target viewport and scrollbar lane"
                    );
                });
                assert!(target_scroll.max_offset().y > px(0.0));
                window.simulate_mouse_down(grab, MouseButton::Left, Default::default());
                let to = grab + point(px(0.0), px(40.0));
                window.simulate_mouse_move(to, MouseButton::Left, Default::default());
                window.simulate_mouse_up(to, MouseButton::Left, Default::default());
                assert!(target_scroll.offset().y < px(0.0));
                assert!(cx.update(|_, cx| handle.read(cx).unwrap().target_menu), "dragging must keep the menu open");
            },
        );
    }

    /// A second Diagnostics would only repeat the first, so invoking it again
    /// brings the open window forward.
    #[::core::prelude::v1::test]
    fn one_diagnostics_window_at_a_time() {
        assert_eq!(show(0), Show::Open);
        assert_eq!(show(1), Show::Raise);
        assert_eq!(show(2), Show::Raise);
    }

    #[::core::prelude::v1::test]
    fn refresh_keeps_a_leased_workspace_selected_until_it_closes() {
        use crate::workspace::tests::with_test_workspace;

        with_test_workspace(module_path!(), "refresh_keeps_a_leased_workspace_selected_until_it_closes", |ws, cx| {
            let id = ws.window_id().as_u64();
            let diag = ws
                .update(cx, |workspace, window, cx| {
                    workspace.command_in(crate::workspace::Command::Diagnostics, window, cx);
                    let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
                    assert!(workspace_windows(cx).contains(&ws));
                    assert!(workspace_target(ws, cx).is_none());
                    diag.update(cx, |diag, window, cx| {
                        assert_eq!(diag.selection.target.as_ref().unwrap().id.window, id);
                        diag.sync_targets(window, cx);
                        assert_eq!(diag.selection.target.as_ref().map(|target| target.id.window), Some(id));
                    })
                    .unwrap();
                    diag
                })
                .unwrap();

            assert!(workspace_target(ws, cx).is_some());
            diag.update(cx, |diag, window, cx| {
                diag.sync_targets(window, cx);
                assert_eq!(diag.selection.target.as_ref().unwrap().id.window, id);
            })
            .unwrap();

            ws.update(cx, |_, window, _| window.remove_window()).unwrap();
            diag.update(cx, |diag, window, cx| {
                diag.sync_targets(window, cx);
                assert!(diag.selection.target.is_none());
            })
            .unwrap();
        });
    }

    #[::core::prelude::v1::test]
    fn api_send_rejects_private_details_and_an_offline_ticket() {
        check_api_private_details(31, "api_send_rejects_private_details_and_an_offline_ticket");
    }

    #[::core::prelude::v1::test]
    fn api_send_rejects_private_details_at_r30() {
        check_api_private_details(30, "api_send_rejects_private_details_at_r30");
    }

    fn check_api_private_details(revision: u64, name: &str) {
        use crate::workspace::tests::{
            accept_test_peer_with_revision, install_test_terminal_control, with_test_clipboard_workspace,
        };
        use futures::{SinkExt as _, StreamExt as _};
        use std::sync::{Arc, Mutex};
        use tokio_tungstenite::tungstenite::Message;

        with_test_clipboard_workspace(module_path!(), name, |ws, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (control, mut peer) = rt.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let (control, peer) = tokio::join!(
                    rex_core::control::Control::connect(&endpoint),
                    accept_test_peer_with_revision(&listener, false, revision),
                );
                (control.unwrap().0, peer)
            });
            app.update(|cx| {
                ws.update(cx, |ws, _, _| {
                    install_test_terminal_control(ws, control.clone(), rt.handle().clone(), |err| panic!("{err}"));
                })
                .unwrap()
            });
            assert_eq!(control.connection_info().unwrap().revision, revision);
            const SESSION: &str = "session:00000000-0000-7000-8000-000000000001";
            const BLOCK: &str = "block:00000000-0000-7000-8000-000000000001";
            const CANARIES: [&str; 4] = ["LAB_FAKE_TOKEN", "sk-test-SYNTHETIC-0000", "LAB_ALPHA", "lab=only"];
            let fixture = rex_core::program_resume::stable_r31_fixture();
            for canary in CANARIES {
                assert!(fixture["direct_reply"].to_string().contains(canary), "missing fixture canary");
            }
            let assert_private_absent = |text: &str| {
                for canary in CANARIES {
                    assert!(!text.contains(canary), "private canary escaped");
                }
            };
            // Only these deliberate typed requests precede the console transcript.
            // An r30 peer may still return private fields, including in errors.
            for failure in [false, true] {
                let lookup = control.request_program_resume(control.connection(), SESSION, BLOCK).unwrap();
                let details = rt.block_on(async {
                    tokio::time::timeout(Duration::from_secs(5), async {
                        let (details, ()) = tokio::join!(lookup, async {
                            let request: Value =
                                serde_json::from_str(&peer.next().await.unwrap().unwrap().into_text().unwrap())
                                    .unwrap();
                            assert_eq!(request["method"], "com.superlogical.terminal.program_resume_records");
                            assert_eq!(
                                request["payload"],
                                json!({
                                    "session_id": SESSION, "block_id": BLOCK, "args": {}
                                })
                            );
                            let response = if failure {
                                json!({"type":"response", "seq":2, "id":request["id"], "error": {
                                    "code":"internal", "message":
                                        "LAB_FAKE_TOKEN=sk-test-SYNTHETIC-0000 LAB_ALPHA=lab=only"
                                }})
                            } else {
                                json!({"type":"response", "seq":1, "id":request["id"],
                                        "payload":fixture["direct_reply"]})
                            };
                            peer.send(Message::text(response.to_string())).await.unwrap();
                        });
                        details
                    })
                    .await
                    .expect("typed lookup did not finish")
                });
                if failure {
                    assert!(details.is_none());
                } else {
                    let details = details.expect("typed fixture details");
                    assert!(!details.records.is_empty());
                    assert!(!details.arguments.is_empty());
                    assert_private_absent(&format!("{details:?}"));
                    for arguments in details.arguments {
                        assert_private_absent(&arguments.lines.join("\n"));
                    }
                }
            }

            let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
            let received = requests.clone();
            let responder = rt.spawn(async move {
                let mut seq = 2;
                while let Some(Ok(message)) = peer.next().await {
                    let Ok(request) = serde_json::from_str::<Value>(message.to_text().unwrap_or_default()) else {
                        continue;
                    };
                    let Some(method) = request["method"].as_str() else { continue };
                    received.lock().unwrap().push(request.clone());
                    let payload = match method {
                        "help.all" => json!({"methods": [
                            {"name":"com.superlogical.terminal.program_resume_records"},
                            {"name":"program_resume_records"},
                            {"name":" PROGRAM_RESUME_RECORDS "},
                            {"name":"block.method"}, {"name":"client.action"}, {"name":"session.list"}
                        ], "block_types":[{"methods":[
                            {"name":"program_resume_records", "invoke":{
                                "method":" COM.SUPERLOGICAL.TERMINAL.PROGRAM_RESUME_RECORDS "
                            }}
                        ]}]}),
                        "session.list" => json!({"sessions":[]}),
                        "block.method" => json!({"value":"normal-block"}),
                        "client.action" => json!({"client_actions":[], "result":{"value":"normal-action"}}),
                        _ => json!({}),
                    };
                    seq += 1;
                    peer.send(Message::text(
                        json!({
                            "type":"response", "seq":seq, "id":request["id"], "payload":payload
                        })
                        .to_string(),
                    ))
                    .await
                    .unwrap();
                }
            });
            let diag = app.update(|cx| {
                ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx))
                    .unwrap();
                let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
                diag.update(cx, |diag, window, cx| diag.navigate(Page::Api, window, cx)).unwrap();
                diag
            });
            let settle = |app: &mut gpui_kit::TestApp| {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    app.run_until_parked();
                    rt.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
                    app.run_until_parked();
                    if app.update(|cx| {
                        let diag = diag.read(cx).unwrap();
                        matches!(diag.api.methods, Methods::Ready(_)) && diag.selection.pending_call().is_none()
                    }) {
                        break;
                    }
                    assert!(Instant::now() < deadline, "console did not finish its ordinary calls");
                }
            };
            settle(app);
            let ticket = app.update(|cx| {
                diag.update(cx, |diag, window, cx| {
                    let ticket = diag.selection.ticket().expect("live fixture workspace");
                    let names = [
                        "program_resume_records",
                        "com.superlogical.terminal.program_resume_records",
                        " PROGRAM_RESUME_RECORDS ",
                        " COM.SUPERLOGICAL.TERMINAL.PROGRAM_RESUME_RECORDS ",
                    ];
                    let mut rejected = Vec::new();
                    for name in names {
                        rejected.push((name, json!({"session_id":SESSION, "block_id":BLOCK, "args":{}}).to_string()));
                        for (wrapper, key) in [
                            ("block.method", "method"),
                            (" BLOCK.METHOD ", "method"),
                            ("client.action", "action"),
                            (" CLIENT.ACTION ", "action"),
                        ] {
                            let mut payload = json!({"session_id":SESSION, "block_id":BLOCK, "args":{}});
                            payload[key] = json!(name);
                            rejected.push((wrapper, payload.to_string()));
                        }
                    }
                    for (wrapper, key) in [("block.method", "method"), ("client.action", "action")] {
                        let mut payload = json!({"session_id":SESSION, "block_id":BLOCK, "args":{}});
                        payload[key] = json!("program_resume_records");
                        rejected.push((wrapper, payload.to_string().replace("program_resume", r"program_\u0072esume")));
                    }
                    // Direct names must also get the fixed refusal before parsing invalid input.
                    rejected.push((names[0], "not JSON".into()));
                    for (method, payload) in &rejected {
                        diag.api.method_input.update(cx, |input, cx| input.set_value(*method, window, cx));
                        diag.api.payload_input.update(cx, |input, cx| input.set_value(payload.clone(), window, cx));
                        diag.send(ticket, window, cx);
                        assert!(diag.selection.pending_call().is_none());
                        let call = &diag.selection.log.calls[0];
                        assert_eq!(call.outcome, Outcome::Error);
                        assert_eq!(call.text, model::PRIVATE_DETAILS_REFUSAL);
                        assert!(call.details.is_none());
                    }
                    assert_eq!(diag.selection.log.calls.len(), rejected.len());
                    diag.api.query = "program_resume".into();
                    assert!(diag.api.completions().is_empty());
                    diag.api.query = "block.".into();
                    assert_eq!(diag.api.completions(), ["block.method"]);
                    diag.api.query = "client.".into();
                    assert_eq!(diag.api.completions(), ["client.action"]);
                    ticket
                })
                .unwrap()
            });
            for (method, payload, expected) in [
                ("session.list", json!({}), json!({"sessions":[]})),
                (
                    "block.method",
                    json!({"session_id":SESSION, "block_id":BLOCK, "method":"ports", "args":{}}),
                    json!({"value":"normal-block"}),
                ),
                (
                    "client.action",
                    json!({"session_id":SESSION, "block_id":BLOCK, "action":"fixture.benign", "args":{}}),
                    json!({"client_actions":[], "result":{"value":"normal-action"}}),
                ),
            ] {
                app.update(|cx| {
                    diag.update(cx, |diag, window, cx| {
                        diag.api.method_input.update(cx, |input, cx| input.set_value(method, window, cx));
                        diag.api.payload_input.update(cx, |input, cx| input.set_value(payload.to_string(), window, cx));
                        diag.send(ticket, window, cx);
                        assert!(diag.selection.pending_call().is_some());
                    })
                    .unwrap();
                });
                settle(app);
                app.update(|cx| {
                    let call = &diag.read(cx).unwrap().selection.log.calls[0];
                    assert_eq!(call.method, method);
                    assert_eq!(call.outcome, Outcome::Reply);
                    assert_eq!(serde_json::from_str::<Value>(&call.text).unwrap(), expected);
                });
            }
            app.update(|cx| {
                diag.update(cx, |diag, _, cx| {
                    let history = format!("{:?}", diag.selection.log);
                    assert_private_absent(&history);
                    assert!(!history.contains("fixture.py") && !history.contains("--restored"));
                    for call in diag.selection.log.calls.clone() {
                        for text in std::iter::once(call.text).chain(call.details) {
                            assert_private_absent(&model::fenced_code(&text));
                            diag.copy(text.clone(), "fixture reply", cx);
                            let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
                            assert_eq!(copied, text);
                            assert_private_absent(&copied);
                        }
                    }
                })
                .unwrap();
            });
            control.close();
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), control.wait_closed()).await }).unwrap();
            app.update(|cx| {
                diag.update(cx, |diag, window, cx| {
                    diag.api.method_input.update(cx, |input, cx| input.set_value("fixture.offline", window, cx));
                    diag.api.payload_input.update(cx, |input, cx| input.set_value("", window, cx));
                    assert!(diag.live_workspace(ticket, cx).is_none());
                    diag.send(ticket, window, cx);
                    assert!(diag.selection.ticket().is_none());
                    assert!(diag.selection.pending_call().is_none());
                })
                .unwrap();
            });
            let transcript = requests.lock().unwrap();
            assert!(transcript.iter().any(|request| request["method"] == "session.list"));
            assert!(transcript.iter().any(|request| request["method"] == "block.method"));
            assert!(transcript.iter().any(|request| request["method"] == "client.action"));
            assert_eq!(
                transcript
                    .iter()
                    .filter(|request| {
                        rex_core::program_resume::is_details_request(
                            request["method"].as_str().unwrap(),
                            &request["payload"],
                        )
                    })
                    .count(),
                0,
                "generic console lookup reached the fixture"
            );
            assert!(transcript.iter().all(|request| request["method"] != "fixture.offline"));
            responder.abort();
        });
    }

    #[::core::prelude::v1::test]
    fn api_log_omits_the_revision_the_connection_adds_to_block_rows() {
        use crate::workspace::tests::{
            accept_test_peer_with_revision, install_test_terminal_control, with_test_clipboard_workspace,
        };
        use futures::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message;

        with_test_clipboard_workspace(
            module_path!(),
            "api_log_omits_the_revision_the_connection_adds_to_block_rows",
            |ws, app| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (control, mut peer) = rt.block_on(async {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let endpoint = format!("http://{}", listener.local_addr().unwrap());
                    let (control, peer) = tokio::join!(
                        rex_core::control::Control::connect(&endpoint),
                        accept_test_peer_with_revision(&listener, false, 47),
                    );
                    (control.unwrap().0, peer)
                });
                app.update(|cx| {
                    ws.update(cx, |ws, _, _| {
                        install_test_terminal_control(ws, control.clone(), rt.handle().clone(), |err| panic!("{err}"));
                    })
                    .unwrap()
                });
                assert_eq!(control.connection_info().unwrap().revision, 47);
                let reply = json!({
                    "session_id": "fixture", "revision": 1, "windows": [{
                        "window_id": "one", "layers": [{"kind": "tiled", "blocks": [{
                            "block_id": "pane", "flavor": "org.example.pane", "ui": ["example-canvas"]
                        }]}]
                    }]
                });
                let reply_for_peer = reply.clone();
                let responder = rt.spawn(async move {
                    let mut seq = 2;
                    while let Some(Ok(message)) = peer.next().await {
                        let Ok(request) = serde_json::from_str::<Value>(message.to_text().unwrap_or_default()) else {
                            continue;
                        };
                        let Some(method) = request["method"].as_str() else { continue };
                        let payload = match method {
                            "help.all" => json!({"methods": [{"name": "session.view"}]}),
                            "session.view" => reply_for_peer.clone(),
                            _ => json!({}),
                        };
                        seq += 1;
                        peer.send(Message::text(
                            json!({
                                "type": "response", "seq": seq, "id": request["id"], "payload": payload
                            })
                            .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                });
                let diag = app.update(|cx| {
                    ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx))
                        .unwrap();
                    let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
                    diag.update(cx, |diag, window, cx| diag.navigate(Page::Api, window, cx)).unwrap();
                    diag
                });
                let settle = |app: &mut gpui_kit::TestApp| {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        app.run_until_parked();
                        rt.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
                        app.run_until_parked();
                        if app.update(|cx| {
                            let diag = diag.read(cx).unwrap();
                            matches!(diag.api.methods, Methods::Ready(_)) && diag.selection.pending_call().is_none()
                        }) {
                            break;
                        }
                        assert!(Instant::now() < deadline, "console did not finish its ordinary calls");
                    }
                };
                settle(app);
                let ticket = app.update(|cx| {
                    diag.update(cx, |diag, window, cx| {
                        let ticket = diag.selection.ticket().expect("live fixture workspace");
                        diag.api.method_input.update(cx, |input, cx| input.set_value("session.view", window, cx));
                        diag.api
                            .payload_input
                            .update(cx, |input, cx| input.set_value(r#"{"session_id":"fixture"}"#, window, cx));
                        diag.send(ticket, window, cx);
                        assert!(diag.selection.pending_call().is_some());
                        ticket
                    })
                    .unwrap()
                });
                let _ = ticket;
                settle(app);
                app.update(|cx| {
                    let call = &diag.read(cx).unwrap().selection.log.calls[0];
                    assert_eq!(call.method, "session.view");
                    assert_eq!(call.outcome, Outcome::Reply);
                    assert_eq!(serde_json::from_str::<Value>(&call.text).unwrap(), reply);
                    assert!(!call.text.contains("client_api_revision"), "{}", call.text);
                });
                control.close();
                rt.block_on(async {
                    tokio::time::timeout(Duration::from_secs(5), control.wait_closed()).await.unwrap()
                });
                responder.abort();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_stale_ticket_cannot_query_the_reconnected_peer() {
        use crate::workspace::tests::{
            accept_test_peer, accept_test_terminal_generation, install_test_terminal_peer_with_report,
            with_test_workspace,
        };
        use futures::StreamExt as _;

        with_test_workspace(module_path!(), "a_stale_ticket_cannot_query_the_reconnected_peer", |ws, cx| {
            let (rt, listener, peer, ctl) = ws
                .update(cx, |ws, _, _| {
                    let (rt, listener, peer) = install_test_terminal_peer_with_report(ws, |error| panic!("{error}"));
                    (rt, listener, peer, ws.installed_control().unwrap().clone())
                })
                .unwrap();
            ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx)).unwrap();
            let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
            let stale = diag.read(cx).unwrap().selection.ticket().unwrap();
            assert_eq!(stale.connection.epoch, 1);
            drop(peer);
            let mut replacement = rt.block_on(async {
                let peer = accept_test_peer(&listener, false).await;
                tokio::time::timeout(Duration::from_secs(5), ctl.wait_up()).await.unwrap();
                peer
            });
            assert!(ctl.is_up());
            assert_eq!(ctl.connection(), 2);

            diag.update(cx, |diag, window, cx| {
                diag.api.method_input.update(cx, |input, cx| input.set_value("fixture.stale", window, cx));
                diag.send(stale, window, cx);
                assert!(diag.selection.ticket().is_none(), "WELCOME alone does not make a console target");
                assert!(diag.selection.pending_call().is_none());
            })
            .unwrap();
            ws.update(cx, |ws, _, _| accept_test_terminal_generation(ws, false)).unwrap();
            diag.update(cx, |diag, window, cx| {
                diag.send(stale, window, cx);
                assert!(diag.selection.pending_call().is_none());
                let current = diag.selection.ticket().unwrap();
                assert_eq!(current.workspace, stale.workspace);
                assert_eq!(current.connection.control, stale.connection.control);
                assert_eq!(current.connection.epoch, 2);
                diag.api.method_input.update(cx, |input, cx| input.set_value("fixture.current", window, cx));
                diag.api
                    .payload_input
                    .update(cx, |input, cx| input.set_value(r#"{"session_id":"fixture"}"#, window, cx));
                diag.send(current, window, cx);
                assert!(diag.selection.pending_call().is_some());
            })
            .unwrap();
            let requests = rt.block_on(async {
                let mut requests = Vec::new();
                let result = tokio::time::timeout(Duration::from_secs(5), async {
                    while let Some(Ok(message)) = replacement.next().await {
                        if let Ok(text) = message.to_text()
                            && let Ok(request) = serde_json::from_str::<Value>(text)
                            && let Some(method) = request["method"].as_str()
                        {
                            requests.push((method.to_owned(), request["payload"].clone()));
                            if method == "fixture.current" {
                                return;
                            }
                        }
                    }
                    panic!("replacement disconnected before the current request");
                })
                .await;
                result.expect("replacement did not receive the current request");
                requests
            });
            assert_eq!(requests, vec![("fixture.current".to_owned(), json!({"session_id":"fixture"}))]);
            ctl.close();
        });
    }

    #[::core::prelude::v1::test]
    fn server_page_reads_facts_without_retaining_pairing() {
        let status = json!({"api_revision": 31, "started_at": "1970-01-01T00:00:00Z", "session_count": 2});
        let version = json!({"rex_version": "fixture", "commit": "fixture-commit", "platform": "linux"});
        let clients = json!({"clients": [{}, {}, {}]});
        let facts = server_facts(None, Ok(status.clone()), Ok(version.clone()), Ok(clients.clone()));
        let mut with_pairing = status;
        with_pairing["pairing"] = json!({"state": "on", "request": {"code": "987654"}});
        let mut paired_clients = clients;
        paired_clients["clients"][0]["principal"] =
            json!({"kind": "paired_device", "transport": "pairing", "display": "Fixture Tablet"});
        assert_eq!(server_facts(None, Ok(with_pairing), Ok(version), Ok(paired_clients)), facts);
        assert_eq!(facts.version_label(), "fixture");
        assert_eq!(facts.offered(), "r0–r31");
        assert_eq!(facts.sessions, Some(2));
        assert_eq!(facts.clients, Some(3));
    }

    #[::core::prelude::v1::test]
    fn server_page_reads_the_build_range_from_version_alone() {
        let failed = || Err(anyhow::anyhow!("fixture read failed"));
        let version = json!({"api_min_revision": 21, "api_revision": 31});
        let facts = server_facts(None, failed(), Ok(version), failed());
        assert_eq!(facts.offered(), "r21–r31");
    }

    #[::core::prelude::v1::test]
    fn server_page_keeps_the_status_floor_when_version_omits_it() {
        let status = json!({"api_min_revision": 21, "api_revision": 31});
        let version = json!({"api_revision": 31});
        let facts = server_facts(None, Ok(status), Ok(version), Err(anyhow::anyhow!("fixture read failed")));
        assert_eq!(facts.offered(), "r21–r31");
    }

    #[::core::prelude::v1::test]
    fn api_send_never_dispatches_bootstrap_on_the_workspace() {
        use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};
        use futures::StreamExt as _;

        with_test_workspace(module_path!(), "api_send_never_dispatches_bootstrap_on_the_workspace", |ws, cx| {
            let (rt, mut peer) = ws.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
            ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx)).unwrap();
            let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
            diag.update(cx, |diag, window, cx| {
                let ticket = diag.selection.ticket().unwrap();
                diag.api.method_input.update(cx, |input, cx| input.set_value("session.bootstrap", window, cx));
                diag.api.payload_input.update(cx, |input, cx| {
                    input.set_value(r#"{"event_scope":"all","attach_session_ids":[]}"#, window, cx)
                });
                diag.send(ticket, window, cx);
                diag.load_methods(cx);
            })
            .unwrap();
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while let Some(Ok(message)) = peer.next().await {
                        let Ok(request) = serde_json::from_str::<Value>(message.to_text().unwrap_or_default()) else {
                            continue;
                        };
                        assert_ne!(request["method"], "session.bootstrap");
                        if request["method"] == "help.all" {
                            return;
                        }
                    }
                    panic!("fixture disconnected before the ordinary request");
                })
                .await
                .unwrap();
            });
            diag.update(cx, |diag, _, _| {
                assert_eq!(diag.selection.log.calls.len(), 1);
                assert_eq!(diag.selection.log.calls[0].outcome, Outcome::Error);
            })
            .unwrap();
        });
    }

    #[::core::prelude::v1::test]
    fn api_send_refuses_undoable_closes_on_the_workspace_client() {
        use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};

        with_test_workspace(module_path!(), "api_send_refuses_undoable_closes_on_the_workspace_client", |ws, cx| {
            let _peer = ws.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
            ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx)).unwrap();
            let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
            diag.update(cx, |diag, window, cx| {
                let ticket = diag.selection.ticket().unwrap();
                for method in ["block.close", "session.close_window", "session.destroy"] {
                    diag.api.method_input.update(cx, |input, cx| input.set_value(method, window, cx));
                    for payload in [r#"{"undoable_for_secs":600}"#, r#"{"undoable":true}"#] {
                        diag.api.payload_input.update(cx, |input, cx| input.set_value(payload, window, cx));
                        diag.send(ticket, window, cx);
                        assert!(diag.selection.pending_call().is_none());
                        assert!(diag.selection.log.calls[0].text.contains("Close Pane"));
                    }
                }
                diag.api.payload_input.update(cx, |input, cx| input.set_value(r#"{"undoable":false}"#, window, cx));
                diag.send(ticket, window, cx);
                assert!(diag.selection.pending_call().is_some());
            })
            .unwrap();
        });
    }

    #[::core::prelude::v1::test]
    fn api_send_never_dispatches_device_pairing() {
        use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};
        use futures::StreamExt as _;

        with_test_workspace(module_path!(), "api_send_never_dispatches_device_pairing", |ws, cx| {
            let (rt, mut peer) = ws.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
            ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx)).unwrap();
            let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
            let methods = [
                "server.pairing.open",
                "server.pairing.confirm",
                "server.pairing.reject",
                "server.pairing.close",
                "server.pairing.remove",
            ];
            let local_errors = diag
                .update(cx, |diag, window, cx| {
                    let ticket = diag.selection.ticket().unwrap();
                    for method in methods {
                        let (typed, payload) = if method == "server.pairing.open" {
                            ("  server.pairing.open  ", r#"{"name":"synthetic-payload"}"#)
                        } else {
                            (method, "synthetic-payload is not JSON")
                        };
                        diag.api.method_input.update(cx, |input, cx| input.set_value(typed, window, cx));
                        diag.api.payload_input.update(cx, |input, cx| input.set_value(payload, window, cx));
                        diag.send(ticket, window, cx);
                    }
                    // The peer must be connected and receiving a known request for zero to mean anything.
                    diag.load_methods(cx);
                    diag.selection.log.calls.clone()
                })
                .unwrap();
            let requests = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    let mut requests = Vec::new();
                    while let Some(Ok(message)) = peer.next().await {
                        if let Ok(text) = message.to_text()
                            && let Ok(request) = serde_json::from_str::<Value>(text)
                            && let Some(method) = request["method"].as_str()
                        {
                            requests.push(method.to_owned());
                            if method == "help.all" {
                                return requests;
                            }
                        }
                    }
                    panic!("fixture disconnected before the ordinary request");
                })
                .await
                .expect("fixture did not receive the ordinary request")
            });
            assert_eq!(requests.iter().filter(|method| methods.contains(&method.as_str())).count(), 0, "{requests:?}");
            assert_eq!(local_errors.len(), methods.len());
            for (call, method) in local_errors.iter().rev().zip(methods) {
                assert_eq!(call.method, method);
                assert_eq!(call.outcome, Outcome::Error);
                assert!(!call.text.contains("synthetic-payload"));
                assert!(call.text.contains("Device pairing"));
            }
        });
    }

    /// The Mac opens Diagnostics with ⇧⌘, which this client gives to Settings.
    /// The free chord this app uses is Ctrl+Shift+Alt+D, and it runs the
    /// window rather than a Settings page.
    #[::core::prelude::v1::test]
    fn the_default_key_runs_the_diagnostics_window() {
        let keymap = crate::keybind::Keymap::default();
        let keystroke = Keystroke {
            modifiers: Modifiers { control: true, alt: true, shift: true, ..Modifiers::default() },
            key: "d".to_owned(),
            key_char: None,
        };
        assert_eq!(keymap.lookup(&keystroke), Some(crate::workspace::Command::Diagnostics));
        let entry = crate::commands::by_shortcut("client.diagnostics").expect("the registry names it");
        assert_eq!(entry.scope, crate::commands::Scope::App);
        assert!(entry.row);
    }
}
