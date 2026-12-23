use super::*;

impl SettingsWindow {
    pub(super) fn render_paired_devices_section(
        &self,
        local: bool,
        live: Option<&ServerLiveInfo>,
        retained: Option<&RetainedPairing>,
        heading: AnyElement,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut col = div().flex().flex_col().child(heading);

        let (pairing, policy) = match paired_section(local, live, retained, self.server_state.pairing_policy.as_ref()) {
            PairedSection::Ready { pairing, policy } => (pairing, policy),
            PairedSection::Footnote(copy) => {
                return col.child(kit::footnote(copy, theme)).into_any_element();
            }
        };
        let now = SystemTime::now();
        if let Some(request) = &pairing.request {
            let name = session::display_name(request.name.as_deref());
            let title = waiting_title(name.as_deref());
            let detail = waiting_detail(&request.requested_at, now);
            let review_label = match &name {
                Some(name) => format!("Review {name}"),
                None => "Review device".to_owned(),
            };
            let request_for_button = request.clone();
            let button = kit::button(
                "srv-review-request",
                "Review…",
                ButtonStyle::Neutral,
                self.server_state.busy.is_none(),
                theme,
                cx.listener(move |sw, _, window, cx| {
                    sw.request_review_pair(request_for_button.clone(), window, cx);
                }),
            )
            .map_element(|d| d.aria_label(review_label));
            let button = self.secondary_control(button, cx);
            let row = kit::row(&title, Some(&detail), button, theme);
            col = col.child(kit::card(theme, vec![row.into_any_element()]));
        }

        let mut rows = Vec::new();
        if pairing.devices.is_empty() {
            rows.push(kit::row("No paired devices.", None, div(), theme).into_any_element());
        } else {
            for device in &pairing.devices {
                let name = session::display_name(device.name.as_deref());
                let display = name.clone().unwrap_or_else(|| "Unnamed device".to_owned());
                let unconfirmed = self.server_state.unconfirmed_pairing_removals.contains(&device.id);
                let detail =
                    if unconfirmed { "Rex didn't confirm the removal.".to_owned() } else { device_detail(device, now) };
                let enabled = self.server_state.busy.is_none() && !unconfirmed;
                let id = device.id.clone();
                let name = name.clone();
                let button_id = remove_device_button_id(&device.id);
                let remove_label = format!("Remove {display}");
                let button = kit::button(
                    button_id,
                    "Remove…",
                    ButtonStyle::Neutral,
                    enabled,
                    theme,
                    cx.listener(move |sw, _, window, cx| {
                        sw.request_remove_device(id.clone(), name.clone(), window, cx);
                    }),
                )
                .map_element(|d| d.aria_label(remove_label));
                let button = self.secondary_control(button, cx);
                let accessible = device_accessible_label(&display, device, now);
                let row_id = SharedString::from(format!("srv-paired-row-{}", device.id.short()));
                let row = kit::row(&display, Some(&detail), button, theme)
                    .id(row_id)
                    .role(Role::ListItem)
                    .aria_label(accessible);
                rows.push(row.into_any_element());
            }
        }
        let list = kit::card(theme, rows).id("srv-paired-list").role(Role::List).aria_label("Paired devices");
        col = col.child(list);

        for (footnote, is_error) in eligible_pairing_footnotes(pairing, policy) {
            let footnote = kit::footnote(&footnote, theme);
            let footnote = if is_error { footnote.text_color(kit::error_ink(theme)) } else { footnote };
            col = col.child(footnote);
        }
        if let Some((message, seq)) = self.server_state.pairing_notice {
            let status = div().id(("srv-paired-notice", seq as usize)).size(px(0.0));
            col = col.child(crate::a11y::notice_status(status, message));
        }
        col.into_any_element()
    }

    /// The code another device scans: the server's tailnet address and
    /// nothing else, as `rex server tailscale pair` shows it.
    pub fn render_pair_modal(&self, theme: &Theme, decorations: Decorations, cx: &mut Context<Self>) -> AnyElement {
        if let Some(sheet) = self.pair_sheet.as_ref()
            && sheet.phase != SheetPhase::Tailscale
        {
            return self.render_pair_link_modal(sheet, theme, decorations, cx);
        }
        let note =
            |text: &'static str| div().text_center().text_size(px(12.0)).text_color(color(theme.muted)).child(text);
        let mut body = div().flex().flex_col().items_center().gap(px(10.0));
        let mut footer = div().flex().items_center().gap(px(8.0));
        let mut subtitle = "Tap “Pair via QR Code” in Rex on your other device.";
        let switch_available = self.pair_sheet.as_ref().is_some_and(|sheet| !sheet.review);
        let mut show_use_link = false;
        let ts_state = self.server_state.ready_info().and_then(|info| info.status.tailscale.as_ref()).map(|t| t.state);
        match self.server.pairing.as_deref() {
            _ if !server::is_local(&self.server.local_endpoint) => body = body.child(note(super::model::NOT_HERE)),
            _ if self.server_state.busy.is_some_and(|busy| busy != CHECKING_SERVER_STATUS) => {
                body = body.child(note("Waiting for the server action to finish…"));
            }
            _ if self.server_state.busy == Some(CHECKING_SERVER_STATUS)
                || matches!(self.server_state.load, ServerLiveLoad::Loading) =>
            {
                body = body.child(note("Checking server status…"));
            }
            _ if matches!(self.server_state.load, ServerLiveLoad::Unchecked) => {
                body = body.child(note("Close Pair Device and select Refresh to check server status."));
            }
            _ if matches!(
                self.server_state.load,
                ServerLiveLoad::Unavailable { reason: ServerCheckFailure::NoListener, .. }
            ) =>
            {
                body = body.child(note("No listener answered at the server socket."));
            }
            _ if matches!(self.server_state.load, ServerLiveLoad::Unavailable { .. }) => {
                body = body.child(note("Pairing is unavailable until this app connects to the server."));
            }
            Err(_) if ts_state == Some(TailscaleState::NeedsLogin) => {
                body = body
                    .child(svg().path(glyphs::path(Glyph::Globe, Grid::Px20)).size(px(20.0)).text_color(color(theme.muted)))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(theme.text))
                            .child("Sign In to Tailscale"),
                    )
                    .child(note(
                        "Rex Server has its own Tailscale connection, separate from the Tailscale app. Sign in to pair your other devices.",
                    ))
                    .child(kit::dialog_button(
                        "pair-sign-in",
                        "Sign In",
                        ButtonStyle::Primary,
                        true,
                        theme,
                        cx.listener(|sw, _, w, cx| sw.open_server_confirm(ServerAction::TailscaleLogin, w, cx)),
                    ));
                show_use_link = switch_available;
            }
            Err(why) => {
                body = body.child(note(why));
                show_use_link = switch_available;
            }
            Ok(url) => {
                subtitle = url;
                if let Some(m) = crate::qr::matrix(url) {
                    body = body.child(crate::qr::view(m, 6.0, color(0x000000), color(0xffffff)));
                }
                body = body
                    .child(note("Scan this with Rex on your other device. It has to be on the same tailnet."))
                    .child(note("The code holds this server's address, not a password or key."));
                let copy = url.to_owned();
                footer = footer.child(kit::dialog_button(
                    "pair-copy",
                    "Copy Address",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(move |sw, _, _, cx| {
                        write_explicit_clipboard(copy.clone(), cx);
                        sw.toast("Copied address", cx);
                    }),
                ));
                show_use_link = switch_available;
            }
        }
        if show_use_link {
            footer = footer.child(self.pair_sheet_button(
                "pair-use-link",
                "Use a Pairing Link Instead",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.begin_pairing_link(cx)),
                cx,
            ));
        }
        footer = footer.child(kit::dialog_button(
            "pair-done",
            "Done",
            ButtonStyle::Primary,
            true,
            theme,
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
        ));
        kit::modal_sheet(
            "modal-pair",
            decorations,
            0x3b82f6,
            Glyph::Laptop,
            "Pair Device",
            Some(subtitle),
            &self.modal_focus,
            body.into_any_element(),
            footer.into_any_element(),
            theme,
            &self.icons(theme),
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
        )
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn pair_sheet_button(
        &self,
        id: &'static str,
        label: &'static str,
        style: ButtonStyle,
        enabled: bool,
        theme: &Theme,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> crate::a11y::Control {
        let button = kit::dialog_button(id, label, style, enabled, theme, on_click);
        let button = if enabled {
            let focus = self.control_focus(id, cx);
            button.map_element(|d| d.track_focus(&focus))
        } else {
            button
        };
        button.map_element(|d| crate::bounds::watching(d, id))
    }

    fn render_pair_link_modal(
        &self,
        sheet: &PairingSheet,
        theme: &Theme,
        decorations: Decorations,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let note =
            |text: &str| div().text_center().text_size(px(12.0)).text_color(color(theme.muted)).child(text.to_owned());
        let mut body = div().flex().flex_col().items_center().gap(px(10.0));
        let mut footer = div().flex().items_center().gap(px(8.0));
        let text_color = color(theme.text);
        let now = SystemTime::now();

        match sheet.phase {
            SheetPhase::Tailscale => {}
            SheetPhase::Opening => body = body.child(note("Creating a pairing link…")),
            SheetPhase::LinkReady => {
                if let Some(link) = &sheet.link
                    && let Some(m) = crate::qr::matrix(link.as_str())
                {
                    body = body.child(crate::qr::view(m, 6.0, color(0x000000), color(0xffffff)));
                }
                body = body.child(note("Scan this with Rex on your other device."));
                if let Some(expiry) = link_expiry_note(sheet.our_open_until.as_deref(), now) {
                    body = body.child(note(&expiry));
                }
                body = body.child(note(SENTENCE_TUNNEL));
            }
            SheetPhase::Waiting => {
                if let Some(request) = &sheet.request {
                    let name = session::display_name(request.name.as_deref());
                    let enabled = !sheet.request_disabled(&request.device_id);
                    let panel = div()
                        .id("pair-sheet-waiting")
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(8.0))
                        .role(Role::Group)
                        .aria_label("Device waiting to pair")
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(text_color)
                                .child(waiting_title(name.as_deref())),
                        )
                        .child(
                            div()
                                .id("pair-sheet-code")
                                .text_size(px(26.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(text_color)
                                .role(Role::Label)
                                .aria_label(format!("Code {}", request.code.spoken()))
                                .aria_value(format!("Code {}", request.code.spoken()))
                                .child(request.code.grouped()),
                        )
                        .child(div().text_size(px(12.0)).text_color(color(theme.muted)).text_center().child(
                            "Approve only if your other device shows the same code. The device chose its own name.",
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(self.pair_sheet_button(
                                    "pair-reject",
                                    "Reject",
                                    ButtonStyle::Neutral,
                                    enabled,
                                    theme,
                                    cx.listener(|sw, _, _, cx| sw.pairing_choice(ChoiceAction::Reject, cx)),
                                    cx,
                                ))
                                .child(self.pair_sheet_button(
                                    "pair-approve",
                                    "Approve",
                                    ButtonStyle::Primary,
                                    enabled,
                                    theme,
                                    cx.listener(|sw, _, _, cx| sw.pairing_choice(ChoiceAction::Approve, cx)),
                                    cx,
                                )),
                        );
                    body = body.child(panel);
                    if sheet.unconfirmed_note() {
                        body = body.child(note("Ask the other device to try again."));
                    }
                } else {
                    body = body.child(note("A device wants to pair"));
                }
                body = body.child(note(SENTENCE_TUNNEL));
                if sheet.review {
                    body = body.child(note("This pairing window was opened elsewhere."));
                } else {
                    body = body.child(note("Closing this turns the device away."));
                }
            }
            SheetPhase::Approved => {
                body = body.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(text_color)
                        .child(approved_copy(sheet.approved_name.as_deref())),
                )
            }
            SheetPhase::Rejected => {
                if !sheet.review
                    && let Some(link) = &sheet.link
                    && let Some(m) = crate::qr::matrix(link.as_str())
                {
                    body = body.child(crate::qr::view(m, 6.0, color(0x000000), color(0xffffff)));
                }
                body = body.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(text_color)
                        .text_center()
                        .child("Rejected. Another device can still use this link."),
                );
                body = body.child(note(SENTENCE_TUNNEL));
                if sheet.review {
                    body = body.child(note("This pairing window was opened elsewhere."));
                }
            }
            SheetPhase::DeviceGaveUp => {
                if !sheet.review
                    && let Some(link) = &sheet.link
                    && let Some(m) = crate::qr::matrix(link.as_str())
                {
                    body = body.child(crate::qr::view(m, 6.0, color(0x000000), color(0xffffff)));
                }
                body = body.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(text_color)
                        .text_center()
                        .child("The device stopped asking to pair."),
                );
                body = body.child(note(SENTENCE_TUNNEL));
                if sheet.review {
                    body = body.child(note("This pairing window was opened elsewhere."));
                }
            }
            SheetPhase::Expired => body = body.child(note("The pairing link expired.")),
            SheetPhase::OpenUnconfirmed => body = body.child(note("Rex didn't confirm the pairing link.")),
            SheetPhase::OpenFailed => {
                if sheet.open_not_supported {
                    body = body.child(note("This Rex server can't pair devices."));
                } else {
                    body = body.child(note("Pairing couldn't come online."));
                    if let Some(error) = sheet.open_failed_error.as_deref() {
                        body = body.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(color(theme.muted))
                                .text_center()
                                .child(error.to_owned()),
                        );
                    }
                }
            }
            SheetPhase::ChoiceChecking => {
                body = body.child(note("Rex didn't confirm that choice. Checking the server…"));
            }
            SheetPhase::LostContact => body = body.child(note("Lost contact with the server.")),
            SheetPhase::ServerChanged => body = body.child(note("The server changed. Close this and pair again.")),
            SheetPhase::ServerRestarted => {
                body = body.child(note("The server restarted, so the pairing link stopped working."));
            }
        }

        match sheet.phase {
            SheetPhase::LinkReady | SheetPhase::Rejected | SheetPhase::DeviceGaveUp
                if !sheet.review && sheet.link.is_some() =>
            {
                footer = footer.child(self.pair_sheet_button(
                    "pair-copy-link",
                    "Copy Link",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(|sw, _, _, cx| sw.copy_pairing_link(cx)),
                    cx,
                ));
            }
            SheetPhase::Expired | SheetPhase::OpenUnconfirmed | SheetPhase::ServerRestarted if !sheet.review => {
                footer = footer.child(self.pair_sheet_button(
                    "pair-new-link",
                    "New Link",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(|sw, _, _, cx| sw.new_pairing_link(cx)),
                    cx,
                ));
            }
            SheetPhase::OpenFailed if !sheet.review && !sheet.open_not_supported => {
                footer = footer.child(self.pair_sheet_button(
                    "pair-new-link",
                    "New Link",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(|sw, _, _, cx| sw.new_pairing_link(cx)),
                    cx,
                ));
            }
            SheetPhase::LostContact => {
                footer = footer.child(self.pair_sheet_button(
                    "pair-check-again",
                    "Check Again",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(|sw, _, _, cx| sw.check_pairing_contact(cx)),
                    cx,
                ));
            }
            _ => {}
        }

        let can_use_tailscale = !sheet.review
            && self.server.pairing.is_ok()
            && matches!(
                sheet.phase,
                SheetPhase::LinkReady
                    | SheetPhase::Waiting
                    | SheetPhase::Rejected
                    | SheetPhase::DeviceGaveUp
                    | SheetPhase::Expired
                    | SheetPhase::OpenUnconfirmed
                    | SheetPhase::OpenFailed
                    | SheetPhase::ServerRestarted
            );
        if can_use_tailscale {
            footer = footer.child(self.pair_sheet_button(
                "pair-use-tailscale",
                "Use Tailscale Instead",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.use_tailscale_instead(cx)),
                cx,
            ));
        }
        footer = footer.child(self.pair_sheet_button(
            "pair-done",
            "Done",
            ButtonStyle::Primary,
            true,
            theme,
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            cx,
        ));
        if let Some((message, seq)) = sheet.notice {
            let status = div().id(("pair-sheet-notice", seq as usize)).size(px(0.0));
            body = body.child(crate::a11y::notice_status(status, message));
        }
        kit::modal_sheet(
            "modal-pair",
            decorations,
            0x3b82f6,
            Glyph::Laptop,
            "Pair Device",
            Some("Tap “Pair via QR Code” in Rex on your other device."),
            &self.modal_focus,
            body.into_any_element(),
            footer.into_any_element(),
            theme,
            &self.icons(theme),
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
        )
        .into_any_element()
    }
}
