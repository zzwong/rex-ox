//! The About Rex window: versions, local update guidance and the project changelog.

use std::time::{Duration, Instant};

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
    install: InstallGuidance,
    _install_task: Task<()>,
}

enum InstallGuidance {
    Reading,
    Unavailable,
    Ready(Box<updates::Status>),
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
                    status.map_or(InstallGuidance::Unavailable, |status| InstallGuidance::Ready(Box::new(status)));
                cx.notify();
            });
        });
        Self {
            report,
            theme,
            _editor_theme_sub: editor_theme_sub,
            copied: None,
            focus,
            install: InstallGuidance::Reading,
            _install_task: task,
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

    fn render_install(&self, theme: &Theme) -> impl IntoElement {
        let text = match &self.install {
            InstallGuidance::Reading => "Checking how this copy was installed…",
            InstallGuidance::Unavailable => {
                "Rex could not identify this copy. Update it the same way you installed it."
            }
            InstallGuidance::Ready(status) => status.guidance(),
        };
        let mut details = div().flex().flex_col().gap(px(4.0)).child(text.to_owned());
        if let InstallGuidance::Ready(status) = &self.install {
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
                    .child(self.render_install(&theme))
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

/// Opens About, or brings the open one forward: the caller checks
/// [`show`] against the About windows the app has.
pub fn open(report: Report, theme: Theme, cx: &mut App) -> anyhow::Result<WindowHandle<AboutWindow>> {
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
