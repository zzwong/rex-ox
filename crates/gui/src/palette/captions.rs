use gpui_kit::{App, SharedString};
use rex_core::prompt::Answer;

use super::{Action, Asking, CommandAvailability, HostSave, Mode, Palette, StatusEdit, rows::status_title};
use crate::{
    commands::{opens_list, without_ellipsis},
    dirs::{self, Purpose, Step},
    rename::Target,
    switcher::SelectionKey,
    workspace::Command,
};

/// What a list says when nothing matches.
pub(super) const NO_RESULTS: &str = "No Results";

const ADD_HOST_HINT: &str = "Type the address, ssh:// login, or socket path";

impl Palette {
    /// The heading over the rows, if this list has one. A second step names
    /// itself in the field's chip instead.
    pub(super) fn dialog_title(&self) -> Option<SharedString> {
        match self.mode {
            Mode::Prompt(_)
            | Mode::CheckingRestart
            | Mode::RestartServer(_)
            | Mode::Transfer(
                crate::workspace::file_transfer::Page::Confirm(_) | crate::workspace::file_transfer::Page::Leave { .. },
            ) => self.chip(),
            _ => None,
        }
    }

    pub(crate) fn section_in(
        &self,
        ws: &crate::workspace::Workspace,
        mut fits: impl FnMut(&str) -> bool,
    ) -> Option<SharedString> {
        if let Some(asking) = &self.prompt
            && let Some(pane) = &asking.prompt.pane
        {
            let source = ws.pane_question_source(pane);
            let prefix = format!("From {}", source.location);
            // A small floating window may have less room than the normal minimum card width.
            let place = if fits(&format!("{prefix}…")) { prefix } else { source.compact };
            return Some(format!("{place} · {}{}", asking.host, source.titles).into());
        }
        self.section()
    }

    pub(super) fn section(&self) -> Option<SharedString> {
        match self.mode {
            Mode::Prompt(_) => self.prompt.as_ref().map(|asking| format!("From {}", asking.host).into()),
            Mode::Dirs(purpose) if purpose.transfers() => {
                let bound = self.browse.as_ref()?.bound.as_ref()?;
                let host = bound.binding.host.as_str();
                if let Some(location) = &bound.location {
                    return Some(
                        format!("Download from {host} · {}:{}", dirs::base_name(&location.path), location.coordinates)
                            .into(),
                    );
                }
                Some(
                    if purpose == Purpose::Download {
                        format!("Download from {host}")
                    } else {
                        format!("Upload to {host}")
                    }
                    .into(),
                )
            }
            // The beta names the header Go to in both browsers.
            Mode::Dirs(_) => Some("Go to".into()),
            Mode::Keybinding { .. } if !self.items.is_empty() => Some("Choose a Key to Remove It".into()),
            _ => None,
        }
    }

    pub(super) fn chip(&self) -> Option<SharedString> {
        step_chip(&self.mode, self.prompt.as_ref())
    }

    pub(super) fn list_message(&self, cx: &App) -> Option<crate::keycaps::Message> {
        let text = match &self.mode {
            Mode::AddHost => Some(match &self.host_save {
                HostSave::Ready if self.query(cx).is_empty() => {
                    match crate::settings_window::tailnet_message(&self.tailnet) {
                        Some(message) => format!("{message} {ADD_HOST_HINT}.").into(),
                        None => ADD_HOST_HINT.into(),
                    }
                }
                HostSave::Ready => ADD_HOST_HINT.into(),
                HostSave::Saving { .. } => "Saving host…".into(),
                HostSave::Failed(error) => error.clone().into(),
            }),
            Mode::Keybinding { .. } => return self.key_error.clone(),
            Mode::Forward => self.forward.as_ref()?.message().map(Into::into),
            Mode::Prompt(_) => self.prompt.as_ref().and_then(Asking::icon_notice),
            Mode::MoveTabToSession(_) if self.items.is_empty() => {
                Some(crate::workspace::transfer_tab::TAB_MOVE_STALE.into())
            }
            Mode::Anything | Mode::MoveTabToSession(_) | Mode::ClosePortForward
                if self.selected == usize::MAX && !self.shown.is_empty() =>
            {
                Some("Results changed. Choose a result to continue.".into())
            }
            _ => None,
        };
        text.map(crate::keycaps::Message::plain)
    }

    pub(super) fn message_is_error(&self) -> bool {
        matches!(self.host_save, HostSave::Failed(_))
            || (matches!(self.mode, Mode::Keybinding { .. }) && self.key_error.is_some())
    }

    /// What the field says when nothing is listed.
    pub(super) fn empty_text(&self, cx: &App) -> &'static str {
        match &self.mode {
            Mode::Rename(Target::Session(_)) => "Type a new session name",
            Mode::Rename(_) => "Type a new name",
            Mode::Keybinding { .. } => "No shortcut yet",
            Mode::Forward => "Type a port, such as 3000",
            Mode::ClosePortForward if self.forward.as_ref().is_none_or(|p| p.running.is_empty()) => {
                "No running port forwards in this window"
            }
            Mode::Prompt(_) if self.prompt.as_ref().is_some_and(|a| a.prompt.choices.is_empty()) => "Nothing to choose",
            Mode::Dirs(_) => {
                let query = self.query(cx);
                match self.browse.as_ref().and_then(|b| b.current(&query)) {
                    None => "Reading…",
                    Some(l) => dirs::trouble(&l.status).unwrap_or(NO_RESULTS),
                }
            }
            _ => NO_RESULTS,
        }
    }

    /// The key hints along the foot of the card, left to right; the last is
    /// what Enter does.
    pub(super) fn footer_hints(&self, availability: CommandAvailability) -> Vec<(SharedString, &'static str)> {
        let chosen = self.chosen();
        let mut hints = footer_hints_for(
            &self.mode,
            chosen.as_ref(),
            self.depth() > 0,
            self.prompt.as_ref(),
            chosen.as_ref().is_some_and(|action| availability.why(action).is_some()),
        );
        if let Some(pin) = self.chosen_item().and_then(|i| i.place.as_deref()).and_then(|p| p.pin.as_ref()) {
            hints.insert(0, (pin.hint().into(), "Ctrl ↩"));
        }
        hints
    }
}

/// The shortcut ID Ctrl+Enter can change for a row, or `None` when the row
/// takes an argument or isn't a command Settings can bind.
pub(super) fn shortcut_id(action: &Action) -> Option<&'static str> {
    action.shortcut_command().and_then(crate::commands::shortcut_for)
}

pub(super) fn footer_hints_for(
    mode: &Mode,
    chosen: Option<&Action>,
    in_step: bool,
    prompt: Option<&Asking>,
    unavailable: bool,
) -> Vec<(SharedString, &'static str)> {
    let mut hints: Vec<(SharedString, &'static str)> = Vec::new();
    if in_step {
        hints.push(("Back".into(), "Esc"));
    } else if matches!(mode, Mode::MoveTabToSession(_)) {
        hints.push(("Cancel".into(), "Esc"));
    }
    // Enter ticks a row of a question that takes several, so submitting
    // is its own key, there whether or not a row is selected.
    if let Some(asking) = prompt.filter(|a| a.prompt.multiple) {
        if chosen.is_some() {
            hints.push(("Toggle".into(), "↩"));
        }
        hints.push((asking.submit_label().into(), "Ctrl ↩"));
        return hints;
    }
    let finish = match mode {
        Mode::Dirs(Purpose::Insert) => "Insert",
        Mode::Dirs(Purpose::UploadTo) => "Upload Here",
        Mode::Dirs(Purpose::Download) => "Download",
        _ => "Go",
    };
    if matches!(mode, Mode::Dirs(_)) {
        hints.push(("Up".into(), "←"));
    }
    // Enter ticks a folder for a download, so opening it is the arrow's.
    if matches!(chosen, Some(Action::Dir(Step::Pick { dir: true, .. }))) {
        hints.push(("Open".into(), "→"));
    }
    if unavailable {
        return hints;
    }
    let enter: &str = match chosen {
        Some(Action::Run(Command::CloseSession)) => "Close",
        Some(Action::Run(cmd)) if opens_list(cmd) || *cmd == Command::RestartServer => "Open",
        Some(Action::OpenStep(_)) => "Open",
        Some(Action::Run(Command::Setting(_, Some(_)))) => "Set",
        Some(Action::Run(Command::Setting(_, None))) => "Toggle",
        Some(Action::Run(_) | Action::SetTabLayout(_)) => "Run",
        Some(
            Action::Switch(_)
            | Action::GoObserved { tab: None, .. }
            | Action::PickSession(SelectionKey::Session { .. }),
        ) => "Switch",
        Some(Action::PickSession(
            SelectionKey::Create { .. } | SelectionKey::HeaderNewSession(_) | SelectionKey::NewSession { .. },
        )) => "Create",
        Some(Action::PickSession(SelectionKey::RetryHost(_))) => "Retry",
        Some(Action::PickSession(SelectionKey::ResumeHost(_))) => "Resume",
        Some(Action::PickSession(SelectionKey::ReconnectHost(_))) => "Reconnect",
        Some(Action::PickSession(SelectionKey::AddRemoteHost)) => "Open",
        Some(Action::AddHost(_)) => "Save",
        Some(Action::ChooseTailnetPeer { .. }) => "Choose",
        Some(Action::Tab(_) | Action::Pane(_) | Action::Go(..) | Action::GoObserved { .. }) => "Go",
        Some(Action::MoveToTab(..) | Action::MoveTabToSession(..)) => "Move",
        Some(Action::Theme(_)) => "Choose",
        Some(Action::FollowedTheme) => "Close",
        Some(Action::Script(..)) => "Run",
        Some(Action::Rename(..)) => "Rename",
        Some(Action::RestoreLent(..) | Action::RestoreSessionName(..)) => "Restore",
        Some(Action::Forward(..) | Action::ForwardHint(..)) => "Forward",
        Some(Action::RefreshForwardHints(_)) => "Refresh",
        Some(Action::StopForward(..)) => "Stop",
        Some(Action::ClearShortcut(..)) => "Remove",
        Some(Action::RestartServer(_)) => "Restart",
        Some(Action::Transfer(choice)) => match mode {
            Mode::Transfer(page) => page.enter_label(*choice),
            _ => "Choose",
        },
        Some(Action::Back)
            if matches!(
                mode,
                Mode::CheckingRestart
                    | Mode::RestartServer(_)
                    | Mode::Transfer(crate::workspace::file_transfer::Page::Confirm(_))
            ) =>
        {
            "Cancel"
        }
        Some(Action::UnavailableFavorite(_)) => return hints,
        Some(Action::Back) => "Back",
        Some(Action::Dir(Step::Open(_))) => {
            hints.push((finish.into(), "Ctrl ↩"));
            "Open"
        }
        Some(Action::Dir(Step::Pick { .. })) => {
            hints.push((finish.into(), "Ctrl ↩"));
            "Toggle"
        }
        Some(Action::Dir(_)) => finish,
        Some(Action::Answer(answer)) => answer_label(prompt, answer),
        Some(Action::EditStatus(_, StatusEdit::Sound(_))) => "Choose",
        Some(Action::EditStatus(..) | Action::Tick(_)) => "Toggle",
        Some(Action::OpenStatusSound(_)) => "Open",
        None => return hints,
    };
    if chosen.and_then(shortcut_id).is_some() {
        hints.push(("Change Keybinding".into(), "Ctrl ↩"));
    }
    hints.push((enter.into(), "↩"));
    hints
}

/// What Enter on an answer row says it does: the question's `confirm` label,
/// else Use for typed text and Choose for a choice. An answer row only ever
/// belongs to a question, which names the label.
fn answer_label<'a>(prompt: Option<&'a Asking>, answer: &Answer) -> &'a str {
    match prompt {
        Some(asking) => asking.answer_label(answer),
        None => match answer {
            Answer::Text(_) => "Use",
            Answer::Ids(_) | Answer::Cancelled => "Choose",
        },
    }
}

/// The name a second step shows in the field's chip. A step with nothing to
/// name, such as the root command list, keeps the magnifier.
pub(super) fn step_chip(mode: &Mode, prompt: Option<&Asking>) -> Option<SharedString> {
    match mode {
        Mode::Sessions => Some("Session".into()),
        Mode::AddHost => Some("Add Host".into()),
        Mode::Themes => Some("Theme".into()),
        Mode::Modes => Some("Enter Mode".into()),
        Mode::RestoreFloats => Some("Restore Floating Window".into()),
        Mode::MoveToTab(_) => Some("Move to Tab".into()),
        Mode::MoveTabToSession(_) => Some("Move Tab to Session".into()),
        Mode::Forward => Some("Forward Port".into()),
        Mode::ClosePortForward => Some("Close Port Forward".into()),
        Mode::Dirs(Purpose::Go) => Some("Go to Directory".into()),
        Mode::Dirs(Purpose::Insert) => Some("Insert Path".into()),
        Mode::Dirs(Purpose::UploadTo) => Some("Upload".into()),
        Mode::Dirs(Purpose::Download) => Some("Download".into()),
        Mode::Transfer(page) => Some(page.chip().into()),
        Mode::Hosts(verb) => Some(verb.chip().into()),
        Mode::Setting(name) => crate::setting_actions::find(name).map(|d| d.step_name().into()),
        Mode::StatusOptions(kind) => Some(status_title(*kind).into()),
        Mode::StatusSound(_) => Some("Sound".into()),
        Mode::Rename(target) => Some(
            match target {
                Target::Pane(_) => "Rename Pane",
                Target::Tab(_) => "Rename Tab",
                Target::Session(_) => "Rename Session",
            }
            .into(),
        ),
        Mode::Keybinding { title, .. } => Some(without_ellipsis(title).to_owned().into()),
        Mode::CheckingRestart | Mode::RestartServer(_) => Some("Restart Server".into()),
        // A question is named by its title, as other steps are. An action
        // that gives none still gets a chip rather than the magnifier.
        Mode::Prompt(_) => {
            Some(prompt.map(|a| a.prompt.title.as_str()).filter(|t| !t.is_empty()).unwrap_or("Answer").into())
        }
        Mode::Commands | Mode::Anything => None,
    }
}

/// The keys an empty list still shows, dimmed: what its rows would offer.
fn no_results_hints() -> Vec<(SharedString, &'static str)> {
    vec![("Change Keybinding".into(), "Ctrl ↩"), ("Run".into(), "↩")]
}

/// Fills the footer over an empty list, and says whether to dim it. The Mac
/// keeps the keys a command row would offer over an empty command list; a
/// step says what its own field takes instead. Add Host has no rows until
/// an address is typed, so its Save row is never dimmed.
pub(super) fn empty_footer(mode: &Mode, hints: &mut Vec<(SharedString, &'static str)>, empty: bool) -> bool {
    if empty && hints.is_empty() && *mode == Mode::Commands {
        *hints = no_results_hints();
    }
    empty && *mode != Mode::AddHost
}

pub(super) fn keybinding_placeholder(title: &str) -> String {
    format!("Press a shortcut for {}", without_ellipsis(title))
}

#[cfg(test)]
mod tests;
