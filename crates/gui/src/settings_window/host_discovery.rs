//! The Add Remote Host sheet's local tailnet list and selection.

use gpui_kit::{prelude::*, *};
use rex_core::session::ServerListener;

use super::{SettingsWindow, kit, model::Modal};
use crate::{
    settings::RemoteHost,
    tailnet::{TailnetList, TailnetPeer, TailnetRequest},
    theme::{Theme, alpha, color},
};

const PEER_ROW_HEIGHT: f32 = 35.0;

// The fields precede the peer list in the sheet's scrollable body.
const ADDRESS_FIELD: usize = 0;
const NAME_FIELD: usize = 1;
const PEER_LIST: usize = 2;
// The add sheet keeps the peer slot and groups its hints before this row.
const ICON_ROW: usize = 4;
pub(super) const HOST_ICON_ID: &str = "host-icon";

pub(crate) fn peer_markers(peer: &TailnetPeer, hosts: &[RemoteHost]) -> Option<String> {
    match (!peer.online, hosts.iter().any(|host| peer.matches_host(&host.address))) {
        (true, true) => Some("Offline · Already added".into()),
        (true, false) => Some("Offline".into()),
        (false, true) => Some("Already added".into()),
        (false, false) => None,
    }
}

pub(crate) fn tailnet_message(list: &TailnetList) -> Option<&'static str> {
    match list {
        TailnetList::Loading => Some("Reading tailnet machines…"),
        TailnetList::Unavailable(reason) => Some(reason.message()),
        TailnetList::Ready(_) => None,
    }
}

#[derive(Default)]
pub(super) struct HostDiscovery {
    pub(super) form: u64,
    pub(super) operation: u64,
    list: Option<TailnetList>,
    load: Option<TailnetRequest>,
    picked: Option<TailnetPeer>,
    pub(super) cursor: Option<usize>,
    pub(super) scroll: UniformListScrollHandle,
    pub(super) fields_scroll: ScrollHandle,
    focus: Option<FocusHandle>,
}

impl HostDiscovery {
    pub(super) fn reset(&mut self) {
        *self = Self { form: self.form + 1, operation: self.operation + 1, ..Self::default() };
    }

    fn peers(&self) -> &[TailnetPeer] {
        match &self.list {
            Some(TailnetList::Ready(peers)) => peers,
            _ => &[],
        }
    }

    fn set_list(&mut self, list: TailnetList) {
        self.list = Some(list);
        self.cursor = self
            .picked
            .as_ref()
            .and_then(|picked| self.peers().iter().position(|p| p.id == picked.id && p.address().is_some()))
            .or_else(|| self.peers().iter().position(|p| p.address().is_some()));
    }

    fn complete(&mut self, form: u64, list: TailnetList) -> bool {
        if self.form != form || self.list.is_none() {
            return false;
        }
        self.load = None;
        self.set_list(list);
        true
    }

    fn select(&mut self, id: &str) -> Option<String> {
        let index = self.peers().iter().position(|p| p.id == id)?;
        let peer = self.peers()[index].clone();
        let address = peer.address()?;
        self.cursor = Some(index);
        self.picked = Some(peer);
        Some(address)
    }

    pub(super) fn is_picked_endpoint(&self, address: &str) -> bool {
        self.picked.as_ref().is_some_and(|peer| peer.matches_host(address))
    }

    pub(super) fn accepts_operation(&self, operation: u64) -> bool {
        self.operation == operation
    }
}

impl SettingsWindow {
    pub(crate) fn open_tailnet_host(
        &mut self,
        list: TailnetList,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.is_some() && !matches!(self.modal, Some(Modal::Host { editing: None })) {
            self.toast("Close the open Settings sheet before adding a host.", cx);
        } else if !self.host_saving {
            self.open_host_form(None, Some((list, id)), window, cx);
        }
    }

    pub(super) fn begin_host_discovery(
        &mut self,
        chosen: Option<(TailnetList, &str)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.host_discovery.focus = Some(cx.focus_handle().tab_stop(true));
        if let Some((list, id)) = chosen {
            self.host_discovery.set_list(list);
            self.select_tailnet_peer(id, window, cx);
            if let Some(index) = self.host_discovery.cursor {
                self.host_discovery.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            }
        } else {
            self.host_discovery.set_list(TailnetList::Loading);
        }
        self.host_address_input.update(cx, |s, cx| s.focus(window, cx));

        // Use the palette snapshot for the handoff, then read once for this sheet.
        // Only the list is replaced; the address and selected machine belong to the form.
        let form = self.host_discovery.form;
        let load = TailnetRequest::default();
        let read = load.work();
        self.host_discovery.load = Some(load);
        cx.spawn_in(window, async move |this, cx| {
            let Some(list) = cx.background_executor().spawn(async move { read() }).await else { return };
            let _ = this.update_in(cx, |sw, window, cx| sw.complete_host_discovery(form, list, window, cx));
        })
        .detach();
    }

    fn complete_host_discovery(&mut self, form: u64, list: TailnetList, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.modal, Some(Modal::Host { editing: None })) || !self.host_discovery.complete(form, list) {
            return;
        }
        if self.host_discovery.focus.as_ref().is_some_and(|focus| focus.is_focused(window)) {
            if let Some(index) = self.host_discovery.cursor {
                self.host_discovery.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            } else {
                self.host_discovery.fields_scroll.scroll_to_item(ADDRESS_FIELD);
                self.host_address_input.update(cx, |s, cx| s.focus(window, cx));
            }
        } else if self.control_focus(HOST_ICON_ID, cx).is_focused(window) {
            // The peer list changes this row's position. Reveal it using the next layout.
            self.host_discovery.fields_scroll.scroll_to_item(ICON_ROW);
        }
        cx.notify();
    }

    pub(super) fn clear_host_test(&mut self) {
        self.host_discovery.operation += 1;
        self.reset_host_probes();
    }

    fn select_tailnet_peer(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.modal, Some(Modal::Host { editing: None })) || self.host_saving {
            return;
        }
        if let Some(address) = self.host_discovery.select(id) {
            self.clear_host_test();
            self.host_error = None;
            self.host_discovery.fields_scroll.scroll_to_item(ADDRESS_FIELD);
            self.host_address_input.update(cx, |s, cx| {
                s.set_value(address, window, cx);
                s.focus(window, cx);
            });
            cx.notify();
        }
    }

    pub(super) fn reveal_host_tab(&self, window: &Window, cx: &mut Context<Self>) {
        let field = if self.host_address_input.read(cx).focus_handle(cx).is_focused(window) {
            Some(ADDRESS_FIELD)
        } else if self.host_name_input.read(cx).focus_handle(cx).is_focused(window) {
            Some(NAME_FIELD)
        } else if self.host_discovery.focus.as_ref().is_some_and(|focus| focus.is_focused(window)) {
            if let Some(index) = self.host_discovery.cursor {
                self.host_discovery.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            }
            Some(PEER_LIST)
        } else if self.control_focus(HOST_ICON_ID, cx).is_focused(window) {
            Some(ICON_ROW)
        } else {
            None
        };
        if let Some(field) = field {
            self.host_discovery.fields_scroll.scroll_to_item(field);
        }
        cx.notify();
    }

    fn tailnet_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers != Modifiers::default() {
            return;
        }
        let Some(index) = self.host_discovery.cursor else { return };
        let list = self.host_discovery.peers();
        let next = match event.keystroke.key.as_str() {
            "up" => (0..index).rev().find(|&i| list[i].address().is_some()),
            "down" => (index + 1..list.len()).find(|&i| list[i].address().is_some()),
            "enter" => {
                if let Some(peer) = list.get(index) {
                    let id = peer.id.clone();
                    self.select_tailnet_peer(&id, window, cx);
                }
                None
            }
            _ => return,
        };
        if let Some(next) = next {
            self.host_discovery.cursor = Some(next);
            self.host_discovery.fields_scroll.scroll_to_item(PEER_LIST);
            self.host_discovery.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
            cx.notify();
        }
        cx.stop_propagation();
    }

    pub(super) fn render_tailnet(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let list = self.host_discovery.list.as_ref()?;
        let title = div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).child("Tailnet Machines");
        let mut body = div().flex().flex_col().gap(px(3.0)).child(title);
        if let Some(message) = tailnet_message(list) {
            body = body.child(div().text_size(px(11.5)).text_color(color(theme.muted)).child(message));
        } else if let Some(focus) = &self.host_discovery.focus {
            let row_theme = theme.clone();
            let count = self.host_discovery.peers().len();
            let height = PEER_ROW_HEIGHT * count.min(4) as f32;
            let rows = uniform_list(
                "host-tailnet-rows",
                count,
                cx.processor(move |sw, range: std::ops::Range<usize>, window, cx| {
                    range.map(|i| sw.render_tailnet_row(i, &row_theme, window, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.host_discovery.scroll)
            .pr(super::scrollbars::TRACK_WIDTH)
            .w_full()
            .h(px(height));
            body = body.child(
                div()
                    .id("host-tailnet-list")
                    .role(Role::ListBox)
                    .aria_label("Tailnet Machines")
                    .w_full()
                    .relative()
                    .when(self.host_discovery.cursor.is_some(), |list| list.track_focus(focus))
                    .on_key_down(cx.listener(Self::tailnet_key))
                    .child(crate::kinetic::list(rows, &self.host_discovery.scroll))
                    .child(super::scrollbars::vertical(&self.host_discovery.scroll, theme)),
            );
        }
        Some(body.into_any_element())
    }

    fn render_tailnet_row(&self, i: usize, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let peer = &self.host_discovery.peers()[i];
        let address = peer.address();
        let can_choose = address.is_some() && !self.host_saving;
        let cursor = self.host_discovery.cursor == Some(i)
            && self.host_discovery.focus.as_ref().is_some_and(|focus| focus.is_focused(window));
        let picked = self.host_discovery.picked.as_ref().is_some_and(|p| p.id == peer.id);
        let id = peer.id.clone();
        let form = self.host_discovery.form;
        let hover = kit::control_hover(theme);
        let row = div()
            .id(SharedString::from(format!("host-tailnet-peer-{form}-{id}")))
            .role(Role::ListBoxOption)
            .aria_label(peer.name.clone())
            .aria_selected(picked)
            .when(cursor, |d| d.aria_active_descendant())
            .h(px(PEER_ROW_HEIGHT))
            .w_full()
            .px(px(8.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(12.0))
            .text_color(color(theme.text))
            .when(cursor || picked, |d| d.bg(alpha(theme.accent, if cursor { 0.25 } else { 0.12 })))
            .when(can_choose, |d| {
                d.cursor_pointer().hover(move |s| s.bg(hover)).on_click(cx.listener(move |sw, _, window, cx| {
                    if sw.host_discovery.form == form {
                        sw.select_tailnet_peer(&id, window, cx);
                    }
                }))
            })
            .when(!can_choose, |d| d.opacity(0.55))
            .child(
                div().flex_1().min_w_0().flex().flex_col().child(div().truncate().child(peer.name.clone())).child(
                    div()
                        .truncate()
                        .text_size(px(10.5))
                        .text_color(color(theme.muted))
                        .child(address.unwrap_or_else(|| "No usable address".to_owned())),
                ),
            )
            .children(
                peer_markers(peer, &self.data.remote_hosts)
                    .map(|label| div().flex_shrink_0().text_size(px(11.0)).text_color(color(theme.muted)).child(label)),
            );
        let row = crate::a11y::Control::new(row, can_choose);
        if crate::bounds::enabled() {
            crate::bounds::watching(row, format!("host-tailnet-peer-{i}")).into_any_element()
        } else {
            row.into_any_element()
        }
    }
}

pub(super) fn render_verified_host(
    listeners: &[ServerListener],
    https: Option<&str>,
    theme: &Theme,
    cx: &Context<SettingsWindow>,
) -> AnyElement {
    let ink = color(theme.muted);
    let mut body = div().flex().flex_col().gap(px(4.0)).child(crate::bounds::watching(
        div().text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).text_color(color(theme.text)).child("Running Rex"),
        "host-running-rex",
    ));
    if !listeners.is_empty() || https.is_some() {
        let viewport = div()
            .id("host-reported-listeners")
            .max_h(px(80.0))
            .overflow_y_scroll()
            .pr(super::scrollbars::TRACK_WIDTH)
            .text_size(px(11.5))
            .text_color(ink)
            .child("Listeners reported by this server:")
            .children(super::listeners::listener_lines(listeners).into_iter().map(|line| div().child(line)))
            .children(
                https.map(|url| div().child(format!("Tailscale HTTPS · {}", super::listeners::display_address(url)))),
            );
        body =
            body.child(super::scrollbars::region(viewport, theme, cx.listener(SettingsWindow::dismiss_menus_on_press)));
    }
    body.into_any_element()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        settings::Settings,
        settings_window::HostTest,
        workspace::{Command, tests::with_test_workspace_then},
    };

    fn fixture() -> TailnetList {
        crate::tailnet::test_list(
            r#"{
            "BackendState":"Running",
            "Peer":{
                "one":{"HostName":"Studio","Online":true,"TailscaleIPs":["127.0.0.1"]},
                "two":{"HostName":"Studio","DNSName":"studio.example.test.","Online":false,"TailscaleIPs":["127.0.0.2"]},
                "three":{"HostName":"Spare"}
            }
        }"#,
        )
    }

    pub(in crate::settings_window) struct NoHostOperations;
    impl Global for NoHostOperations {}
    impl NoHostOperations {
        pub(in crate::settings_window) fn assert_allowed(cx: &App, operation: &str) {
            assert!(!cx.has_global::<Self>(), "opening or choosing a row called {operation}");
        }
    }

    pub(in crate::settings_window) struct HostTestFixture {
        address: &'static str,
        endpoint: String,
    }
    impl Global for HostTestFixture {}
    impl HostTestFixture {
        pub(in crate::settings_window) fn endpoint(address: String, cx: &App) -> (bool, String) {
            match cx.try_global::<Self>() {
                // Keep the typed address for the peer match and stale-result
                // checks. Only route the wire requests to the local fixture.
                Some(fixture) => {
                    assert_eq!(address, fixture.address);
                    (true, fixture.endpoint.clone())
                }
                None => (false, address),
            }
        }
    }

    fn settings_window(cx: &App) -> WindowHandle<SettingsWindow> {
        cx.windows().into_iter().find_map(|w| w.downcast()).expect("the add command opens Settings")
    }

    fn saved_host(address: &str) -> RemoteHost {
        RemoteHost {
            id: "saved".into(),
            name: "Saved fixture".into(),
            address: address.into(),
            icon: Default::default(),
            paused: false,
            home_key: None,
            allow_script_questions: false,
            script_questions_identity: None,
        }
    }

    fn assert_only_filled(sw: &SettingsWindow, address: &str, cx: &App) {
        assert!(matches!(sw.modal, Some(Modal::Host { editing: None })));
        assert_eq!(sw.host_address_input.read(cx).value().as_ref(), address);
        assert!(matches!(sw.host_test, HostTest::Idle));
        assert!(!sw.host_saving);
    }

    #[::core::prelude::v1::test]
    fn discovery_keeps_the_focused_host_icon_visible_in_both_arrival_orders() {
        with_test_workspace_then(
            module_path!(),
            "discovery_keeps_the_focused_host_icon_visible_in_both_arrival_orders",
            true,
            |_, cx| {
                cx.set_global(NoHostOperations);
                let local = Settings::settings_path().unwrap().with_file_name("local.sock");
                let local = local.to_str().unwrap().to_owned();
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(760.), px(400.)), cx))),
                    ..Default::default()
                };
                let settings = cx
                    .open_window_sync(options, |window, cx| {
                        cx.new(|cx| {
                            SettingsWindow::new(
                                super::super::Page::Section(super::super::Section::General),
                                false,
                                Settings::default(),
                                None,
                                local.clone(),
                                Default::default(),
                                crate::diagnostics::local(&local, false, true),
                                None,
                                window,
                                cx,
                            )
                        })
                    })
                    .unwrap();
                move |cx| {
                    let draw = |cx: &mut App| {
                        cx.update_window(settings.into(), |_, window, cx| {
                            let _ = window.draw(cx);
                        })
                        .unwrap();
                    };
                    for peers_first in [true, false] {
                        let complete = |sw: &mut SettingsWindow, window: &mut Window, cx: &mut Context<_>| {
                            let form = sw.host_discovery.form;
                            sw.complete_host_discovery(form, fixture(), window, cx);
                        };
                        settings
                            .update(cx, |sw, window, cx| {
                                window.activate_window();
                                sw.modal = Some(Modal::Host { editing: None });
                                sw.host_discovery.reset();
                                sw.host_discovery.focus = Some(cx.focus_handle().tab_stop(true));
                                sw.host_discovery.set_list(TailnetList::Loading);
                                if peers_first {
                                    complete(sw, window, cx);
                                }
                                cx.notify();
                            })
                            .unwrap();
                        draw(cx);
                        settings
                            .update(cx, |sw, window, cx| {
                                sw.control_focus(HOST_ICON_ID, cx).focus(window, cx);
                                sw.reveal_host_tab(window, cx);
                            })
                            .unwrap();
                        draw(cx);
                        if !peers_first {
                            settings.update(cx, complete).unwrap();
                            draw(cx);
                        }
                        settings
                            .update(cx, |sw, window, cx| {
                                assert!(sw.control_focus(HOST_ICON_ID, cx).is_focused(window));
                                let scroll = &sw.host_discovery.fields_scroll;
                                let row = scroll.bounds_for_item(ICON_ROW).unwrap();
                                let viewport = scroll.bounds();
                                let offset = scroll.offset().y;
                                assert!(offset < px(0.), "fixture must require vertical scrolling");
                                assert!(
                                    row.top() + offset >= viewport.top() - px(1.)
                                        && row.bottom() + offset <= viewport.bottom() + px(1.),
                                    "focused icon row outside Add Host scroll viewport (peers_first={peers_first})",
                                );
                            })
                            .unwrap();
                    }
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn settings_add_opens_and_selects_a_peer_without_test_or_save() {
        with_test_workspace_then(
            module_path!(),
            "settings_add_opens_and_selects_a_peer_without_test_or_save",
            true,
            |ws, cx| {
                crate::tailnet::TEST_LIST.set(Some(fixture()));
                cx.set_global(NoHostOperations);
                ws.update(cx, |ws, window, cx| ws.command_in(Command::AddRemoteHost, window, cx)).unwrap();
                |cx| {
                    settings_window(cx)
                        .update(cx, |sw, window, cx| {
                            assert_only_filled(sw, "", cx);
                            sw.select_tailnet_peer("two", window, cx);
                            assert_only_filled(sw, "studio.example.test", cx);
                            sw.close_modal(cx);
                            assert!(sw.data.remote_hosts.is_empty());
                            assert!(Settings::load().remote_hosts.is_empty());
                        })
                        .unwrap();
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn palette_add_opens_and_selects_a_peer_without_test_or_save() {
        use crate::palette::Mode;

        with_test_workspace_then(
            module_path!(),
            "palette_add_opens_and_selects_a_peer_without_test_or_save",
            true,
            |ws, cx| {
                crate::tailnet::TEST_LIST.set(Some(fixture()));
                cx.set_global(NoHostOperations);
                ws.update(cx, |ws, window, cx| {
                    ws.settings.remote_hosts = vec![saved_host("ssh://127.0.0.1")];
                    ws.open_palette(Mode::Commands, window, cx);
                    let palette = ws.palette.as_mut().unwrap();
                    palette.input.update(cx, |input, cx| input.set_value("add remote host", window, cx));
                    palette.refilter(cx);
                    ws.palette_accept(window, cx);
                    ws.run_pending(window, cx);
                })
                .unwrap();
                move |cx| {
                    ws.update(cx, |ws, window, cx| {
                        ws.palette_accept(window, cx);
                        ws.run_pending(window, cx);
                    })
                    .unwrap();
                    cx.defer(|cx| {
                        settings_window(cx)
                            .update(cx, |sw, _, cx| {
                                assert_only_filled(sw, "127.0.0.1", cx);
                                sw.close_modal(cx);
                                assert_eq!(sw.data.remote_hosts.len(), 1);
                                assert!(Settings::load().remote_hosts.is_empty());
                                assert!(sw.host_probe_ids.is_empty());
                                assert!(sw.host_statuses.is_empty());
                                assert_eq!(
                                    sw.effective_host_status(&sw.data.remote_hosts[0], cx).badge().0,
                                    "Not checked"
                                );
                            })
                            .unwrap();
                    });
                }
            },
        );
    }

    fn test_peer(connect_delay: std::time::Duration) -> (String, impl FnOnce() -> Vec<String>) {
        use futures::{SinkExt, StreamExt};
        use serde_json::{Value, json};
        use tokio_tungstenite::tungstenite::Message;

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let mut accept = Box::pin(async move { listener.accept().await.unwrap().0 });
        if !connect_delay.is_zero() {
            // Poll the same accept future that will serve Test. It must stay
            // pending while Settings opens, however long that takes.
            rt.block_on(async {
                tokio::time::pause();
                assert!(tokio::time::timeout(connect_delay, &mut accept).await.is_err());
                tokio::time::resume();
            });
        }
        let peer = std::thread::spawn(move || {
            rt.block_on(async move {
                let stream = tokio::select! {
                    stream = accept => stream,
                    _ = finished => return Vec::new(),
                };
                let mut peer = crate::workspace::tests::accept_test_stream(stream, false).await;
                let mut methods = Vec::new();
                // The worker drops its runtime when Test finishes, closing the socket.
                while let Some(Ok(Message::Text(text))) = peer.next().await {
                    let request: Value = serde_json::from_str(&text).unwrap();
                    let Some(method) = request["method"].as_str() else { continue };
                    let payload = match method {
                        "server.version" => json!({"rex_version": "fixture"}),
                        "server.status" => json!({
                            "listeners": [{"endpoint": "http://127.0.0.1:0", "addresses": ["127.0.0.1:1234"]}],
                            "pairing": {"state": "on", "request": {"code": "123456"}, "devices": [{"id": "fixture-device"}]}
                        }),
                        _ => panic!("unexpected Test request: {method}"),
                    };
                    methods.push(method.to_owned());
                    peer.send(Message::text(
                        json!({"type": "response", "id": request["id"], "payload": payload}).to_string(),
                    ))
                    .await
                    .unwrap();
                }
                methods
            })
        });
        (endpoint, move || {
            drop(finish);
            peer.join().unwrap()
        })
    }

    fn with_tested_peer(
        name: &str,
        address: &'static str,
        save_first: bool,
        connect_delay: std::time::Duration,
        check: fn(&mut SettingsWindow, &mut Window, &mut Context<SettingsWindow>),
    ) {
        with_test_workspace_then(module_path!(), name, true, move |ws, cx| {
            crate::tailnet::TEST_LIST.set(Some(fixture()));
            let choice = (address == "127.0.0.1").then(|| {
                rex_core::server::test_support::bare_host_choice(address, rex_core::server::Transport::Http, 7297)
            });
            let (endpoint, finish_peer) = test_peer(connect_delay);
            cx.set_global(HostTestFixture { address, endpoint });
            ws.update(cx, |ws, window, cx| {
                if save_first {
                    ws.settings.remote_hosts = vec![saved_host(address)];
                }
                ws.open_add_host_settings(Some((fixture(), "one".into())), window, cx);
            })
            .unwrap();
            cx.defer(move |cx| {
                settings_window(cx)
                    .update(cx, |sw, window, cx| {
                        assert_only_filled(sw, "127.0.0.1", cx);
                        sw.host_address_input.update(cx, |input, cx| input.set_value(address, window, cx));
                    })
                    .unwrap();
                cx.defer(move |cx| {
                    settings_window(cx)
                        .update(cx, |sw, window, cx| {
                            if save_first {
                                sw.save_host(None, window, cx);
                                assert!(sw.host_error.as_ref().is_some_and(|err| err.contains("already")));
                            }
                            sw.test_host(cx);
                        })
                        .unwrap();
                });
            });
            move |cx| {
                settings_window(cx).update(cx, check).unwrap();
                assert_eq!(finish_peer(), ["server.version", "server.status"]);
                drop(choice);
            }
        });
    }

    #[::core::prelude::v1::test]
    fn reselecting_a_tested_peer_refills_its_displayed_address() {
        with_tested_peer(
            "reselecting_a_tested_peer_refills_its_displayed_address",
            "http://127.0.0.1:1234",
            false,
            std::time::Duration::ZERO,
            |sw, window, cx| {
                assert!(matches!(sw.host_test, HostTest::Running { .. }));
                sw.select_tailnet_peer("two", window, cx);
                sw.select_tailnet_peer("one", window, cx);
                assert_only_filled(sw, "127.0.0.1", cx);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn testing_a_chosen_peer_at_an_ssh_address_reads_listeners() {
        with_tested_peer(
            "testing_a_chosen_peer_at_an_ssh_address_reads_listeners",
            "ssh://127.0.0.1",
            false,
            std::time::Duration::ZERO,
            |sw, _, _| {
                let HostTest::Running { listeners, .. } = &sw.host_test else { panic!("expected Running Rex") };
                assert_eq!(listeners[0].addresses, ["127.0.0.1:1234"]);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn testing_a_bare_host_clears_its_choice() {
        with_tested_peer(
            "testing_a_bare_host_clears_its_choice",
            "127.0.0.1",
            false,
            std::time::Duration::ZERO,
            |sw, _, _| {
                assert!(matches!(sw.host_test, HostTest::Running { .. }));
                assert_eq!(rex_core::server::resolved_transport("127.0.0.1"), None);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn testing_a_chosen_peer_clears_a_preceding_save_error() {
        with_tested_peer(
            "testing_a_chosen_peer_clears_a_preceding_save_error",
            "http://127.0.0.1:1234",
            true,
            std::time::Duration::ZERO,
            |sw, _, _| {
                assert!(sw.host_error.is_none());
                assert!(matches!(sw.host_test, HostTest::Running { .. }));
            },
        );
    }

    #[::core::prelude::v1::test]
    fn testing_a_peer_after_delayed_connect_reads_listeners() {
        with_tested_peer(
            "testing_a_peer_after_delayed_connect_reads_listeners",
            "http://127.0.0.1:1234",
            false,
            std::time::Duration::from_millis(6500),
            |sw, _, _| {
                let HostTest::Running { listeners, .. } = &sw.host_test else { panic!("expected Running Rex") };
                assert_eq!(listeners[0].addresses, ["127.0.0.1:1234"]);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn choosing_only_supplies_an_address_and_identifies_a_matching_test() {
        let mut discovery = HostDiscovery::default();
        discovery.set_list(fixture());
        assert!(!discovery.is_picked_endpoint("http://127.0.0.1:1234"));
        assert_eq!(discovery.select("three"), None);
        assert_eq!(discovery.select("one").as_deref(), Some("127.0.0.1"));
        assert!(discovery.is_picked_endpoint("http://127.0.0.1:1234"));
        assert!(!discovery.is_picked_endpoint("http://127.0.0.2:1234"));
        assert!(discovery.is_picked_endpoint("ssh://127.0.0.1"));
        assert_eq!(discovery.select("two").as_deref(), Some("studio.example.test"));
    }

    #[::core::prelude::v1::test]
    fn stale_discovery_and_test_cannot_update_a_reopened_form() {
        let mut discovery = HostDiscovery::default();
        discovery.set_list(TailnetList::Loading);
        let old_form = discovery.form;
        let old_operation = discovery.operation;
        discovery.reset();
        assert!(!discovery.complete(discovery.form, fixture()), "edit mode does not load a list");
        discovery.set_list(TailnetList::Loading);
        assert!(!discovery.complete(old_form, fixture()));
        assert!(discovery.peers().is_empty());
        assert!(!discovery.accepts_operation(old_operation));
        assert!(discovery.complete(discovery.form, fixture()));
        assert_eq!(discovery.peers().len(), 3);
        let testing = discovery.operation;
        discovery.operation += 1;
        assert!(!discovery.accepts_operation(testing), "an address change invalidates Test");
    }

    #[::core::prelude::v1::test]
    fn failed_discovery_keeps_the_list_empty_and_reports_the_reason() {
        use crate::tailnet::TailnetUnavailable::{MissingCli, OutputTooLarge, TimedOut, Unreadable};
        for reason in [MissingCli, OutputTooLarge, TimedOut, Unreadable] {
            let mut discovery = HostDiscovery::default();
            discovery.set_list(TailnetList::Unavailable(reason.clone()));
            assert_eq!(tailnet_message(discovery.list.as_ref().unwrap()), Some(reason.message()));
            assert_eq!(discovery.select("one"), None);
        }
    }
}
