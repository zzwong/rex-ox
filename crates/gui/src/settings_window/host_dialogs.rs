//! Settings > Remote Hosts dialogs: the host sheet and the pause and remove host confirmations.

use gpui_kit::{prelude::*, *};

use super::{
    HostTest, KeyReview, SettingsWindow,
    host_discovery::HOST_ICON_ID,
    kit::{self, ButtonStyle, text_field_box},
    model, parse_host_forward_port,
};
use crate::{
    icons::compact,
    theme::{Theme, color},
};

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

impl SettingsWindow {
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
            (Some(error), _) => Some((error.clone(), kit::error_ink(theme))),
            (None, HostTest::Idle) => None,
            (None, HostTest::Running { connected_at, .. }) => {
                connected_at.as_ref().map(|addr| (format!("Connected at {addr}"), color(theme.muted)))
            }
            (None, HostTest::Testing) => Some(("Testing…".to_owned(), color(theme.muted))),
            (None, HostTest::Ok(text)) => Some((text.clone(), color(theme.muted))),
            (None, HostTest::Failed(text)) if matches!(&self.key_review, KeyReview::Failed(error) if error == text) => {
                None
            }
            (None, HostTest::Failed(text)) => Some((text.clone(), kit::error_ink(theme))),
            (None, HostTest::UntrustedKey(text)) if matches!(self.key_review, KeyReview::Idle) => {
                Some((text.clone(), kit::error_ink(theme)))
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
                    div().text_size(px(11.5)).text_color(kit::error_ink(theme)).child(text.to_owned()),
                    "host-edit-conflict",
                )
            }));
        let body = if adding {
            div()
                .relative()
                .m(-ring)
                .child(crate::kinetic::list(body, &self.host_discovery.fields_scroll))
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
            KeyReview::Failed(e) => col = col.child(small(e.clone(), kit::error_ink(theme))),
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
