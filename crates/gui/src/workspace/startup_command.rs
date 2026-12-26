//! Confirm commands supplied by a key binding or returned by a server script.

use gpui_kit::{prelude::*, *};
use serde_json::Value;

use super::{Command, Workspace};
use crate::{
    setting_actions::STARTUP_COMMAND_ACTION,
    settings_window::kit::{self, ButtonStyle},
    shell_command::parse_startup_command,
    theme::{Theme, color},
};

const SAVE: usize = 1;

struct Proposal {
    text: String,
    argv: Option<Vec<String>>,
}

impl Proposal {
    fn from_value(value: &Value) -> Result<Self, String> {
        let text = value.as_str().ok_or("Startup Command needs a text value")?;
        let argv = parse_startup_command(text).map_err(|err| err.to_string())?;
        Ok(Self { text: text.trim().to_owned(), argv })
    }

    fn preview(&self) -> String {
        match &self.argv {
            None => "Default login shell".to_owned(),
            // Quote each argument so empty args, escapes and control characters
            // cannot be mistaken for the shape of a different command.
            Some(argv) => argv.iter().map(|arg| format!("{arg:?}")).collect::<Vec<_>>().join("\n"),
        }
    }

    fn approved_value(self, answer: Option<usize>) -> Option<Value> {
        (answer == Some(SAVE)).then_some(Value::String(self.text))
    }
}

fn proposed_value(command: &Command) -> Option<&Value> {
    match command {
        Command::Setting(STARTUP_COMMAND_ACTION, Some(value)) => Some(value),
        _ => None,
    }
}

impl Workspace {
    /// Intercepts an externally supplied value, never the local palette's own
    /// text step. True means the caller must not dispatch the command itself.
    pub(super) fn confirm_startup_command(
        &mut self,
        command: &Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(value) = proposed_value(command) else { return false };
        let proposal = match Proposal::from_value(value) {
            Ok(proposal) => proposal,
            Err(err) => {
                self.toast(err, true);
                return true;
            }
        };
        // A script can return several actions; don't replace a prompt the
        // user may already be reading with a different proposal.
        if window.has_active_prompt() || self.pending_terminal_link.is_some() {
            return true;
        }
        self.with_palette_focus_change(window, cx, |ws, window, cx| ws.ask_startup_command(proposal, window, cx));
        true
    }

    fn ask_startup_command(&mut self, proposal: Proposal, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.settings.startup_command.clone();
        let prompt = cx.new(|cx| ConfirmPrompt {
            preview: proposal.preview(),
            focus: cx.focus_handle(),
            theme: self.theme.clone(),
        });
        cx.set_prompt_builder(move |_, _, _, _, handle, window, cx| handle.with_view(prompt.clone(), window, cx));
        let answer =
            window.prompt(PromptLevel::Warning, "Change Startup Command?", None, &["Cancel", "Save Command"], cx);
        cx.reset_prompt_builder();
        cx.spawn_in(window, async move |this, cx| {
            let Some(value) = proposal.approved_value(answer.await.ok()) else { return };
            let _ = this.update_in(cx, |ws, window, cx| {
                if ws.settings.startup_command == previous {
                    if let Err(err) = ws.change_setting(STARTUP_COMMAND_ACTION, Some(value), true, window, cx) {
                        ws.toast(err, true);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

struct ConfirmPrompt {
    preview: String,
    focus: FocusHandle,
    theme: Theme,
}

impl EventEmitter<PromptResponse> for ConfirmPrompt {}

impl Focusable for ConfirmPrompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ConfirmPrompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let title = "Change Startup Command?";
        let detail = "An action wants to change what new local terminals run.";
        div().size_full().occlude().bg(opaque_grey(0.0, 0.6)).flex().items_center().justify_center().px(px(16.0)).child(
            div()
                .id("startup-command-dialog")
                .role(Role::Dialog)
                .aria_label(title)
                .aria_description(detail)
                .track_focus(&self.focus)
                .capture_key_down(cx.listener(|prompt, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        cx.emit(PromptResponse(0));
                        cx.stop_propagation();
                    } else {
                        crate::a11y::dialog_tab(ev, &prompt.focus, window, cx);
                    }
                }))
                .w_full()
                .max_w(px(480.0))
                .rounded_lg()
                .bg(color(theme.bg))
                .text_color(color(theme.text))
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().text_sm().child(detail))
                .child(
                    div()
                        .id("startup-command-preview")
                        .role(Role::Label)
                        .aria_label(self.preview.clone())
                        .max_h(window.viewport_size().height * 0.45)
                        .overflow_scroll()
                        .rounded_md()
                        .bg(kit::well_bg(theme))
                        .p_2()
                        .text_sm()
                        .font_family(crate::stage::FONT_FAMILY)
                        .child(self.preview.clone())
                        .map(crate::kinetic::untracked_both),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(kit::dialog_button(
                            "cancel-startup-command",
                            "Cancel",
                            ButtonStyle::Neutral,
                            true,
                            theme,
                            cx.listener(|_, _, _, cx| cx.emit(PromptResponse(0))),
                        ))
                        .child(kit::dialog_button(
                            "save-startup-command",
                            "Save Command",
                            ButtonStyle::Primary,
                            true,
                            theme,
                            cx.listener(|_, _, _, cx| cx.emit(PromptResponse(SAVE))),
                        )),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[::core::prelude::v1::test]
    fn supplied_startup_command_values_only_pass_on_explicit_approval() {
        let actions = crate::actions::ClientActions::new();
        let text = "printf '%s' 'two words' ''";
        let command = actions.command(STARTUP_COMMAND_ACTION, Some(&json!({"value": text}))).unwrap();
        let review = || Proposal::from_value(proposed_value(&command).unwrap()).unwrap();
        assert_eq!(review().preview(), "\"printf\"\n\"%s\"\n\"two words\"\n\"\"");
        for cancel in [None, Some(0), Some(2)] {
            assert_eq!(review().approved_value(cancel), None);
        }
        assert_eq!(review().approved_value(Some(SAVE)), Some(json!(text)));
    }

    #[::core::prelude::v1::test]
    fn no_value_opens_a_local_step_but_an_explicit_clear_requires_approval() {
        assert!(proposed_value(&Command::Setting(STARTUP_COMMAND_ACTION, None)).is_none());
        assert!(proposed_value(&Command::NewTab).is_none());
        let command = Command::Setting(STARTUP_COMMAND_ACTION, Some(json!(" \t")));
        let review = || Proposal::from_value(proposed_value(&command).unwrap()).unwrap();
        assert_eq!(review().preview(), "Default login shell");
        assert_eq!(review().approved_value(Some(0)), None);
        assert_eq!(review().approved_value(Some(SAVE)), Some(json!("")));
    }

    #[::core::prelude::v1::test]
    fn invalid_startup_command_values_never_get_an_approval_prompt() {
        for value in [json!("printf 'private argument"), json!(["private argument"])] {
            let Err(error) = Proposal::from_value(&value) else { panic!("invalid command could be approved") };
            assert!(!error.contains("private argument"));
        }
    }
}
