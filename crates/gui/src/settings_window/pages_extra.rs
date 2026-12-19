//! Settings > Remote Hosts and the host dialogs. Unwired controls render dimmed
//! with a "Not on Linux yet" note while preserving read-only Rex inspection
//! cards.

use gpui_kit::{prelude::*, *};

use super::{
    HostTest, KeyReview, SettingsWindow,
    host_discovery::HOST_ICON_ID,
    integrations_page::status_pill,
    kit::{self, ButtonStyle, TileSize, text_field_box},
    model::{self},
    parse_host_forward_port,
};
use crate::{
    glyphs::Glyph,
    icons::compact,
    integrations::RollupTone,
    theme::{Theme, alpha, color},
};

fn host_caption<T: ParentElement>(element: T, _idx: usize, _fallback: bool, text: SharedString) -> T {
    #[cfg(test)]
    let element = {
        use gpui_kit::base::ElementExt as _;
        let text = text.clone();
        element.on_prepaint(move |bounds, _, cx| {
            if let Some(captions) = cx.try_global::<host_caption_tests::PaintedCaptions>() {
                captions.record(_idx, _fallback, &text, bounds);
            }
        })
    };
    element.child(text)
}

impl SettingsWindow {
    fn render_home_sync_card(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use crate::home_sync::HomeSyncStatus;
        let tone = match &self.home_sync.status {
            HomeSyncStatus::Idle | HomeSyncStatus::Syncing => RollupTone::Warn,
            HomeSyncStatus::Synced { .. } => RollupTone::Ok,
            HomeSyncStatus::Unsupported | HomeSyncStatus::PausedHome => RollupTone::Muted,
            HomeSyncStatus::Offline(_) | HomeSyncStatus::MalformedHome(_) => RollupTone::Error,
        };
        let syncing = matches!(self.home_sync.status, HomeSyncStatus::Syncing);
        let subtitle = self.home_sync.subtitle();
        self.search_summary("Shared Home Hosts", &format!("{}. {subtitle}", self.home_sync.status.label()));
        let mut inner = div()
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color(theme.text))
                                    .child("Shared Home Hosts"),
                            )
                            .child(status_pill(self.home_sync.status.label(), tone, theme)),
                    )
                    .child(self.primary_button(
                        "Shared Home Hosts",
                        "rh-sync-now",
                        if syncing { "Syncing…" } else { "Sync Now" },
                        ButtonStyle::Neutral,
                        !syncing,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| sw.sync_home_hosts(true, cx)),
                    )),
            )
            .child(div().text_size(px(11.5)).text_color(color(theme.muted)).child(subtitle));

        for diag in &self.home_sync.diagnostics {
            let ink = if diag.severity == "error" { color(theme.danger) } else { color(theme.accent) };
            let text = match &diag.source {
                Some(src) => format!("{src}: {}", diag.message),
                None => diag.message.clone(),
            };
            inner = inner.child(div().text_size(px(11.0)).text_color(ink).child(text));
        }

        div()
            .rounded(px(10.0))
            .bg(kit::card_bg(theme))
            .border_1()
            .border_color(kit::hairline(theme))
            .overflow_hidden()
            .child(self.control_cell("Shared Home Hosts", theme, inner))
            .into_any_element()
    }

    pub fn render_remote_hosts_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_home_sync_card(theme, cx))
            .child(kit::card(theme, vec![self.render_this_computer_permissions(theme, cx).into_any_element()]));
        if self.data.remote_hosts.is_empty() {
            col = col.child(
                div()
                    .p(px(28.0))
                    .rounded(px(10.0))
                    .bg(kit::card_bg(theme))
                    .border_1()
                    .border_color(kit::hairline(theme))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .child(kit::symbol_tile(0xaf52de, Glyph::Globe, TileSize::Large, &self.icons(theme)))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(theme.text))
                            .child("No Remote Hosts"),
                    )
                    .child(
                        div()
                            .max_w(px(340.0))
                            .text_center()
                            .text_size(px(12.0))
                            .text_color(color(theme.muted))
                            .child(
                                "Add a Rex server you reach over the network, such as one shared with Tailscale. Switch to it from the session menu.",
                            ),
                    ),
            );
        } else {
            let rows: Vec<AnyElement> = self
                .data
                .remote_hosts
                .iter()
                .enumerate()
                .map(|(idx, host)| self.render_remote_host_row(idx, host, theme, cx))
                .collect();
            col = col.child(
                kit::card(theme, rows)
                    // A drag let go outside a row leaves no line behind.
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|sw, _, _, cx| {
                            if sw.host_drop_target.take().is_some() {
                                cx.notify();
                            }
                        }),
                    ),
            );
        }

        col = col
            .child(div().flex().justify_end().child(self.control_cell(
                "Add Remote Host",
                theme,
                div().p(px(3.0)).rounded(px(6.0)).child(crate::bounds::watching(
                    self.primary_button(
                        "Add Remote Host",
                        "rh-add",
                        "Add Remote Host",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx,
                        cx.listener(|sw, _, window, cx| sw.open_host_modal(None, window, cx)),
                    ),
                    "rh-add",
                )),
            )))
            .child(kit::footnote(
                "Hosts appear in the session menu. A host shared with Tailscale needs no password; your tailnet decides who can connect.",
                theme,
            ))
            .child(self.render_ssh_card(theme, cx));
        col.into_any_element()
    }

    fn render_this_computer_permissions(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        self.control_cell(
            "This Computer",
            theme,
            div()
                .px(px(14.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color(theme.text))
                        .child("This Computer"),
                )
                .child(self.render_script_questions_toggle("rh-local-script-questions".into(), None, theme, cx))
                .child(self.render_remote_control_toggle("rh-local-remote-control".into(), None, theme, cx)),
        )
    }

    fn render_script_questions_toggle(
        &self,
        id: SharedString,
        host: Option<&crate::settings::RemoteHost>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let address = host.map_or(self.local_server.as_str(), |host| host.address.as_str());
        let allowed = host.map_or(self.data.local_allow_script_questions, |host| host.allow_script_questions);
        let host = host.cloned();
        let row = div().flex().items_center().gap(px(8.0)).text_size(px(12.0)).text_color(color(theme.text));
        if rex_core::server::permission_endpoint(address).is_none() {
            let reason = if rex_core::server::is_local(address) {
                "Use an absolute socket path to allow script questions."
            } else {
                "Script questions are unavailable for this address."
            };
            if host.is_none() {
                self.search_summary("This Computer", reason);
            }
            return row.child(reason);
        }
        let local = host.is_none();
        let control = kit::toggle_switch(
            id.clone(),
            "Allow script questions",
            allowed,
            theme,
            cx.listener(move |sw, _, _, cx| sw.set_host_script_questions(host.clone(), !allowed, cx)),
        );
        let control = if local { self.primary_control("This Computer", control, cx) } else { control };
        row.child("Allow script questions").child(crate::bounds::watching(control, id))
    }

    /// A host's row: its name, then its address and status under it, and
    /// its actions in a menu, from the more button or a right click. Only an
    /// action a host needs, Retry or Resume, also shows as a button.
    fn render_remote_host_row(
        &self,
        idx: usize,
        host: &crate::settings::RemoteHost,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_paused = host.paused;
        let status = self.effective_host_status(host, cx);
        let refusal = match status {
            model::RemoteHostStatus::InvalidAddress(refusal) => Some(refusal),
            _ => None,
        };
        let (badge_label, badge_tone) = status.badge();
        let resolved = model::host_resolution_caption(&host.address);
        let address_caption =
            refusal.map_or_else(|| model::host_row_caption(&host.address), |why| why.message().into());
        let failure = status.failure_detail().map(str::to_owned);
        let origin_badge = match self.host_origin(host) {
            model::HostOrigin::InitLua => Some("init.lua"),
            model::HostOrigin::Shared => Some("Home"),
            model::HostOrigin::Local
                if !matches!(
                    self.home_sync.status,
                    crate::home_sync::HomeSyncStatus::Unsupported | crate::home_sync::HomeSyncStatus::Idle
                ) =>
            {
                Some("Local")
            }
            model::HostOrigin::Local => None,
        };
        let inline = model::host_inline_action(is_paused, &status).map(|action| {
            let id = host.id.clone();
            self.secondary_button(
                SharedString::from(format!("rh-inline-{}", host.id)),
                action.label(),
                ButtonStyle::Neutral,
                true,
                theme,
                cx,
                cx.listener(move |sw, _, window, cx| sw.run_host_action(&id, action, window, cx)),
            )
        });

        let open = self.host_menu.as_ref().filter(|m| m.menu.target.as_deref() == Some(host.id.as_str()));
        let menu = open.and_then(|m| {
            let entries = self.host_menu_entries(&host.id, cx)?;
            // A highlight put on rows that have since changed would land on
            // the wrong one.
            let selected = m.menu.selected.filter(|_| entries == m.menu.entries);
            let list = kit::action_menu(
                "rh-menu",
                &entries,
                selected,
                theme,
                cx.listener(|sw, &i: &usize, _, cx| sw.hover_host_menu(i, cx)),
                cx.listener(|sw, &i: &usize, window, cx| sw.pick_host_menu(i, window, cx)),
            );
            Some((list.into_any_element(), m.at_pointer.then_some(m.menu.at)))
        });
        let (button_menu, pointer_menu) = match menu {
            Some((list, Some(at))) => (None, Some(kit::pointer_menu(at, list))),
            Some((list, None)) => (Some(list), None),
            None => (None, None),
        };
        let more_id = SharedString::from(format!("rh-more-{}", host.id));
        let more = kit::more_button(
            more_id.clone(),
            &host.name,
            button_menu.is_some(),
            theme,
            cx.listener({
                let id = host.id.clone();
                move |sw, _, _, cx| sw.toggle_host_menu(&id, cx)
            }),
        );

        // The buttons are taller than the lines they sit on. Negative margins
        // stop them spacing those lines out, so a row with Retry is as tall
        // as one without.
        let more = div().flex_shrink_0().my(px(-5.0)).child(kit::pull_down(
            crate::bounds::watching(self.secondary_element(more, cx), more_id),
            26.0,
            button_menu,
        ));
        let inline = inline.map(|b| div().flex_shrink_0().ml_auto().my(px(-4.0)).child(b));
        // A drag carries a copy of the row; the row it would land on shows a
        // line above it.
        let dragged = DraggedHost {
            id: host.id.clone(),
            name: host.name.clone(),
            bg: theme.raised,
            fg: theme.text,
            accent: theme.accent,
        };
        div()
            .id(SharedString::from(format!("rh-row-{idx}")))
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .items_start()
            .gap(px(12.0))
            .when(self.host_drop_target == Some(idx), |d| d.border_t_2().border_color(color(theme.accent)))
            // The row a menu acts on stays marked while the menu is open.
            .when(open.is_some(), |d| d.bg(kit::control_bg(theme)))
            .on_drag(dragged, |host, _, _, cx| cx.new(|_| host.clone()))
            .on_drag_move(cx.listener(move |sw, ev: &DragMoveEvent<DraggedHost>, _, cx| {
                let over = ev.bounds.contains(&ev.event.position);
                let next = over.then_some(idx);
                if sw.host_drop_target != next {
                    sw.host_drop_target = next;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(move |sw, host: &DraggedHost, _, cx| {
                sw.drop_host(&host.id, idx, cx);
                sw.host_drop_target = None;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let id = host.id.clone();
                    move |sw, ev: &MouseDownEvent, _, cx| {
                        sw.open_host_menu(&id, Some(ev.position), cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(div().mt(px(2.0)).child(kit::symbol_tile(
                if is_paused { kit::OFF_TILE } else { 0xaf52de },
                host.icon.glyph(),
                TileSize::Large,
                &self.icons(theme),
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color(if is_paused { theme.muted } else { theme.text }))
                                    .child(host.name.clone()),
                            )
                            .child(more),
                    )
                    // Cut at the end: an address leads with its host, and
                    // what trails it, a tailnet's suffix or a socket's path,
                    // tells hosts apart least.
                    .child(host_caption(
                        div()
                            .id(SharedString::from(format!("rh-address-{idx}")))
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(color(theme.muted))
                            // A tooltip over an open menu would hide its rows.
                            .when(self.host_menu.is_none() && refusal.is_none(), |d| {
                                d.tooltip(kit::text_tooltip(host.address.clone().into(), theme))
                            }),
                        idx,
                        false,
                        address_caption.into(),
                    ))
                    .children(resolved.map(|caption| {
                        host_caption(
                            div().text_size(px(12.0)).text_color(color(theme.muted)),
                            idx,
                            true,
                            caption.into(),
                        )
                    }))
                    .child(
                        div()
                            .mt(px(4.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(status_pill(&badge_label, badge_tone, theme))
                                    .children(origin_badge.map(|tag| status_pill(tag, RollupTone::Muted, theme))),
                            )
                            .children(inline),
                    )
                    .children(failure.map(|message| {
                        div().mt(px(4.0)).text_size(px(12.0)).text_color(color(theme.muted)).child(message)
                    }))
                    .when(refusal.is_none(), |row| {
                        row.child(div().mt(px(4.0)).child(self.render_script_questions_toggle(
                            format!("rh-script-questions-{idx}").into(),
                            Some(host),
                            theme,
                            cx,
                        )))
                        .child(div().mt(px(4.0)).child(self.render_remote_control_toggle(
                            format!("rh-remote-control-{idx}").into(),
                            Some(host),
                            theme,
                            cx,
                        )))
                    }),
            )
            .children(pointer_menu)
            .into_any_element()
    }

    /// Which SSH agent ssh asks for keys for ssh:// hosts, and whether it
    /// answers.
    fn render_ssh_card(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use rex_core::ssh::AgentStatus;
        let custom = self.ssh_agent_custom;
        let picker = kit::segmented(
            "ssh-agent-kind",
            "SSH agent",
            &[("System agent", !custom), ("Custom socket", custom)],
            theme,
            Some(&self.primary_focus("SSH agent", "ssh-agent-kind", cx)),
            cx.listener(|sw, &idx: &usize, _, cx| {
                let custom = idx == 1;
                if custom == sw.ssh_agent_custom {
                    return;
                }
                if !custom && !sw.data.ssh_agent_socket.trim().is_empty() {
                    sw.data.ssh_agent_socket.clear();
                    sw.save_and_notify(cx);
                } else {
                    sw.ssh_agent_custom = custom;
                    sw.check_ssh_agent(cx);
                }
            }),
        );
        let needs_socket = self.ssh_agent_needs_socket();
        let status = if needs_socket {
            "Enter the full path of an agent's socket.".to_owned()
        } else {
            match &self.ssh_agent_check.status {
                None => "Checking…".to_owned(),
                Some(AgentStatus::Keys(1)) => "Answers with 1 key".to_owned(),
                Some(AgentStatus::Keys(n)) => format!("Answers with {n} keys"),
                Some(AgentStatus::Empty) => {
                    "Answers, but holds no keys. ssh still uses configured key files.".to_owned()
                }
                Some(AgentStatus::Unreachable) => "Doesn't answer".to_owned(),
                Some(AgentStatus::NoAgent) => "None: SSH_AUTH_SOCK isn't set".to_owned(),
            }
        };
        let mut rows = vec![
            self.row("SSH agent", Some("Where ssh finds keys for ssh:// hosts."), picker, theme).into_any_element(),
        ];
        if custom {
            let focus = self.search_primary("Agent socket", self.ssh_agent_input.read(cx).focus_handle(cx));
            rows.push(
                self.row(
                    "Agent socket",
                    None,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            self.detail_focus(focus).with_bounds(
                                div().child(
                                    text_field_box(
                                        "ssh-agent-socket",
                                        "Custom socket",
                                        240.0,
                                        &self.ssh_agent_input,
                                        theme,
                                    )
                                    .on_surface(self.row_surface("Agent socket", theme)),
                                ),
                            ),
                        )
                        .child(self.secondary_button(
                            "ssh-agent-use",
                            "Use",
                            ButtonStyle::Neutral,
                            !self.ssh_agent_input.read(cx).value().trim().is_empty(),
                            theme,
                            cx,
                            cx.listener(|sw, _, _, cx| {
                                let path = sw.ssh_agent_input.read(cx).value().trim().to_owned();
                                if path.is_empty() {
                                    return;
                                }
                                if path == sw.data.ssh_agent_socket {
                                    sw.check_ssh_agent(cx);
                                } else {
                                    sw.data.ssh_agent_socket = path;
                                    sw.save_and_notify(cx);
                                }
                            }),
                        )),
                    theme,
                )
                .into_any_element(),
            );
        }
        self.search_summary("Agent status", &status);
        rows.push(
            self.row(
                "Agent status",
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().max_w(px(240.0)).text_size(px(12.5)).text_color(color(theme.muted)).child(status))
                    .child(self.primary_button(
                        "Agent status",
                        "ssh-agent-check",
                        "Check",
                        ButtonStyle::Neutral,
                        !needs_socket,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| sw.check_ssh_agent(cx)),
                    )),
                theme,
            )
            .into_any_element(),
        );
        div()
            .flex()
            .flex_col()
            .child(kit::section_heading("SSH", true, theme))
            .child(kit::card(theme, rows))
            .child(kit::footnote(
                "An IdentityAgent in ~/.ssh/config still takes precedence, as it does in a terminal.",
                theme,
            ))
            .into_any_element()
    }

    pub fn render_host_modal(
        &self,
        editing: Option<String>,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let options = crate::settings::HostIcon::ALL
            .iter()
            .map(|&kind| (kind.label(), compact(kind.icon()), kind == self.host_icon, None));
        let icon_picker = kit::segments(
            HOST_ICON_ID,
            "Icon",
            options,
            theme,
            Some(&self.detail_focus(self.control_focus(HOST_ICON_ID, cx)).keyboard_only()),
            cx.listener(|sw, &idx, _, cx| {
                if let Some(icon) = crate::settings::HostIcon::ALL.get(idx) {
                    sw.host_icon = *icon;
                    cx.notify();
                }
            }),
        );
        let edit_conflict = self.host_edit_conflict();
        let status = match (&self.host_error, &self.host_test) {
            (Some(error), _) => Some((error.clone(), color(theme.danger))),
            (None, HostTest::Idle) => None,
            (None, HostTest::Running { connected_at, .. }) => {
                connected_at.as_ref().map(|addr| (format!("Connected at {addr}"), color(theme.muted)))
            }
            (None, HostTest::Testing) => Some(("Testing…".to_owned(), color(theme.muted))),
            (None, HostTest::Ok(text)) => Some((text.clone(), color(theme.muted))),
            (None, HostTest::Failed(text)) if matches!(&self.key_review, KeyReview::Failed(error) if error == text) => {
                None
            }
            (None, HostTest::Failed(text)) => Some((text.clone(), color(theme.danger))),
            (None, HostTest::UntrustedKey(text)) if matches!(self.key_review, KeyReview::Idle) => {
                Some((text.clone(), color(theme.danger)))
            }
            (None, HostTest::UntrustedKey(_)) => None,
        };
        let verified = match (&self.host_error, &self.host_test) {
            (None, HostTest::Running { listeners, https, .. }) => {
                Some(super::host_discovery::render_verified_host(listeners, https.as_deref(), theme, cx))
            }
            _ => None,
        };
        let review = self.render_key_review(theme, cx);
        let addr_val = self.host_address_input.read(cx).value();
        let inline_hint = match rex_core::hosts::check_home_endpoint(addr_val.as_ref()) {
            Err(rex_core::hosts::HomeEndpointIssue::SshUserInfo | rex_core::hosts::HomeEndpointIssue::UrlUserInfo)
                if rex_core::server::address_refusal(addr_val.as_ref()).is_none() =>
            {
                Some("The home host list can't store a user name; put it in ~/.ssh/config.")
            }
            Err(rex_core::hosts::HomeEndpointIssue::UnixSocket) if editing.is_none() => {
                Some("Socket paths work only on this computer, so this host stays here and isn't shared.")
            }
            _ if editing.is_some() && self.host_edit_guard.as_ref().is_some_and(|g| g.source.is_some()) => {
                Some("Declared in init.lua — saving stores an override on the server without editing init.lua.")
            }
            _ => None,
        };

        let editing_host =
            editing.as_deref().and_then(|id| self.data.remote_hosts.iter().find(|h| h.id == id)).cloned();
        let insets = crate::chrome::client_frame_insets(window.window_decorations());
        // Reserve room for the sheet header and buttons even at Settings' minimum height.
        let body_height = window.viewport_size().height - insets.top - insets.bottom - px(202.0);
        let adding = editing.is_none();
        let hint = |text: &str| div().text_size(px(11.0)).text_color(color(theme.muted)).child(text.to_owned());
        let ring = crate::text_field_chrome::RING_WIDTH;
        let body = div()
            .id("host-sheet-fields")
            .flex()
            .flex_col()
            .gap(px(10.0))
            .when(adding, |d| {
                // Leave room for the focus ring and outer track so the outer
                // track cannot cover the Tailnet Machines scrollbar.
                d.p(ring)
                    .pr(ring + super::scrollbars::TRACK_WIDTH)
                    .max_h(body_height.max(px(0.0)) + ring * 2.0)
                    .overflow_y_scroll()
                    .track_scroll(&self.host_discovery.fields_scroll)
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(labeled_field("Address", "host-address-box", 240.0, &self.host_address_input, theme))
                    .child(hint(model::BARE_HOST_HELP)),
            )
            .child(crate::bounds::watching(
                labeled_field("Name", "host-name-box", 240.0, &self.host_name_input, theme),
                "host-name-box",
            ))
            .when(adding, |d| {
                d.child(self.render_tailnet(theme, cx).unwrap_or_else(|| div().into_any_element())).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(hint(
                            "Type the address, ssh:// login, or socket path. A name left empty comes from the address.",
                        ))
                        .children(inline_hint.map(hint)),
                )
            })
            .when(!adding, |d| d.children(inline_hint.map(hint)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(div().text_size(px(12.5)).text_color(color(theme.text)).child("Icon"))
                    .child(icon_picker),
            )
            .children(editing_host.as_ref().map(|host| self.render_host_forwards(host, theme, cx)))
            .children(status.map(|(text, ink)| {
                let label = div().text_size(px(11.5)).text_color(ink).child(text);
                if matches!(self.host_test, HostTest::Failed(_)) {
                    crate::bounds::watching(label, "host-test-failed")
                } else {
                    label
                }
            }))
            .children(verified)
            .children(review)
            .children(edit_conflict.map(|text| {
                crate::bounds::watching(
                    div().text_size(px(11.5)).text_color(color(theme.danger)).child(text.to_owned()),
                    "host-edit-conflict",
                )
            }));
        let body = if adding {
            div()
                .relative()
                .m(-ring)
                .child(body)
                .child(super::scrollbars::vertical(&self.host_discovery.fields_scroll, theme))
                .into_any_element()
        } else {
            body.into_any_element()
        };

        let testing = matches!(self.host_test, HostTest::Testing);
        let saving = self.host_saving;
        let ready = self.host_form_ready();
        let remove = editing.as_ref().map(|id| {
            kit::dialog_button(
                "host-remove",
                "Remove Host",
                ButtonStyle::Danger,
                !saving,
                theme,
                cx.listener({
                    let id = id.clone();
                    move |sw, _, window, cx| sw.remove_host_from_sheet(&id, window, cx)
                }),
            )
        });
        let footer = div()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(8.0))
            .children(remove)
            .child(div().flex_1())
            .child(kit::dialog_button(
                "host-cancel",
                "Cancel",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            ))
            .child(crate::bounds::watching(
                kit::dialog_button(
                    "host-test",
                    "Test",
                    ButtonStyle::Neutral,
                    !self.host_test_busy && !saving,
                    theme,
                    cx.listener(|sw, _, _, cx| sw.test_host(cx)),
                ),
                "host-test",
            ))
            .child(crate::bounds::watching(
                kit::dialog_button(
                    "host-save",
                    if saving {
                        "Saving…"
                    } else if self.host_guard_loading {
                        "Loading…"
                    } else {
                        "Save"
                    },
                    ButtonStyle::Primary,
                    !saving && !testing && ready,
                    theme,
                    cx.listener({
                        let editing = editing.clone();
                        move |sw, _, window, cx| sw.save_host(editing.clone(), window, cx)
                    }),
                ),
                "host-save",
            ))
            .into_any_element();

        Some(
            kit::modal_sheet(
                "modal-host",
                window.window_decorations(),
                0xaf52de,
                self.host_icon.glyph(),
                if editing.is_some() { "Edit Remote Host" } else { "Add Remote Host" },
                Some(model::host_sheet_subtitle(addr_val.as_ref())),
                &self.modal_focus,
                body,
                footer,
                theme,
                &self.icons(theme),
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            )
            .into_any_element(),
        )
    }

    /// The Edit sheet's Forwards section: the port forwards the window that
    /// shows this host holds, and a port to add one.
    fn render_host_forwards(
        &self,
        host: &crate::settings::RemoteHost,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let forwards = Self::host_forwards(&host.address, cx);
        let has_session = Self::host_forward_window(&host.address, cx).is_some();
        let input = self.host_forward_input.read(cx).value();
        let can_add = has_session && parse_host_forward_port(&input).is_some();
        let typed = input.trim();
        let mut col = div().flex().flex_col().gap(px(6.0)).child(
            div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(color(theme.text)).child("Forwards"),
        );
        for (owner, f) in &forwards {
            let owner = *owner;
            let block = f.block.clone();
            let address = host.address.clone();
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(color(theme.text))
                            .child(format!("{} → {}", f.local, f.target)),
                    )
                    .child(kit::dialog_button(
                        SharedString::from(format!("rh-forward-stop-{}-{block}", owner.window_id().as_u64())),
                        "Remove",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx.listener(move |sw, _, _, cx| sw.remove_host_forward(owner, &address, &block, cx)),
                    )),
            );
        }
        col = col
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .text_color(color(theme.muted))
                            .child(format!("{}:", host.name)),
                    )
                    .child(text_field_box("rh-forward-port", &host.name, 88.0, &self.host_forward_input, theme))
                    .child(div().text_size(px(12.0)).text_color(color(theme.muted)).child("→"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(color(theme.muted))
                            .child(format!("localhost:{}", if typed.is_empty() { "port" } else { typed })),
                    )
                    .child(kit::dialog_button(
                        "rh-forward-add",
                        "Add",
                        ButtonStyle::Neutral,
                        can_add,
                        theme,
                        cx.listener({
                            let address = host.address.clone();
                            move |sw, _, window, cx| sw.add_host_forward(&address, window, cx)
                        }),
                    )),
            )
            .when(!has_session, |d| {
                d.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.muted))
                        .child(format!("Open a session on {} to add a forward.", host.name)),
                )
            });
        col.into_any_element()
    }

    /// The SSH host's keys, read for the user to compare with the key on
    /// the host before trusting it, as ssh's own question asks.
    fn render_key_review(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if matches!(self.key_review, KeyReview::Idle) && !matches!(self.host_test, HostTest::UntrustedKey(_)) {
            return None;
        }
        let small = |text: String, ink: Hsla| div().text_size(px(11.5)).text_color(ink).child(text);
        let mut col = div().flex().flex_col().gap(px(6.0));
        let generation = self.host_probe_generation;
        match &self.key_review {
            KeyReview::Idle => {
                col = col.child(div().flex().child(kit::dialog_button(
                    "host-review-key",
                    "Review Host Key",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(|sw, _, _, cx| sw.review_host_key(cx)),
                )));
            }
            KeyReview::Reading => col = col.child(small("Checking the host key…".to_owned(), color(theme.muted))),
            KeyReview::CheckingTrust => {
                col = col.child(small("Checking the host key again…".to_owned(), color(theme.muted)));
            }
            KeyReview::Failed(e) => col = col.child(small(e.clone(), color(theme.danger))),
            KeyReview::Ready(_, keys) => {
                for k in &keys.keys {
                    col = col.child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .text_size(px(11.5))
                            .child(div().w(px(64.0)).text_color(color(theme.muted)).child(k.kind.clone()))
                            .child(
                                div()
                                    .font_family(crate::stage::FONT_FAMILY)
                                    .text_color(color(theme.text))
                                    .child(k.fingerprint.clone()),
                            ),
                    );
                }
                col = col.child(small(
                    format!(
                        "Compare this with the host's own key (ssh-keygen -lf on its /etc/ssh/ssh_host_*_key.pub). Trusting adds it to {}.",
                        keys.known_hosts.display()
                    ),
                    color(theme.muted),
                ));
            }
        }
        if !matches!(self.key_review, KeyReview::Idle) {
            col = col.child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(kit::dialog_button(
                        "host-key-cancel",
                        "Cancel",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx.listener(move |sw, _, _, cx| sw.cancel_host_key_review(generation, cx)),
                    ))
                    .when(matches!(self.key_review, KeyReview::Ready(..)), |row| {
                        row.child(kit::dialog_button(
                            "host-key-trust",
                            "Trust",
                            ButtonStyle::Primary,
                            !self.host_saving,
                            theme,
                            cx.listener(move |sw, _, _, cx| sw.trust_host_key(generation, cx)),
                        ))
                    }),
            );
        }
        Some(col.into_any_element())
    }

    pub fn render_pause_host_confirm_modal(
        &self,
        id: &str,
        active_windows: usize,
        started_via_cli: bool,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let host = self.data.remote_hosts.iter().find(|h| h.id == id)?;
        let title = format!("Pause “{}”?", host.name);
        let subtitle = if active_windows == 1 {
            "1 open window uses this host".to_owned()
        } else {
            format!("{active_windows} open windows use this host")
        };
        let detail = if started_via_cli {
            "Pausing closes active connections to this host and stops background probes until you resume it. Because this window was opened on this host from the command line, it will show a Paused banner."
        } else {
            "Pausing closes active connections to this host and stops background probes until you resume it. Open windows will return to This Computer if available, or show a Paused banner."
        };
        let body = div().text_size(px(12.5)).text_color(color(theme.text)).child(detail).into_any_element();
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(kit::dialog_button(
                "pause-host-cancel",
                "Cancel",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            ))
            .child(kit::dialog_button(
                "pause-host-confirm",
                "Pause Host",
                ButtonStyle::Danger,
                true,
                theme,
                cx.listener({
                    let id = id.to_owned();
                    move |sw, _, _, cx| sw.commit_pause_host(&id, cx)
                }),
            ))
            .into_any_element();

        Some(
            kit::modal_sheet(
                "modal-pause-host",
                decorations,
                0xe8705f,
                host.icon.glyph(),
                &title,
                Some(&subtitle),
                &self.modal_focus,
                body,
                footer,
                theme,
                &self.icons(theme),
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            )
            .into_any_element(),
        )
    }

    pub fn render_remove_host_confirm_modal(
        &self,
        id: &str,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let host = self.data.remote_hosts.iter().find(|h| h.id == id)?;
        let title = format!("Remove “{}”?", host.name);
        let detail = model::remove_host_detail(self.host_origin(host));
        let body = div().text_size(px(12.5)).text_color(color(theme.text)).child(detail).into_any_element();
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(kit::dialog_button(
                "remove-host-cancel",
                "Cancel",
                ButtonStyle::Primary,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            ))
            .child(kit::dialog_button(
                "remove-host-confirm",
                "Remove Host",
                ButtonStyle::Danger,
                true,
                theme,
                cx.listener({
                    let id = id.to_owned();
                    move |sw, _, _, cx| sw.remove_host(&id, cx)
                }),
            ))
            .into_any_element();
        Some(
            kit::modal_sheet(
                "modal-remove-host",
                decorations,
                0xe8705f,
                host.icon.glyph(),
                &title,
                Some(&host.address),
                &self.modal_focus,
                body,
                footer,
                theme,
                &self.icons(theme),
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            )
            .into_any_element(),
        )
    }
}

/// A host row being dragged, carrying its name so the drag shows what moves.
#[derive(Clone)]
pub struct DraggedHost {
    pub id: String,
    name: String,
    bg: u32,
    fg: u32,
    accent: u32,
}

impl Render for DraggedHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(12.0))
            .h(px(28.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(7.0))
            .bg(color(self.bg))
            .border_1()
            .border_color(alpha(self.accent, 0.6))
            .text_color(color(self.fg))
            .text_size(px(13.0))
            .shadow(vec![BoxShadow {
                color: alpha(0x000000, 0.35),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(18.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .child(div().size(px(6.0)).rounded_full().bg(color(self.accent)))
            .child(self.name.clone())
    }
}

/// A label with its text field at the row's end, as the theme modals lay
/// their fields out.
fn labeled_field(
    label: &'static str,
    id: &'static str,
    width: f32,
    input: &Entity<gpui_kit::component::input::InputState>,
    theme: &Theme,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(div().text_size(px(12.5)).text_color(color(theme.text)).child(label))
        .child(text_field_box(id, label, width, input, theme))
}

#[cfg(test)]
mod host_caption_tests;
