//! Every accent or danger text in Settings, painted over the surface it shows on.

use gpui_kit::{Context, Window, WindowHandle};
use serde_json::json;

use super::{
    HostTest, Modal, Page, Section, SettingsWindow, host_trust::KeyReview, model, model::ServerAction, search,
};
use crate::{
    integrations::{ActionKind, ActionOutput, StatusLoad},
    marks::test_tones::{ToneProbe, faint_tones},
    motion::Style,
    settings::{RemoteHost, Settings},
    theme::Theme,
    workspace::tests::test_workspace_child,
};

const ERROR: &str = "Lab failure";
const LETTERS: usize = ERROR.len() - 1;

struct Pages {
    probe: ToneProbe,
    window: WindowHandle<SettingsWindow>,
    theme: Theme,
}

impl Pages {
    fn open(section: Section, dark: bool) -> Self {
        let theme = faint_tones(dark);
        let mut probe = ToneProbe::new();
        let shown = theme.clone();
        // Keep the startup command and default folder errors in view with taller fallback fonts.
        let height = if section == Section::Terminal { 3200.0 } else { 2600.0 };
        let window = probe.open([1000.0, height], |window, cx| {
            let socket = Settings::settings_path().unwrap().with_file_name("local.sock");
            let local = format!("unix://{}", socket.display());
            let report = crate::diagnostics::local(&local, false, true);
            let page = Page::Section(section);
            let data = Settings { tint_with_theme: true, ..Default::default() };
            let mut sw =
                SettingsWindow::new(page, false, data, None, local, Default::default(), report, None, window, cx);
            sw.theme = shown;
            sw.system_motion = Style::Off;
            sw
        });
        let mut pages = Self { probe, window, theme };
        // The Themes page takes its colors from the settings when its first scan is in.
        pages.update(|_, _, _| {});
        let shown = pages.theme.clone();
        pages.update(|sw, _, _| {
            // The checks the page started answer in real time and would change its text midway.
            sw.server_state.op_seq += 1;
            sw.agents.op_seq += 1;
            sw.ssh_agent_check = Default::default();
            // A preview shows its theme's own colors, which the app does not adjust.
            (sw.themes_light, sw.themes_dark) = (vec![shown.clone()], vec![shown.clone()]);
            sw.theme = shown;
        });
        pages
    }

    fn update<R>(
        &mut self,
        change: impl FnOnce(&mut SettingsWindow, &mut Window, &mut Context<SettingsWindow>) -> R,
    ) -> R {
        let done = self
            .window
            .update(&mut self.probe.app, |sw, window, cx| {
                cx.notify();
                change(sw, window, cx)
            })
            .unwrap();
        self.probe.app.run_until_parked();
        done
    }

    fn check(&mut self) -> usize {
        self.probe.check(self.window, self.theme.chrome);
        self.probe.check(self.window, self.theme.chrome)
    }

    /// `change` puts `ERROR` on screen in a color of its own.
    fn shows(
        &mut self,
        what: &str,
        change: impl FnOnce(&mut SettingsWindow, &mut Window, &mut Context<SettingsWindow>),
    ) {
        let before = self.check();
        self.update(change);
        let after = self.check();
        assert!(after >= before + LETTERS, "{what}: {before} toned glyphs, then {after}");
    }
}

fn in_both_modes(name: &str, test: impl Fn(bool)) {
    // No programs on PATH, so the pages show the same thing whatever the machine has installed.
    let isolate = |child: &mut std::process::Command, home: &std::path::Path| {
        child.env("PATH", home);
    };
    if test_workspace_child(module_path!(), name, isolate) {
        [false, true].into_iter().for_each(test);
    }
}

#[::core::prelude::v1::test]
fn general_reads_at_rest_and_as_a_search_lands() {
    in_both_modes("general_reads_at_rest_and_as_a_search_lands", |dark| {
        let mut pages = Pages::open(Section::General, dark);
        assert!(pages.check() >= "What’snew".chars().count());
        pages.shows("the label's error", |sw, _, _| sw.client_label_error = Some(ERROR.into()));
        pages.update(|sw, window, cx| {
            sw.use_test_search_cue_clock();
            for title in ["Label", "Version"] {
                let hit = search::results(title, &sw.data.shortcuts, None).into_iter().find(|hit| hit.title == title);
                sw.choose_search_result(&hit.unwrap(), window, cx);
            }
        });
        for _ in 0..3 {
            pages.check();
        }
        assert_ne!(
            pages.update(|sw, _, _| sw.row_surface("Version", &sw.theme)),
            pages.theme.raised,
            "lands on Version"
        );
    });
}

#[::core::prelude::v1::test]
fn the_host_form_reads_in_every_failure() {
    in_both_modes("the_host_form_reads_in_every_failure", |dark| {
        let mut pages = Pages::open(Section::RemoteHosts, dark);
        pages.update(|sw, window, cx| sw.open_host_modal(None, window, cx));
        pages.shows("the form's error", |sw, _, _| sw.host_error = Some(ERROR.into()));
        pages.update(|sw, _, _| sw.host_error = None);
        pages.shows("a failed test", |sw, _, _| sw.host_test = HostTest::Failed(ERROR.into()));
        pages.update(|sw, _, _| sw.host_test = HostTest::Idle);
        pages.shows("a key to review", |sw, _, _| sw.host_test = HostTest::UntrustedKey(ERROR.into()));
        pages.update(|sw, _, _| sw.host_test = HostTest::Idle);
        pages.shows("a failed key review", |sw, window, cx| {
            sw.host_address_input.update(cx, |input, cx| input.set_value("ssh://lab.example.invalid", window, cx));
            sw.host_test = HostTest::UntrustedKey(String::new());
            sw.key_review = KeyReview::Failed(ERROR.into());
        });
        pages.update(|sw, _, cx| sw.close_modal(cx));

        pages.update(|sw, window, cx| {
            let home = "https://home.example.invalid".to_owned();
            sw.data.remote_hosts = vec![RemoteHost {
                id: "lab".into(),
                name: "Lab Alpha".into(),
                address: "lab.example.invalid".into(),
                home_key: Some(home.clone()),
                icon: Default::default(),
                paused: false,
                allow_script_questions: false,
                script_questions_identity: None,
            }];
            sw.home_sync.home_canonical = Some(home);
            sw.home_sync.home_hash = Some("before".into());
            sw.open_host_modal(Some("lab".into()), window, cx);
            let host = sw.data.remote_hosts[0].clone();
            sw.host_edit_guard = sw.host_edit_context(&host);
        });
        pages.shows("an edit conflict", |sw, _, _| {
            sw.home_sync.home_hash = Some("after".into());
            sw.observe_host_edit_list();
        });
        for severity in ["error", "warning"] {
            pages.update(|sw, _, cx| {
                sw.close_modal(cx);
                sw.home_sync.diagnostics.clear();
            });
            pages.shows(severity, |sw, _, _| {
                sw.home_sync.diagnostics = vec![rex_core::hosts::HostDiagnostic {
                    severity: severity.into(),
                    source: None,
                    message: ERROR.into(),
                }];
            });
        }
    });
}

#[::core::prelude::v1::test]
fn terminal_and_panes_errors_read() {
    in_both_modes("terminal_and_panes_errors_read", |dark| {
        let mut pages = Pages::open(Section::Terminal, dark);
        // The page reads the file when it first shows and on activation.
        pages.shows("the trusted links", |sw, _, _| sw.trusted_links = Err(ERROR.into()));
        pages.shows("the startup command", |sw, window, cx| {
            sw.startup_command_input.update(cx, |input, cx| input.set_value("'unfinished", window, cx));
        });
        pages.shows("the default folder", |sw, window, cx| {
            sw.data.new_session_default_folder = "relative/folder".into();
            sw.open_default_folder(window, cx);
        });
    });
}

#[::core::prelude::v1::test]
fn theme_controls_and_errors_read() {
    in_both_modes("theme_controls_and_errors_read", |dark| {
        let mut pages = Pages::open(Section::Themes, dark);
        let seen = pages.probe.hover_tones(pages.window, pages.theme.chrome);
        assert!(seen >= 2 * "New".len(), "{seen}");
        pages.update(|sw, window, cx| sw.open_new_theme(false, window, cx));
        pages.shows("the editor's error", |sw, _, _| sw.theme_error = Some(ERROR.into()));
    });
}

#[::core::prelude::v1::test]
fn agent_failures_read() {
    in_both_modes("agent_failures_read", |dark| {
        let mut pages = Pages::open(Section::Integrations, dark);
        pages.update(|sw, _, _| {
            sw.agents.status = StatusLoad::Loading;
            sw.agents.busy = None;
        });
        pages.shows("the status", |sw, _, _| sw.agents.status = StatusLoad::Failed(ERROR.into()));
        pages.update(|sw, _, _| sw.agents.status = StatusLoad::Loading);
        pages.shows("the last command's output", |sw, _, _| {
            sw.agents.last_action = Some(ActionOutput {
                kind: ActionKind::Setup,
                command_line: "lab setup".into(),
                succeeded: false,
                exit_code: None,
                output: ERROR.into(),
            });
        });
    });
}

#[::core::prelude::v1::test]
fn server_failures_read() {
    in_both_modes("server_failures_read", |dark| {
        let mut pages = Pages::open(Section::Server, dark);
        pages.shows("the last error", |sw, _, _| sw.server_state.last_error = Some(ERROR.into()));
        pages.shows("the binary link", |sw, _, _| sw.show_server_details = true);
        let ready = |tailscale: Option<&str>, pairing: Option<&str>| {
            let reply = json!({
                "pid": 4242, "instance_id": "lab-alpha", "started_at": "2026-12-17T00:00:00Z", "session_count": 0,
                "tailscale": {"state": "disabled", "error": tailscale},
            });
            model::ServerLiveLoad::Ready(Box::new(model::ServerLiveInfo {
                status: rex_core::session::ServerStatus::parse(&reply),
                version: None,
                negotiated_revision: Some(41),
                whoami: None,
                installed: None,
                pairing: rex_core::session::PairingStatus::parse(
                    &json!({"state": "on", "devices": [], "error": pairing}),
                ),
            }))
        };
        pages.update(|sw, _, _| sw.server_state.load = ready(None, None));
        pages.shows("the Tailscale error", |sw, _, _| sw.server_state.load = ready(Some(ERROR), None));
        pages.update(|sw, _, _| sw.server_state.load = ready(None, None));
        pages.shows("the pairing error", |sw, _, _| sw.server_state.load = ready(None, Some(ERROR)));
        pages.update(|sw, window, cx| sw.open_modal(Modal::ConfirmServer(ServerAction::Stop), window, cx));
        pages.shows("the dialog's error", |sw, _, _| sw.server_modal_error = Some(ERROR.into()));
    });
}

#[::core::prelude::v1::test]
fn pills_and_buttons_read_on_every_surface() {
    use super::{integrations_page::status_pill, kit, server_page::ts_state_pill, theme_editor::error_text};
    use crate::{contextmenu::Entry, integrations::RollupTone, themes::mix};
    use gpui_kit::IntoElement;
    use rex_core::session::TailscaleState;

    for theme in [false, true].map(faint_tones) {
        let landed = mix(theme.raised, theme.accent, super::search_marks::MAX_ROW_TINT);
        for ground in [theme.chrome, theme.bg, theme.raised, landed] {
            let theme = theme.clone();
            let seen = ToneProbe::new().swatches(ground, move |_, _| {
                let button = |id, style| kit::dialog_button(id, "Remove", style, true, &theme, |_, _, _| {});
                vec![
                    button("danger", kit::ButtonStyle::Danger).into_any_element(),
                    button("accent", kit::ButtonStyle::Accent).into_any_element(),
                    error_text(ERROR, &theme).into_any_element(),
                ]
            });
            assert_eq!(seen, 2 * "Remove".len() + LETTERS);
        }
        let ground = theme.raised;
        let seen = ToneProbe::new().swatches(ground, move |_, _| {
            let entries = [Entry::item("Delete", ()).danger()];
            vec![
                status_pill("Update", RollupTone::Warn, &theme).into_any_element(),
                status_pill("Failed", RollupTone::Error, &theme).into_any_element(),
                ts_state_pill(TailscaleState::Starting, &theme).into_any_element(),
                kit::action_menu("lab", &entries, None, &theme, |_, _, _| {}, |_, _, _| {}).into_any_element(),
            ]
        });
        assert!(seen >= 3 * "Update".len(), "{seen}");
    }
}
