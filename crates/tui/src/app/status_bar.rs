//! Lays out and draws the bottom status line.

use super::*;

fn draw_status_message(f: &mut Frame, y: u16, tabs_end: u16, text: &str, fg: Color, bg: Color) {
    let x = usize::from(f.cols).saturating_sub(columns(text));
    if x > usize::from(tabs_end) {
        f.put_clipped(x as u16, y, f.cols - x as u16, text, &Cell { fg, bg, ..Cell::default() });
    }
}

impl App {
    /// A window's name: the label the user gave it, or else the title of the
    /// program in its focused pane.
    pub(super) fn window_name(&self, w: &Value, index: usize) -> String {
        if !ui::has_default_label(w)
            && let Some(l) = w["label"].as_str()
        {
            return l.replace(char::is_control, " ");
        }
        w["focused_block_id"]
            .as_str()
            .and_then(|b| self.terminals.pane(b))
            .and_then(Pane::title)
            .map_or_else(|| (index + 1).to_string(), |title| title.replace(char::is_control, " "))
    }

    /// Lays out the status line's session name and window tabs.
    fn status_tabs(&self, width: u16) -> StatusTabs {
        let label = self.attachment.raw_view()["label"].as_str().unwrap_or("rex");
        let view = self.attachment.view();
        let active = view.active_window_id();
        let windows = view.windows().enumerate().map(|(i, window)| {
            let id = window.id().unwrap_or_default();
            Tab {
                id,
                name: self.window_name(window.raw(), i),
                bell: self.bells.contains(id),
                status: if self.attachment.has_view_stamp() {
                    self.activity.window_status(window, Some(id) == active)
                } else {
                    Default::default()
                },
            }
        });
        StatusTabs::layout(width, self.host_name.as_deref(), label, windows, active)
    }

    pub(super) fn priority_notice(&self) -> Option<&str> {
        if self.status.as_deref() == Some(rex_core::input::PASTE_UNCONFIRMED) {
            return Some(rex_core::input::PASTE_UNCONFIRMED);
        }
        if self.attachment.shown_has_newer_announcement() && !self.navigation.pending() && self.display.slow_refresh() {
            return Some(if self.attachment.refresh_stalled() {
                "Input paused. Could not refresh. Reopen the session."
            } else {
                "Input paused. Refreshing the session…"
            });
        }
        let actionable = |status: &str| {
            matches!(
                status,
                CONNECTION_CHANGED
                    | COMMANDS_NOT_RUN
                    | SESSION_CREATED_NOT_OPENED
                    | SESSION_NOT_OPENED
                    | ACTIVITY_NOT_OPENED
                    | SESSION_NOT_REOPENED
                    | DETACH_UNRESOLVED
                    | ATTACHMENT_UNCONFIRMED
                    | closing::CLOSE_UNCONFIRMED
                    | closing::UNDO_UNCONFIRMED
                    | KEY_NOT_SENT
                    | KEY_UNCONFIRMED
                    | PASTE_NOT_SENT
                    | super::relative_focus::KEYS_UNCONFIRMED
                    | super::relative_focus::KEYS_OVERFLOW
                    | super::relative_focus::PASTE_UNCONFIRMED
            )
        };
        let status = match self.status.as_deref() {
            Some(status) if actionable(status) => Some(status),
            _ if self.attachment.reopen_failed() => Some(SESSION_NOT_REOPENED),
            status => status,
        };
        let status = status.filter(|status| {
            (actionable(status) || self.attachment.offline_reason().is_none())
                && self.prefix.is_none()
                && !self.copy_leader
        })?;
        Some(if status == KEY_NOT_SENT && self.attachment.reopen_failed() {
            KEY_SESSION_NOT_REOPENED
        } else if status == KEY_NOT_SENT && !self.attachment.is_closed() && self.current_input_view().is_some() {
            KEY_INPUT_RESTORED
        } else if status == COMMANDS_NOT_RUN && self.attachment.offline_reason().is_some() {
            "Reconnecting. Commands not run."
        } else {
            status
        })
    }

    pub(super) fn draw_status(&self, f: &mut Frame, y: u16) -> StatusTabs {
        let bar = Color::Rgb { r: 0x30, g: 0x30, b: 0x38 };
        let paste_notice = self.paste_refused_until.map(|(_, notice)| notice);
        for x in 0..f.cols {
            f.set(x, y, Cell { text: " ".into(), fg: Color::Reset, bg: bar, ..Cell::default() });
        }
        if let Some(Overlay::Prompt { kind, text }) = &self.overlay {
            let x = f.put_str(0, y, &format!(" {} ", kind.title()), Color::Black, Color::Cyan, frame::BOLD);
            let end = f.put_str(x + 1, y, text, Color::White, bar, 0);
            if let Some(notice) = paste_notice {
                draw_status_message(f, y, end, notice, Color::Grey, bar);
            } else {
                f.put_str(end.max(x + 1) + 2, y, "enter to save · esc to cancel", Color::Grey, bar, 0);
            }
            f.cursor = Some(CursorState { x: end.min(f.cols - 1), y, style: SetCursorStyle::SteadyBar });
            return StatusTabs::default();
        }
        if matches!(self.overlay, Some(Overlay::Float(_))) {
            self.draw_float_status(f, y, bar);
            return StatusTabs::default();
        }
        if let Some(copy) = &self.copy_mode {
            let label = copy.mode.label();
            let end = if copy.mode.prompt.is_some() {
                f.put_str(0, y, " COPY ", Color::Black, Color::Cyan, frame::BOLD);
                f.put_str(6, y, &label, Color::White, bar, 0)
            } else {
                f.put_str(0, y, &format!(" {label} "), Color::Black, Color::Cyan, frame::BOLD)
            };
            if let Some(notice) = paste_notice {
                draw_status_message(f, y, end, notice, Color::Grey, bar);
            }
            return StatusTabs::default();
        }
        let mut tabs = self.status_tabs(f.cols);
        let opening = self.opening_shell_notice();
        let priority = opening.or_else(|| self.priority_notice());
        // A pending reconnect refusal and a failed reopen still need their recovery instructions.
        let paste_notice = paste_notice.filter(|_| {
            !matches!(
                priority,
                Some(
                    KEY_NOT_SENT | SESSION_NOT_REOPENED | KEY_SESSION_NOT_REOPENED | rex_core::input::PASTE_UNCONFIRMED
                )
            )
        });
        let shared_notice = match (paste_notice, priority) {
            (Some(paste), Some(KEY_UNCONFIRMED)) => Some(format!("{KEY_UNCONFIRMED_SHORT} · {paste}")),
            (Some(paste), Some(KEY_INPUT_RESTORED)) => Some(format!("{paste} · {KEY_INPUT_RESTORED}")),
            _ => None,
        };
        let notice =
            shared_notice.as_deref().filter(|text| columns(text) + 2 < usize::from(f.cols)).or_else(|| {
                match (paste_notice, priority) {
                    (Some(_), Some(KEY_UNCONFIRMED)) => Some(KEY_UNCONFIRMED_SHORT),
                    _ => paste_notice.or(priority),
                }
            });
        let recovery = notice
            .filter(|n| matches!(*n, SESSION_NOT_REOPENED | KEY_SESSION_NOT_REOPENED))
            .map(|n| format!("{n} Press {} for the session list.", self.bindings.shortcut(Command::Sessions)));
        let notice = recovery.as_deref().or(notice);
        let status_available =
            self.host_picker.is_none() && self.attachment.offline_reason().is_none() && !self.copy_leader;
        let show_status = status_available && self.overlay.is_none();
        let show_question = paste_notice.is_none()
            && (show_status || (status_available && matches!(self.overlay, Some(Overlay::Commands { .. }))));
        let question_text = (show_question && self.script_questions.waiting()).then(|| {
            if self.prefix.is_some() {
                format!(" {} · Open script question ", self.bindings.primary_label(Command::ScriptQuestion))
            } else {
                format!("Script question · {}", self.bindings.shortcut(Command::ScriptQuestion))
            }
        });
        let question = question_text.as_deref();
        let show_idle_notice = show_status && self.prefix.is_none() && question.is_none() && notice.is_none();
        let link = if show_idle_notice { self.open_offer_notice() } else { None };
        let transfer = if show_idle_notice && link.is_none() {
            self.transfer
                .summary()
                .map(|summary| format!("{summary} · {}", self.bindings.shortcut(Command::TransferStatus)))
        } else {
            None
        };
        let notice = notice.or(link.as_deref()).or(transfer.as_deref());
        let help =
            (show_idle_notice && notice.is_none()).then(|| format!(" {} help ", self.bindings.shortcut(Command::Help)));
        let notice_width = notice.map(columns);
        let question_width = question.map(columns);
        let combined_width = notice_width
            .zip(question_width)
            .map(|(notice, question)| notice + question + 2)
            .filter(|&width| width <= usize::from(f.cols));
        if let Some(width) = combined_width
            .or(notice_width)
            .or(question_width)
            .or_else(|| help.as_deref().map(columns))
            .filter(|&width| !tabs.fits_notice(f.cols, width))
        {
            let room = usize::from(f.cols).saturating_sub(width + 3);
            if room >= 10 {
                tabs = self.status_tabs(room as u16);
            }
        }
        let combined_start = combined_width.map(|width| {
            if tabs.fits_notice(f.cols, width) {
                f.cols - width as u16
            } else {
                tabs = StatusTabs::default();
                1
            }
        });
        let notice_style = Cell { fg: Color::Grey, bg: bar, ..Cell::default() };
        if let Some((notice, width)) = notice.zip(notice_width)
            && combined_start.is_none()
            && !tabs.fits_notice(f.cols, width)
        {
            // Don't hide the recovery instruction behind a long list of tabs.
            let short_recovery;
            let text = if usize::from(f.cols) > width {
                notice
            } else if recovery.is_some() {
                let shortcut = self.bindings.shortcut(Command::Sessions);
                short_recovery = if self.status.as_deref() == Some(KEY_NOT_SENT) {
                    format!("Key not sent. {shortcut} for sessions.")
                } else {
                    format!("Open sessions with {shortcut}.")
                };
                &short_recovery
            } else {
                match notice {
                    CONNECTION_CHANGED => "Connection changed. Try again.",
                    SESSION_NOT_OPENED => "Could not open session.",
                    ATTACHMENT_UNCONFIRMED => "Extra session may be attached.",
                    DETACH_UNRESOLVED => "Reopen rex-tui to switch.",
                    SESSION_CREATED_NOT_OPENED => "Session created. Check the list.",
                    _ => notice,
                }
            };
            f.put_clipped(1, y, f.cols.saturating_sub(1), text, &notice_style);
            return StatusTabs::default();
        }
        if let Some((question, width)) = question.zip(question_width)
            && notice.is_none()
            && !tabs.fits_notice(f.cols, width)
        {
            f.put_clipped(0, y, f.cols, question, &Cell { fg: Color::Cyan, bg: bar, ..Cell::default() });
            return StatusTabs::default();
        }
        f.put_clipped(
            0,
            y,
            tabs.session_end,
            &tabs.session,
            &Cell { fg: Color::Black, bg: Color::Cyan, attrs: frame::BOLD, ..Cell::default() },
        );
        for tab in &tabs.windows {
            let (fg, bg, attrs) = if tab.active {
                (Color::White, Color::Rgb { r: 0x50, g: 0x50, b: 0x60 }, frame::BOLD)
            } else if tab.bell {
                (Color::Yellow, bar, frame::BOLD)
            } else {
                (Color::Grey, bar, 0)
            };
            f.put_clipped(
                tab.span.start,
                y,
                tab.span.end - tab.span.start,
                &tab.text,
                &Cell { fg, bg, attrs, ..Cell::default() },
            );
        }
        if let Some((question, question_width)) = question.zip(question_width) {
            if let Some((x, (notice, notice_width))) = combined_start.zip(notice.zip(notice_width)) {
                f.put_clipped(x, y, notice_width as u16, notice, &notice_style);
                f.put_clipped(
                    x + notice_width as u16 + 1,
                    y,
                    question_width as u16,
                    question,
                    &Cell { fg: Color::Black, bg: Color::Cyan, ..Cell::default() },
                );
                return tabs;
            }
            if notice.is_none() {
                draw_status_message(f, y, tabs.end(), question, Color::Black, Color::Cyan);
                return tabs;
            }
        }
        let right = if let Some(notice) = notice.filter(|_| paste_notice.is_some()) {
            format!(" {notice} ")
        } else if let Some(opening) = opening {
            if self.prefix.is_some() {
                format!(" {opening} · {} … ", self.bindings.prefix_label())
            } else {
                format!(" {opening} ")
            }
        } else if self.copy_leader {
            " ^⇧space … [ copy mode ".to_owned()
        } else if self.prefix.is_some() {
            format!(" {} … ", self.bindings.prefix_label())
        } else if let Some(Overlay::TargetOpening { kind, .. }) = self.overlay {
            match kind {
                OpeningKind::Activity => " Opening activity pane… ".into(),
                OpeningKind::Search(_) => " Opening target… ".into(),
            }
        } else if self.navigation.pending() {
            " Navigating… ".into()
        } else if let Some(notice) = notice {
            format!(" {notice} ")
        } else if let Some(why) = self.attachment.offline_reason() {
            format!(" reconnecting: {} ", ui::truncate(why, 48))
        } else if let Some(s) = &self.status {
            format!(" {s} ")
        } else {
            help.unwrap_or_default()
        };
        let (fg, bg) = if self.prefix.is_some() {
            (Color::Black, Color::Yellow)
        } else if self.attachment.offline_reason().is_some() {
            (Color::White, Color::DarkRed)
        } else {
            (Color::Grey, bar)
        };
        draw_status_message(f, y, tabs.end(), &right, fg, bg);
        tabs
    }
}
