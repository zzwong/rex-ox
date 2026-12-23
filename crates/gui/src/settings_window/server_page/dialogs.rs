use super::*;

impl SettingsWindow {
    pub fn render_server_confirm_modal(
        &self,
        action: ServerAction,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let endpoint = &self.server.local_endpoint;
        let (title, confirm_label, is_danger, mut message) = server_confirm_copy(action, endpoint);
        let start_plan = match &self.server_state.start {
            StartOffer::Ready { plan, .. } if action == ServerAction::Start => Some(plan),
            _ => None,
        };
        if let Some(Plan::Ssh(checked)) = start_plan {
            message = ssh_start_message(&checked.host, &checked.socket);
        }

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(div().text_size(px(12.5)).text_color(color(theme.text)).child(message));

        match action {
            ServerAction::Start => {
                if let Some(plan) = start_plan {
                    body = body.child(div().text_size(px(11.5)).text_color(color(theme.muted)).child(format!(
                        "Rex {} · {}",
                        plan.build(),
                        plan.launcher_path()
                    )));
                }
            }
            ServerAction::Stop => {
                let count = self.server_state.ready_info().map(|info| info.status.session_count);
                body = body.child(
                    div().text_size(px(11.5)).text_color(color(theme.muted)).child(stop_server_target(endpoint, count)),
                );
            }
            ServerAction::TailscaleEnable => {
                body = body
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(color(theme.muted))
                                    .child("Device name (optional)"),
                            )
                            .child(text_field_box(
                                "srv-modal-ts-host",
                                "Device name (optional)",
                                420.0,
                                &self.ts_hostname_input,
                                theme,
                            )),
                    )
                    .child(self.row(
                        "Limit access to your Tailscale account",
                        Some("Only your signing Tailscale account may connect."),
                        self.toggle_switch(
                            "srv-modal-ts-limit",
                            "Limit access to your Tailscale account",
                            self.ts_enable_limit_access,
                            theme,
                            cx,
                            cx.listener(|sw, _, _, cx| {
                                sw.ts_enable_limit_access = !sw.ts_enable_limit_access;
                                cx.notify();
                            }),
                        ),
                        theme,
                    ));
            }
            ServerAction::TailscaleRename => {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div().text_size(px(12.0)).text_color(color(theme.muted)).child("New Tailscale device name"),
                        )
                        .child(text_field_box(
                            "srv-modal-ts-host",
                            "New Tailscale device name",
                            420.0,
                            &self.ts_hostname_input,
                            theme,
                        )),
                );
            }
            _ => {}
        }

        if let Some(err) = &self.server_modal_error {
            body = body.child(div().text_size(px(11.5)).text_color(kit::error_ink(theme)).child(err.clone()));
        }

        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(kit::dialog_button(
                "srv-confirm-cancel",
                "Cancel",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            ))
            .child(kit::dialog_button(
                "srv-confirm-ok",
                confirm_label,
                if is_danger { ButtonStyle::Danger } else { ButtonStyle::Primary },
                true,
                theme,
                cx.listener(move |sw, _, _, cx| sw.commit_server_action(action, cx)),
            ))
            .into_any_element();

        Some(
            kit::modal_sheet(
                "modal-server-confirm",
                decorations,
                if is_danger { 0xe8705f } else { 0xe05d44 },
                Glyph::Server,
                title,
                // Stop and Start name the socket in their message.
                Some(if matches!(action, ServerAction::Stop | ServerAction::Start) { "" } else { endpoint }),
                &self.modal_focus,
                body.into_any_element(),
                footer,
                theme,
                &self.icons(theme),
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            )
            .into_any_element(),
        )
    }

    pub fn render_remove_device_confirm_modal(
        &self,
        id: &DeviceId,
        name: Option<&str>,
        endpoint: &str,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = session::display_name(name);
        let (title, detail) = match &name {
            Some(name) => (
                format!("Remove “{name}”?"),
                format!(
                    "“{name}” can no longer reach this server, and its open connections close now. To use it again, pair it again."
                ),
            ),
            None => (
                "Remove this device?".to_owned(),
                "This device can no longer reach this server, and its open connections close now. To use it again, pair it again."
                    .to_owned(),
            ),
        };
        let body = div().text_size(px(12.5)).text_color(color(theme.text)).child(detail).into_any_element();

        let cancel_focus = self.control_focus("srv-remove-device-cancel", cx);
        let cancel = kit::button(
            "srv-remove-device-cancel",
            "Cancel",
            ButtonStyle::Neutral,
            true,
            theme,
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
        )
        .map_element(|d| d.track_focus(&cancel_focus));
        let confirm_focus = self.control_focus("srv-remove-device-confirm", cx);
        let id = id.clone();
        let endpoint = endpoint.to_owned();
        let confirm = kit::button(
            "srv-remove-device-confirm",
            "Remove Device",
            ButtonStyle::Danger,
            true,
            theme,
            cx.listener(move |sw, _, _, cx| sw.commit_remove_device(id.clone(), &endpoint, cx)),
        )
        .map_element(|d| d.track_focus(&confirm_focus));
        let footer = div().flex().items_center().gap(px(8.0)).child(cancel).child(confirm).into_any_element();

        kit::modal_sheet(
            "modal-remove-device",
            decorations,
            0xe8705f,
            Glyph::Server,
            &title,
            None,
            &self.modal_focus,
            body,
            footer,
            theme,
            &self.icons(theme),
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
        )
        .into_any_element()
    }
}
