//! The About Rex window: versions, manual update checks and the project changelog.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

use crate::{
    chrome::{client_frame_insets, frame_corner_radii, window_frame},
    diagnostics::Report,
    icons::{APP_LOGO, IconName, compact, icon, sized},
    links,
    settings_window::kit::{self, ButtonStyle},
    theme::{Theme, color},
    updates,
    workspace::{EditorThemePreview, write_explicit_clipboard},
};

pub(crate) const CHANGELOG_URL: &str = "https://github.com/zzwong/rex-ox/blob/main/CHANGELOG.md";
pub(crate) const CHANGELOG_LABEL: &str = "Project changelog";

/// The window, shadow included: the frame gives 20 px a side to the drop
/// shadow, leaving this for what it draws.
const WIDTH: f32 = 440.0;
const HEIGHT: f32 = 508.0;
/// How long the copy confirmation stays under the button.
const COPIED: Duration = Duration::from_millis(3600);

/// What invoking About Rex does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Show {
    /// Nothing is showing it: open a window.
    Open,
    /// One is: bring it forward.
    Raise,
}

/// Which copy button the confirmation under them names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Copied {
    Version,
    Debug,
}

/// About has one window per process. Its facts don't change with the
/// workspace that asked for it, so a second window would only repeat them.
/// `open` counts the About windows on screen.
pub fn show(open: usize) -> Show {
    if open == 0 { Show::Open } else { Show::Raise }
}

pub struct AboutWindow {
    report: Report,
    theme: Theme,
    _editor_theme_sub: Subscription,
    /// Which copy button last ran, while its confirmation shows.
    copied: Option<(Copied, Instant)>,
    focus: FocusHandle,
    update_focus: FocusHandle,
    install: InstallGuidance,
    _install_task: Task<()>,
    check: Option<CheckTask>,
    outcome: Option<updates::Outcome>,
    expiry: Option<Task<()>>,
}

struct CheckTask {
    cancel: updates::Cancellation,
    _task: Task<()>,
}

enum InstallGuidance {
    Reading,
    Unavailable,
    Ready(Arc<updates::Status>),
}

impl AboutWindow {
    fn new(report: Report, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let editor_theme_sub = cx.observe_global::<EditorThemePreview>(|_, cx| cx.notify());
        let task = cx.spawn(async |this, cx| {
            let status = cx.background_executor().spawn(async { updates::inspect() }).await;
            let _ = this.update(cx, |about, cx| {
                about.install =
                    status.map_or(InstallGuidance::Unavailable, |status| InstallGuidance::Ready(Arc::new(status)));
                cx.notify();
            });
        });
        Self {
            report,
            theme,
            _editor_theme_sub: editor_theme_sub,
            copied: None,
            focus,
            update_focus: cx.focus_handle(),
            install: InstallGuidance::Reading,
            _install_task: task,
            check: None,
            outcome: None,
            expiry: None,
        }
    }

    fn check_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(status) = &self.install else { return };
        if self.check.is_some() || !status.can_check() {
            return;
        }
        let expected = status.clone();
        let cancel = updates::Cancellation::default();
        let flag = cancel.flag();
        let task = cx.spawn_in(window, async move |this, cx| {
            let (deliver, result) = futures::channel::oneshot::channel();
            cx.background_executor()
                .spawn(async move {
                    updates::check(expected, &flag, |checked| {
                        let _ = deliver.send(checked);
                    });
                })
                .detach();
            let Ok(checked) = result.await else { return };
            let _ = this.update_in(cx, |about, window, cx| {
                // Keep Cancellation alive through the acknowledgement so its Drop
                // cannot stop the helper during publication.
                let Some(task) = about.check.take() else { return };
                if task.cancel.cancelled() {
                    drop(checked);
                    about.set_outcome(updates::Outcome::text("Check canceled."), cx);
                    return;
                }
                let mut previous = None;
                if !checked.publish(|status, outcome| {
                    if let Some(status) = status {
                        let fresh = InstallGuidance::Ready(Arc::new(status));
                        previous = Some(std::mem::replace(&mut about.install, fresh));
                    }
                    about.set_outcome(outcome, cx);
                }) {
                    if let Some(previous) = previous {
                        about.install = previous;
                    }
                    about.set_outcome(updates::Outcome::expired(), cx);
                }
                if matches!(&about.install, InstallGuidance::Ready(status) if !status.can_check())
                    && about.update_focus.is_focused(window)
                {
                    about.focus.focus(window, cx);
                }
            });
        });
        self.expiry = None;
        self.outcome = None;
        self.check = Some(CheckTask { cancel, _task: task });
        cx.notify();
    }

    fn set_outcome(&mut self, outcome: updates::Outcome, cx: &mut Context<Self>) {
        self.expiry = outcome.expires_at().map(|deadline| {
            let timer = cx.background_executor().timer(deadline.saturating_duration_since(Instant::now()));
            cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |about, cx| {
                    about.outcome = Some(updates::Outcome::expired());
                    cx.notify();
                });
            })
        });
        self.outcome = Some(outcome);
        cx.notify();
    }

    fn cancel_check(&mut self, cx: &mut Context<Self>) {
        if let Some(check) = &self.check {
            check.cancel.cancel();
            cx.notify();
        }
    }

    pub(crate) fn apply_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            cx.notify();
        }
    }

    fn copy(&mut self, which: Copied, cx: &mut Context<Self>) {
        let text = match which {
            Copied::Version => self.report.version_info(),
            Copied::Debug => self.report.debug_info(),
        };
        write_explicit_clipboard(text, cx);
        self.copied = Some((which, Instant::now()));
        // The confirmation goes on its own; no frame is needed in between.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            let _ = this.update(cx, |about, cx| {
                about.copied = None;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Esc and Ctrl+W close About, as they do on the Mac.
    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, m) = (&ev.keystroke.key, ev.keystroke.modifiers);
        let escape = key == "escape" && m == Modifiers::default();
        let close = m.control && !m.alt && !m.shift && !m.platform && key.eq_ignore_ascii_case("w");
        if escape || close {
            window.remove_window();
            cx.stop_propagation();
        } else if crate::a11y::dialog_tab(ev, &self.focus, window, cx) {
            cx.notify();
        }
    }

    fn render_close(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("about-close")
            .flex()
            .items_center()
            .justify_center()
            .size(px(24.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(|d| d.bg(kit::control_hover(theme)))
            .on_click(cx.listener(|_, _, window, _| window.remove_window()))
            .child(icon(IconName::X).text_color(color(theme.muted)))
            .into_any_element()
    }

    fn render_install(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let text = match &self.install {
            InstallGuidance::Reading => "Checking how this copy was installed…",
            InstallGuidance::Unavailable => {
                "Rex could not identify this copy. Update it the same way you installed it."
            }
            InstallGuidance::Ready(status) => status.guidance(),
        };
        let mut details = div().flex().flex_col().gap(px(4.0)).child(text.to_owned());
        if let InstallGuidance::Ready(status) = &self.install {
            details = details.child(format!("Install method: {}", status.install_method()));
            if let Some(version) = status.selected_version() {
                details = details.child(format!("Selected release: {version}"));
            }
            if status.path_shadowed() {
                details = details.child("Your shell finds a different copy of Rex first.");
            }
            for command in status.commands() {
                details = details.child(div().font_family("monospace").child(command));
            }
        }
        div()
            .w_full()
            .mt(px(10.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .text_center()
            .text_size(px(12.0))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("How to update"))
            .child(details.text_color(color(theme.muted)))
            .children(self.render_check(theme, cx))
    }

    fn render_check(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let InstallGuidance::Ready(status) = &self.install else { return None };
        let running = self.check.is_some();
        let canceling = self.check.as_ref().is_some_and(|task| task.cancel.cancelled());
        let message = if canceling {
            "Canceling check…".into()
        } else if running {
            "Checking for updates…".into()
        } else {
            self.outcome.as_ref().map(|outcome| outcome.message(status)).unwrap_or_default()
        };
        let accent = color(theme.accent);
        let button_focus = color(theme.text);
        let controls = status.can_check().then(|| {
            div()
                .flex()
                .justify_center()
                .gap(px(6.0))
                .child(
                    kit::dialog_button(
                        "about-check-updates",
                        "Check for updates",
                        ButtonStyle::Primary,
                        !running,
                        theme,
                        cx.listener(|about, _, window, cx| about.check_updates(window, cx)),
                    )
                    .map_element(|d| {
                        d.when(!running, |d| d.track_focus(&self.update_focus.clone().tab_stop(true)))
                            .focus_visible(move |d| d.border_color(button_focus))
                    }),
                )
                .children(running.then(|| {
                    kit::dialog_button(
                        "about-cancel-check",
                        "Cancel check",
                        ButtonStyle::Neutral,
                        !canceling,
                        theme,
                        cx.listener(|about, _, _, cx| about.cancel_check(cx)),
                    )
                    // Keep one dispatch target as the enabled action moves between buttons.
                    .map_element(|d| {
                        d.track_focus(&self.update_focus.clone().tab_stop(!canceling))
                            .focus_visible(move |d| d.border_color(accent))
                    })
                }))
        });
        (controls.is_some() || !message.is_empty()).then(|| {
            div().flex().flex_col().gap(px(5.0)).mt(px(4.0)).children(controls).child(
                div()
                    .id("about-update-status")
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .a11y_synthetic_children(|tree| tree.parent_node().set_live(accesskit::Live::Polite))
                    .child(message),
            )
        })
    }

    fn render_changelog(&self, theme: &Theme) -> AnyElement {
        div()
            .id("about-changelog")
            .role(Role::Link)
            .aria_label(CHANGELOG_LABEL)
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(12.5))
            .text_color(color(theme.accent))
            .cursor_pointer()
            .hover(|d| d.text_color(color(theme.text)))
            .on_click(|_, _, cx| {
                links::open(CHANGELOG_URL, cx);
            })
            .child(CHANGELOG_LABEL)
            .child(sized(IconName::ArrowUpRight, 12.0).text_color(color(theme.accent)))
            .into_any_element()
    }
}

impl Render for AboutWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = EditorThemePreview::get(cx).unwrap_or(&self.theme).clone();
        let decorations = window.window_decorations();
        let insets = client_frame_insets(decorations);
        let radii = frame_corner_radii(decorations);

        let version = format!("rex-gui {}", self.report.app_version_info());
        let server = format!("Rex Server {}", self.report.server_info());

        let line = |text: String| div().text_size(px(12.0)).text_color(color(theme.muted)).child(text);
        let copied = self.copied.map(|(which, _)| {
            div()
                .mt(px(8.0))
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_size(px(11.5))
                .text_color(color(theme.muted))
                .child(compact(IconName::Check).text_color(color(theme.ok)))
                .child(match which {
                    Copied::Version => "Copied version info",
                    Copied::Debug => "Copied debug info",
                })
                .into_any_element()
        });

        let content = div()
            .id("about-window")
            .key_context("RexAbout")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::on_key_down))
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_br(radii.bottom_right)
            .rounded_bl(radii.bottom_left)
            .size_full()
            .flex()
            .flex_col()
            .bg(color(theme.chrome))
            .text_color(color(theme.text))
            .font_family(".SystemUIFont")
            .text_size(px(13.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .h(px(32.0))
                    .px(px(8.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(self.render_close(&theme, cx)),
            )
            .child(
                div()
                    .id("about-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(24.0))
                    .pt(px(22.0))
                    .pb(px(20.0))
                    .child(img(APP_LOGO).size(px(96.0)))
                    .child(div().mt(px(12.0)).text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).child("Rex"))
                    .child(line(version))
                    .child(line(server))
                    .child(self.render_install(&theme, cx))
                    .child(div().mt(px(4.0)).child(self.render_changelog(&theme)))
                    .child(
                        div()
                            .mt(px(10.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(kit::button(
                                "about-copy-version",
                                "Copy Version Info",
                                ButtonStyle::Neutral,
                                true,
                                &theme,
                                cx.listener(|about, _, _, cx| about.copy(Copied::Version, cx)),
                            ))
                            .child(kit::button(
                                "about-copy-debug",
                                "Copy Debug Info",
                                ButtonStyle::Neutral,
                                true,
                                &theme,
                                cx.listener(|about, _, _, cx| about.copy(Copied::Debug, cx)),
                            )),
                    )
                    .children(copied),
            );

        window_frame(content, &theme, decorations, insets, window)
    }
}

/// Bring the same About window forward from any local entry point.
pub(crate) fn open_or_raise(report: Report, theme: Theme, cx: &mut App) -> anyhow::Result<()> {
    let open: Vec<WindowHandle<AboutWindow>> =
        cx.windows().into_iter().filter_map(|window| window.downcast()).collect();
    if show(open.len()) == Show::Raise {
        for handle in open {
            if handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
                return Ok(());
            }
        }
    }
    open_window(report, theme, cx).map(|_| ())
}

fn open_window(report: Report, theme: Theme, cx: &mut App) -> anyhow::Result<WindowHandle<AboutWindow>> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx))),
        window_min_size: Some(size(px(WIDTH), px(HEIGHT))),
        is_resizable: false,
        app_id: Some("io.github.zzwong.RexOx".into()),
        icon: crate::icons::window_icon(cx.compositor_name()),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        ..gpui_kit::component::TitleBar::window_options()
    };
    let handle = cx.open_window(options, |window, cx| {
        window.set_window_title("About Rex");
        cx.new(|cx| AboutWindow::new(report, theme, window, cx))
    })?;
    cx.activate(true);
    // The window that opens takes the keys, so Esc closes it without a click.
    let _ = handle.update(cx, |_, window, _| window.activate_window());
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Command, with_pending_clipboard_read};

    #[::core::prelude::v1::test]
    fn clipboard_about_version_info_wins_over_a_terminal_copy() {
        with_pending_clipboard_read(
            module_path!(),
            "clipboard_about_version_info_wins_over_a_terminal_copy",
            |source, cx| {
                source.update(cx, |ws, window, cx| ws.command_in(Command::About, window, cx)).unwrap();
                let about = cx.active_window().unwrap().downcast::<AboutWindow>().unwrap();
                about
                    .update(cx, |about, _, cx| {
                        let expected = about.report.version_info();
                        about.copy(Copied::Version, cx);
                        Some(expected)
                    })
                    .unwrap()
            },
        );
    }

    #[::core::prelude::v1::test]
    fn keyboard_can_cancel_or_close_about_while_check_is_held() {
        let mut app = TestAppContext::single();
        let handle = app.add_window(|window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about.install = InstallGuidance::Ready(Arc::new(updates::fixture_status()));
            about
        });
        let press = |app: &mut TestAppContext, key| {
            app.update_window(handle.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let keystroke = Keystroke::parse(key).unwrap();
                window.dispatch_keystroke(keystroke.clone(), cx);
                if key == "enter" {
                    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                }
            })
            .unwrap();
        };
        // Keep scheduled work parked while exercising the in-flight dispatch tree.
        press(&mut app, "tab");
        press(&mut app, "enter");
        let flag = handle.update(&mut app, |about, _, _| about.check.as_ref().unwrap().cancel.flag()).unwrap();
        press(&mut app, "tab");
        press(&mut app, "shift-tab");
        press(&mut app, "enter");
        assert!(flag.load(std::sync::atomic::Ordering::Relaxed), "Enter reaches Cancel check");
        press(&mut app, "escape");
        assert!(app.windows().is_empty(), "Escape closes About Rex");
    }

    #[::core::prelude::v1::test]
    fn idle_about_drops_the_offer_at_its_deadline() {
        let mut app = TestAppContext::single();
        let handle = app.add_window(|window, cx| {
            AboutWindow::new(
                crate::diagnostics::from_parts(|_| None, None, None, "", false, true),
                Theme::kiln(),
                window,
                cx,
            )
        });
        app.run_until_parked();
        let lifetime = Duration::from_secs(2);
        handle
            .update(&mut app, |about, _, cx| {
                let status = Arc::new(updates::fixture_status());
                about.install = InstallGuidance::Ready(status.clone());
                about.set_outcome(updates::fixture_offer(status, lifetime), cx);
            })
            .unwrap();
        app.run_until_parked();
        app.background_executor.advance_clock(lifetime);
        app.run_until_parked();
        handle.update(&mut app, |about, _, _| {
            assert!(matches!(about.outcome.as_ref(), Some(updates::Outcome::Message(message)) if message.contains("expired")));
        }).unwrap();
    }

    /// A second About would only repeat the first, so invoking it again
    /// brings the open window forward.
    #[::core::prelude::v1::test]
    fn one_about_window_at_a_time() {
        assert_eq!(show(0), Show::Open);
        assert_eq!(show(1), Show::Raise);
        // Two can only come from a stray window the app didn't open; the
        // first one is still the one to bring forward.
        assert_eq!(show(2), Show::Raise);
    }
}
