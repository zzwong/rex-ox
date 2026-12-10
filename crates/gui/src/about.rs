//! The About Rex Ox window: versions, manual update checks and the project changelog.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

use crate::{
    ABOUT_REX_OX, DESKTOP_APP_ID, DESKTOP_APP_NAME, RESTART_REX_OX,
    chrome::{client_frame_insets, frame_corner_radii, frame_resize_clearance, window_frame},
    diagnostics::Report,
    icons::{APP_LOGO, IconName, compact, icon, sized},
    links, scrollbars,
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

/// What invoking About Rex Ox does.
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
    scroll: ScrollHandle,
    update_focus: FocusHandle,
    restart_cancel_focus: FocusHandle,
    restart_confirm_focus: FocusHandle,
    install: InstallGuidance,
    _install_task: Task<()>,
    check: Option<CheckTask>,
    outcome: Option<updates::Outcome>,
    expiry: Option<Task<()>>,
    mutation: Option<Task<()>>,
    cancel_install: Option<updates::apply::CancelInstall>,
    /// The version being installed and the helper's latest progress record.
    install_progress: Option<(String, Option<updates::progress::Progress>)>,
    _progress_task: Option<Task<()>>,
    mutation_message: &'static str,
    refresh_required: bool,
    confirm_restart: bool,
    manual_restart: bool,
}

type MutationDelivery = Box<dyn FnOnce(updates::apply::Result) + Send>;

/// Runs one install or selection on its own thread. An install waits on the
/// helper for as long as its download makes progress, which must not hold
/// one of GPUI's few background executor threads.
fn spawn_writer(
    run: impl FnOnce(MutationDelivery) + Send + 'static,
) -> std::io::Result<futures::channel::oneshot::Receiver<updates::apply::Result>> {
    #[cfg(test)]
    if REFUSE_WRITER.get() {
        return Err(std::io::ErrorKind::OutOfMemory.into());
    }
    let (send, receive) = futures::channel::oneshot::channel();
    std::thread::Builder::new().name("rex-update-writer".into()).spawn(move || {
        run(Box::new(move |result| {
            let _ = send.send(result);
        }));
    })?;
    Ok(receive)
}

#[cfg(test)]
thread_local! {
    static REFUSE_WRITER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Shown while a download runs, because closing About cancels it.
const CLOSING_CANCELS: &str = "Closing this window cancels the download.";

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
            scroll: ScrollHandle::new(),
            update_focus: cx.focus_handle(),
            restart_cancel_focus: cx.focus_handle(),
            restart_confirm_focus: cx.focus_handle(),
            install: InstallGuidance::Reading,
            _install_task: task,
            check: None,
            outcome: None,
            expiry: None,
            mutation: None,
            cancel_install: None,
            install_progress: None,
            _progress_task: None,
            mutation_message: "",
            refresh_required: false,
            confirm_restart: false,
            manual_restart: false,
        }
    }

    fn check_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(status) = &self.install else { return };
        if self.check.is_some() || self.mutation.is_some() || self.refresh_required || !status.can_check() {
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
        self.mutation_message = "";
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

    fn install_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(status) = &self.install else { return };
        if self.check.is_some() || self.mutation.is_some() || self.refresh_required {
            return;
        }
        let Some(updates::Outcome::Available(offer)) = self.outcome.take() else { return };
        let Some(version) = offer.version(status, Instant::now()).map(str::to_owned) else {
            self.set_outcome(updates::Outcome::expired(), cx);
            return;
        };
        self.expiry = None;
        let Ok(cancel) = updates::apply::CancelInstall::new() else {
            self.mutation_message = "Couldn't start the install. Check again and try again.";
            cx.notify();
            return;
        };
        self.cancel_install = Some(cancel.clone());
        // The helper thread only queues records; this task applies them between frames.
        let (progress, mut records) = futures::channel::mpsc::unbounded();
        self.install_progress = Some((version, None));
        self._progress_task = Some(cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(record) = records.next().await {
                let updated = this.update(cx, |about, cx| {
                    if let Some((_, latest)) = &mut about.install_progress {
                        *latest = Some(record);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    return;
                }
            }
        }));
        self.run_mutation("Installing update…", "Couldn't start the install.", window, cx, move |deliver| {
            updates::apply::apply(offer, cancel, move |record| drop(progress.unbounded_send(record)), deliver)
        });
    }

    /// The download line while the helper reports a known size.
    fn install_progress_message(&self) -> Option<String> {
        if self.cancel_install.as_ref()?.canceled() {
            return None;
        }
        let (version, Some(progress)) = self.install_progress.as_ref()? else { return None };
        let (done, total) = progress.download_megabytes()?;
        Some(format!("Downloading version {version}… {done} of {total} MB"))
    }

    /// The download is running and closing About would cancel it.
    fn downloading(&self) -> bool {
        self.cancel_install.as_ref().is_some_and(|cancel| !cancel.canceled())
            && matches!(&self.install_progress, Some((_, Some(progress))) if progress.phase == updates::progress::Phase::Downloading)
    }

    fn select_release(&mut self, selection: updates::apply::Select, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(status) = &self.install else { return };
        if self.mutation.is_some() || self.refresh_required {
            return;
        }
        let expected = status.clone();
        self.run_mutation(
            "Changing the installed version…",
            "Couldn't change the installed version.",
            window,
            cx,
            move |deliver| {
                updates::apply::select(expected, selection, deliver);
            },
        );
    }

    fn run_mutation(
        &mut self,
        message: &'static str,
        unstarted: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(MutationDelivery) + Send + 'static,
    ) {
        let Ok(receive) = spawn_writer(run) else {
            // Nothing ran, so the install is as the last status showed it.
            self.cancel_install = None;
            self.install_progress = None;
            self._progress_task = None;
            self.mutation_message = unstarted;
            cx.notify();
            return;
        };
        self.mutation_message = message;
        self.mutation = Some(cx.spawn_in(window, async move |this, cx| {
            // A writer that panicked may already have changed the install.
            let result = receive.await.unwrap_or_else(|_| updates::apply::Result::lost());
            let _ = this.update_in(cx, |about, window, cx| {
                about.mutation = None;
                about.cancel_install = None;
                about.install_progress = None;
                about._progress_task = None;
                let mut previous = None;
                if !result.publish(|result| {
                    about.mutation_message = result.message;
                    about.refresh_required = result.refresh_required;
                    if let Some(status) = result.status {
                        previous =
                            Some(std::mem::replace(&mut about.install, InstallGuidance::Ready(Arc::new(status))));
                    }
                }) {
                    if let Some(previous) = previous {
                        about.install = previous;
                    }
                    let lost = updates::apply::Result::lost();
                    about.mutation_message = lost.message;
                    about.refresh_required = lost.refresh_required;
                }
                about.focus.focus(window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn restart_rex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(status) = &self.install else { return };
        if self.confirm_restart
            || self.mutation.is_some()
            || self.refresh_required
            || self.manual_restart
            || !status.needs_restart()
        {
            return;
        }
        self.confirm_restart = true;
        self.restart_cancel_focus.focus(window, cx);
        cx.notify();
    }

    fn cancel_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_restart = false;
        self.update_focus.focus(window, cx);
        cx.notify();
    }

    fn restart_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(status) = &self.install else { return };
        if !self.confirm_restart || self.mutation.is_some() {
            return;
        }
        self.confirm_restart = false;
        self.mutation_message = "Checking the installed version…";
        self.focus.focus(window, cx);
        let status = status.clone();
        self.mutation = Some(cx.spawn_in(window, async move |this, cx| {
            let (status, eligible) = cx
                .background_executor()
                .spawn(async move {
                    let eligible = updates::restart::preflight(&status);
                    (status, eligible)
                })
                .await;
            let _ = this.update_in(cx, |about, _, cx| {
                use updates::restart::Eligibility;
                about.mutation = None;
                about.mutation_message = match eligible {
                    Eligibility::Ready(prepared) => updates::restart::start(&status, prepared, cx).err().unwrap_or(""),
                    Eligibility::Manual => {
                        about.manual_restart = true;
                        "This version cannot restart automatically. Close Rex Ox and reopen it from your launcher. Older versions appear as Rex."
                    }
                    Eligibility::Changed => {
                        about.refresh_required = true;
                        "Couldn't verify the installed version. Reopen About Rex Ox to check which version is installed."
                    }
                };
                cx.notify();
            });
        }));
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
        if escape && self.confirm_restart {
            self.cancel_restart(window, cx);
            cx.stop_propagation();
        } else if escape || close {
            // A stray key must not throw away a long download. The title bar's
            // close button stays the explicit way out.
            if self.cancel_install.is_none() {
                window.remove_window();
            }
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
            InstallGuidance::Unavailable => "Couldn't identify this copy. Update it the same way you installed it.",
            InstallGuidance::Ready(status) if status.needs_restart() && status.can_roll_back() => "",
            InstallGuidance::Ready(status) => status.guidance(),
        };
        let mut details = div().flex().flex_col().gap(px(4.0)).children((!text.is_empty()).then(|| text.to_owned()));
        if let InstallGuidance::Ready(status) = &self.install {
            details = details.child(format!("Install method: {}", status.install_method()));
            if status.path_shadowed() {
                details = details.child("Your shell finds a different copy of rex-gui first.");
            }
        }
        let commands = match &self.install {
            InstallGuidance::Ready(status) => status.commands().collect::<Vec<_>>(),
            _ => Vec::new(),
        };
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
            .children(self.render_mutation(theme, cx))
            .children(
                commands
                    .into_iter()
                    .map(|command| div().font_family("monospace").text_color(color(theme.muted)).child(command)),
            )
    }

    fn render_mutation(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let InstallGuidance::Ready(status) = &self.install else { return None };
        let restart = status.needs_restart() && !self.refresh_required && !self.manual_restart;
        let blocked = restart.then(|| updates::restart::blocked(cx)).flatten();
        let message = if let Some(progress) = self.install_progress_message() {
            progress
        } else if !self.mutation_message.is_empty() {
            self.mutation_message.to_owned()
        } else if let Some(version) = status.selected_version().filter(|_| restart) {
            format!("Version {version} is installed. {RESTART_REX_OX} to use it. Your sessions keep running.")
        } else if status.can_keep() && !self.refresh_required {
            "Reopen rex-tui yourself and try both clients before keeping this version.".into()
        } else {
            String::new()
        };
        let mut controls = div().flex().justify_center().gap(px(6.0));
        if let Some(cancel) = &self.cancel_install {
            controls = controls.child(
                kit::dialog_button(
                    "about-cancel-install",
                    "Cancel install",
                    ButtonStyle::Neutral,
                    !cancel.canceled(),
                    theme,
                    cx.listener(|about, _, _, cx| {
                        if let Some(cancel) = &about.cancel_install {
                            cancel.cancel();
                            about.mutation_message = "Waiting for the install to stop or finish…";
                            cx.notify();
                        }
                    }),
                )
                .map_element(|d| {
                    d.track_focus(&self.update_focus.clone().tab_stop(!cancel.canceled()))
                        .focus_visible(|d| d.border_color(color(theme.text)))
                }),
            );
        } else if restart && self.confirm_restart {
            let enabled = blocked.is_none() && self.mutation.is_none();
            controls = controls
                .child(
                    kit::dialog_button(
                        "about-restart-cancel",
                        "Cancel",
                        ButtonStyle::Neutral,
                        true,
                        theme,
                        cx.listener(|about, _, window, cx| about.cancel_restart(window, cx)),
                    )
                    .map_element(|d| {
                        d.debug_selector(|| "about-restart-cancel".into())
                            .track_focus(&self.restart_cancel_focus.clone().tab_stop(true))
                            .focus_visible(|d| d.border_color(color(theme.text)))
                    }),
                )
                .child(
                    kit::dialog_button(
                        "about-restart-confirm",
                        "Restart now",
                        ButtonStyle::Primary,
                        enabled,
                        theme,
                        cx.listener(|about, _, window, cx| about.restart_now(window, cx)),
                    )
                    .map_element(|d| {
                        d.debug_selector(|| "about-restart-confirm".into())
                            .track_focus(&self.restart_confirm_focus.clone().tab_stop(enabled))
                            .focus_visible(|d| d.border_color(color(theme.text)))
                    }),
                );
        } else if restart {
            let enabled = blocked.is_none() && self.mutation.is_none();
            controls = controls
                .child(
                    kit::dialog_button(
                        "about-restart",
                        RESTART_REX_OX,
                        ButtonStyle::Primary,
                        enabled,
                        theme,
                        cx.listener(|about, _, window, cx| about.restart_rex(window, cx)),
                    )
                    .map_element(|d| {
                        d.debug_selector(|| "about-restart".into())
                            .track_focus(&self.update_focus.clone().tab_stop(enabled))
                            .focus_visible(|d| d.border_color(color(theme.text)))
                    }),
                )
                .child(kit::dialog_button(
                    "about-restart-later",
                    "Later",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(|_, _, window, _| window.remove_window()),
                ));
        } else if status.can_keep() && !self.refresh_required {
            controls = controls.child(kit::dialog_button(
                "about-keep-version",
                "Keep this version",
                ButtonStyle::Primary,
                self.mutation.is_none(),
                theme,
                cx.listener(|about, _, window, cx| {
                    about.select_release(updates::apply::Select::Keep, window, cx);
                }),
            ));
            if status.can_roll_back() {
                controls = controls.child(kit::dialog_button(
                    "about-previous-version",
                    "Use previous version",
                    ButtonStyle::Neutral,
                    self.mutation.is_none(),
                    theme,
                    cx.listener(|about, _, window, cx| {
                        about.select_release(updates::apply::Select::Previous, window, cx);
                    }),
                ));
            }
        }
        (!message.is_empty() || restart).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .id("about-update-write-status")
                        .role(Role::Status)
                        .aria_label(message.clone())
                        .a11y_synthetic_children(|tree| tree.parent_node().set_live(accesskit::Live::Polite))
                        .child(message),
                )
                .children(
                    self.downloading()
                        .then(|| div().debug_selector(|| "about-closing-cancels".into()).child(CLOSING_CANCELS)),
                )
                .children(blocked.map(|reason| div().child(reason)))
                .children(self.confirm_restart.then(|| {
                    // Keep both confirmation buttons below the opener's hit area.
                    div()
                        .min_h(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child("Restart now? Your running rex-tui stays open.")
                }))
                .child(controls)
        })
    }

    fn render_check(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let InstallGuidance::Ready(status) = &self.install else { return None };
        if self.mutation.is_some() || self.refresh_required {
            return None;
        }
        let offered = matches!(&self.outcome, Some(updates::Outcome::Available(offer)) if offer.version(status, Instant::now()).is_some());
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
                        if offered { "Check again" } else { "Check for updates" },
                        if offered { ButtonStyle::Neutral } else { ButtonStyle::Primary },
                        !running,
                        theme,
                        cx.listener(|about, _, window, cx| about.check_updates(window, cx)),
                    )
                    .map_element(|d| {
                        d.when(!running && !offered, |d| d.track_focus(&self.update_focus.clone().tab_stop(true)))
                            .focus_visible(move |d| d.border_color(button_focus))
                    }),
                )
                .children(offered.then(|| {
                    kit::dialog_button(
                        "about-install-update",
                        "Install update",
                        ButtonStyle::Primary,
                        true,
                        theme,
                        cx.listener(|about, _, window, cx| about.install_update(window, cx)),
                    )
                    .map_element(|d| {
                        d.track_focus(&self.update_focus.clone().tab_stop(true))
                            .focus_visible(move |d| d.border_color(button_focus))
                    })
                }))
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

impl Drop for AboutWindow {
    /// A closed About cannot show the outcome, so stop a download it started.
    /// The helper ignores this once it has written the switch to its journal.
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel_install {
            cancel.cancel();
        }
    }
}

impl Render for AboutWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = EditorThemePreview::get(cx).unwrap_or(&self.theme).clone();
        let decorations = window.window_decorations();
        let insets = client_frame_insets(decorations);
        let radii = frame_corner_radii(decorations);
        let Edges { right: resize_right, bottom: resize_bottom, .. } = frame_resize_clearance(decorations);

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
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("about-content")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .mr(resize_right)
                            .mb(resize_bottom)
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.0))
                            .pl(px(24.0))
                            .pr(px(24.0) - resize_right)
                            .pt(px(22.0))
                            .pb(px(20.0) - resize_bottom)
                            .child(img(APP_LOGO).size(px(96.0)).flex_shrink_0())
                            .child(
                                div()
                                    .mt(px(12.0))
                                    .text_size(px(17.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(DESKTOP_APP_NAME),
                            )
                            .child(line(version))
                            .child(line(server))
                            .child(
                                div()
                                    .w_full()
                                    .whitespace_normal()
                                    .text_center()
                                    .text_size(px(12.0))
                                    .text_color(color(theme.muted))
                                    .child(
                                        "Unofficial client for Rex. Not affiliated with or endorsed by Superlogical.",
                                    ),
                            )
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
                    )
                    .child(scrollbars::vertical(&self.scroll, &theme)),
            );

        window_frame(crate::bounds::frames(content), &theme, decorations, insets, window)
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
        app_id: Some(DESKTOP_APP_ID.into()),
        icon: crate::icons::window_icon(cx.compositor_name()),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        ..gpui_kit::component::TitleBar::window_options()
    };
    let handle = cx.open_window_sync(options, |window, cx| {
        window.set_window_title(ABOUT_REX_OX);
        cx.new(|cx| AboutWindow::new(report, theme, window, cx))
    })?;
    cx.activate(true);
    // The window that opens takes the keys, so Esc closes it without a click.
    let _ = handle.update(cx, |_, window, _| window.activate_window());
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use futures::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::{net::TcpListener, runtime::Runtime, sync::mpsc};
    use tokio_tungstenite::tungstenite::Message;

    use super::*;
    use crate::workspace::{Command, Link, tests as peer_fixture, with_pending_clipboard_read};

    async fn serve_workspace(listener: TcpListener, input: mpsc::UnboundedSender<String>) {
        let mut peer = peer_fixture::accept_test_peer(&listener, false).await;
        while let Some(Ok(frame)) = peer.next().await {
            let Message::Text(text) = frame else { continue };
            let rpc: Value = serde_json::from_str(&text).unwrap();
            let payload = match rpc["method"].as_str().unwrap() {
                "session.bootstrap" => {
                    json!({"attach_all":{"sessions":[{"session_id":"fixture","label":"Lab Alpha"}]}})
                }
                "session.attach" => {
                    assert_eq!(rpc["payload"]["session_id"], "fixture");
                    let view = peer_fixture::focused_pane_view("com.superlogical.terminal.shell");
                    json!({"view":view})
                }
                "client.key" => {
                    let payload = &rpc["payload"];
                    assert_eq!(payload["session_id"], "fixture");
                    assert!(payload.get("block_id").is_none(), "typing follows the peer's focused terminal");
                    if payload["key"]["action"] == "press" {
                        input.send(payload["key"]["text"].as_str().unwrap().into()).unwrap();
                    }
                    json!({})
                }
                _ => json!({}),
            };
            let reply = json!({"type":"response", "id":rpc["id"], "seq":2, "payload":payload});
            peer.send(Message::text(reply.to_string())).await.unwrap();
        }
    }

    fn drive(app: &mut TestApp, rt: &Runtime) {
        // Control replies reach Tokio first. The workspace applies them on GPUI.
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(2)).await });
        app.run_until_parked();
    }

    fn drive_until(app: &mut TestApp, rt: &Runtime, mut reached: impl FnMut(&mut TestApp) -> bool, step: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            drive(app, rt);
            if reached(app) {
                return;
            }
            assert!(Instant::now() < deadline, "workspace did not finish {step}");
        }
    }

    fn press(window: &mut Window, cx: &mut App, key: &'static str) {
        window.draw(cx).clear(cx);
        let keystroke = Keystroke::parse(key).unwrap();
        window.dispatch_keystroke(keystroke.clone(), cx);
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    }

    #[::core::prelude::v1::test]
    fn only_the_explicit_about_action_requests_release_metadata() {
        use crate::{activation::Publication, settings_window::SettingsWindow, workspace};

        if !workspace::tests::test_workspace_child(
            module_path!(),
            "only_the_explicit_about_action_requests_release_metadata",
            |_, _| {},
        ) {
            return;
        }
        let mut feed = updates::test_feed::Recorder::start();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let (input, mut received) = mpsc::unbounded_channel();
        let peer = rt.spawn(serve_workspace(listener, input));
        let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
        let mut app = TestApp::with_text_system_and_assets(platform.text_system(), Arc::new(crate::icons::AppIcons));
        let owner = app.update(|cx| {
            gpui_kit::init(cx);
            workspace::bind_keys(cx);
            workspace::open_workspace(
                rt.handle().clone(),
                server.clone(),
                server,
                workspace::Opening::Pick(None),
                false,
                Publication::BestEffort,
                cx,
            )
            .unwrap();
            workspace::workspace_windows(cx)[0]
        });
        assert_eq!(app.windows().len(), 1);
        feed.assert_idle("opening the workspace before attachment");
        drive_until(
            &mut app,
            &rt,
            |app| app.update(|cx| matches!(owner.read(cx).unwrap().status(), Link::Up)),
            "startup attachment",
        );
        feed.assert_idle("connected startup");
        let day = Duration::from_secs(24 * 60 * 60);
        app.advance_clock(day);
        drive(&mut app, &rt);
        feed.assert_idle("startup and periodic timers");

        app.update(|cx| {
            owner
                .update(cx, |ws, window, _| {
                    window.activate_window();
                    assert_eq!(ws.focused_block().as_deref(), Some("b1"));
                })
                .unwrap();
        });
        for letter in ["r", "e", "x"] {
            app.update(|cx| cx.update_window(owner.into(), |_, window, cx| press(window, cx, letter)).unwrap());
        }
        let mut typed = Vec::new();
        drive_until(
            &mut app,
            &rt,
            |_| {
                assert!(!peer.is_finished(), "the fake peer stopped");
                while let Ok(text) = received.try_recv() {
                    typed.push(text);
                }
                typed.len() >= 3
            },
            "sending terminal input",
        );
        assert_eq!(typed, ["r", "e", "x"]);
        feed.assert_idle("typing into the connected workspace terminal");

        let command = |app: &mut TestApp, command| {
            app.update(|cx| owner.update(cx, |ws, window, cx| ws.command_in(command, window, cx)).unwrap());
        };
        command(&mut app, Command::OpenSettings);
        drive(&mut app, &rt);
        let settings = app.windows().into_iter().find_map(|window| window.downcast::<SettingsWindow>()).unwrap();
        feed.assert_idle("opening Settings");
        assert!(!app.windows().iter().any(|window| window.downcast::<AboutWindow>().is_some()));
        app.update(|cx| {
            cx.update_window(settings.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            settings
                .update(cx, |view, window, cx| {
                    let button = view.rendered_control_focus("general-updates").expect("Updates in General");
                    button.focus(window, cx);
                })
                .unwrap();
            cx.update_window(settings.into(), |_, window, cx| press(window, cx, "enter")).unwrap();
        });
        drive(&mut app, &rt);
        let about = app.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap();
        assert!(app.update(|cx| about.is_active(cx).unwrap()));
        app.update(|cx| {
            about
                .update(cx, |view, _, _| {
                    assert!(matches!(&view.install, InstallGuidance::Ready(status) if status.can_check()));
                })
                .unwrap()
        });
        feed.assert_idle("activating the About Rex Ox button in Settings");

        app.update(|cx| owner.update(cx, |_, window, _| window.activate_window()).unwrap());
        assert!(app.update(|cx| owner.is_active(cx).unwrap()));
        assert!(!app.update(|cx| about.is_active(cx).unwrap()));
        command(&mut app, Command::About);
        assert!(app.update(|cx| about.is_active(cx).unwrap()));
        assert_eq!(app.windows().iter().filter(|w| w.downcast::<AboutWindow>().is_some()).count(), 1);
        feed.assert_idle("deactivating and raising About Rex Ox");

        let key = |app: &mut TestApp, key| {
            app.update(|cx| cx.update_window(about.into(), |_, window, cx| press(window, cx, key)).unwrap());
        };
        key(&mut app, "tab");
        app.update(|cx| about.update(cx, |view, window, _| assert!(view.update_focus.is_focused(window))).unwrap());
        for letter in ["r", "e", "x"] {
            key(&mut app, letter);
        }
        feed.assert_idle("typing with Check for updates focused");
        app.advance_clock(day);
        drive(&mut app, &rt);
        feed.assert_idle("idle eligible About Rex Ox timers");

        let cancel = app.update(|cx| {
            about
                .update(cx, |view, window, cx| {
                    // Model a check still awaiting its reply without adding a feed request.
                    let cancel = updates::Cancellation::default();
                    let flag = cancel.flag();
                    view.check = Some(CheckTask { cancel, _task: Task::ready(()) });
                    view.check_updates(window, cx);
                    flag
                })
                .unwrap()
        });
        feed.assert_idle("dispatch during an in-flight check");
        assert!(!cancel.load(std::sync::atomic::Ordering::Relaxed));
        app.update(|cx| {
            about
                .update(cx, |view, _, cx| {
                    view.check = None;
                    cx.notify();
                })
                .unwrap()
        });

        key(&mut app, "enter");
        assert_eq!(
            feed.requests(),
            [
                ["GET", "api.github.com", "/repos/zzwong/rex-ox/releases/latest"],
                [
                    "GET",
                    "github.com",
                    "/zzwong/rex-ox/releases/download/v1.2.5/rex-ox-1.2.5-linux-x86_64.manifest-v1.json"
                ],
                [
                    "GET",
                    "github.com",
                    "/zzwong/rex-ox/releases/download/v1.2.5/rex-ox-1.2.5-linux-x86_64.manifest-v1.json.sigstore.json"
                ],
            ]
        );
        app.update(|cx| {
            about
                .update(cx, |view, _, cx| {
                    let InstallGuidance::Ready(status) = &view.install else { panic!("missing eligible install") };
                    assert_eq!(
                        view.outcome.as_ref().unwrap().message(status),
                        "Couldn't verify this release. Nothing was installed."
                    );
                    view.set_outcome(updates::fixture_offer(status.clone(), Duration::from_secs(2)), cx);
                })
                .unwrap()
        });
        app.advance_clock(Duration::from_secs(2));
        app.run_until_parked();
        feed.assert_idle("expiring an offer");
        app.update(|cx| {
            about
                .update(cx, |view, _, _| {
                    assert!(
                        matches!(&view.outcome, Some(updates::Outcome::Message(message)) if message.contains("expired"))
                    );
                })
                .unwrap()
        });
    }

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
        assert!(app.windows().is_empty(), "Escape closes About Rex Ox");
    }

    #[::core::prelude::v1::test]
    fn about_scrollbar_tracks_wheel_and_drag_and_hides_when_content_fits() {
        crate::workspace::tests::with_test_native_input_workspace(
            module_path!(),
            "about_scrollbar_tracks_wheel_and_drag_and_hides_when_content_fits",
            |_, cx| {
                let handle = cx.update(|_, cx| {
                    let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
                    open_window(report, Theme::kiln(), cx).unwrap()
                });
                cx.simulate_window_resize(handle.into(), size(px(WIDTH), px(HEIGHT)));
                cx.simulate_window_decorations_change(
                    handle.into(),
                    Decorations::Client { tiling: Default::default() },
                );
                let scroll = cx.update(|_, cx| {
                    handle
                        .update(cx, |about, _, cx| {
                            about._install_task = Task::ready(());
                            about.install = InstallGuidance::Ready(Arc::new(updates::fixture_restart_status()));
                            about.confirm_restart = true;
                            about.mutation_message = "Lab update needs verification before restart. Check the installed version and review the update instructions. Lab update needs verification before restart. Check the installed version and review the update instructions.";
                            cx.notify();
                            about.scroll.clone()
                        })
                        .unwrap()
                });
                let mut window = VisualTestContext::from_window(handle.into(), cx);
                let thumb = |window: &mut VisualTestContext| {
                    window.update(|window, cx| {
                        window.draw(cx).clear(cx);
                        window
                            .painted_quads()
                            .into_iter()
                            .find(|quad| {
                                quad.bounds.size.width == crate::scrollbar_style::WIDTH.scale(window.scale_factor())
                                    && quad.background.as_solid()
                                        == Some(crate::scrollbar_style::thumb_color(&Theme::kiln()))
                            })
                            .map(|quad| quad.bounds.center().map(|p| px(p.0 / window.scale_factor())))
                    })
                };
                assert!(thumb(&mut window).is_none(), "the bar hides at rest");
                let edge = point(scroll.bounds().right() - px(2.0), scroll.bounds().center().y);
                window.simulate_mouse_move(edge, None, Default::default());
                // Off the bar again it holds, in its resting colour.
                window.simulate_mouse_move(scroll.bounds().center(), None, Default::default());
                let top = thumb(&mut window).expect("overflowing About content needs a thumb");
                assert!(scroll.max_offset().y > px(0.0));
                window.simulate_event(ScrollEvent {
                    position: scroll.bounds().center(),
                    delta: ScrollDelta::Pixels(point(px(0.0), px(-30.0))),
                    ..Default::default()
                });
                assert!(thumb(&mut window).unwrap().y > top.y);
                let grab = thumb(&mut window).unwrap();
                window.simulate_mouse_down(grab, MouseButton::Left, Default::default());
                let to = grab + point(px(0.0), px(50.0));
                window.simulate_mouse_move(to, MouseButton::Left, Default::default());
                window.simulate_mouse_up(to, MouseButton::Left, Default::default());
                assert!(scroll.offset().y < px(-30.0), "the client frame must not consume thumb drags");
                cx.simulate_window_resize(handle.into(), size(px(WIDTH), px(1000.0)));
                assert!(thumb(&mut window).is_none());
                assert_eq!(scroll.max_offset().y, px(0.0));
            },
        );
    }

    #[::core::prelude::v1::test]
    fn about_window_uses_the_desktop_title() {
        let app = TestAppContext::single();
        let handle = app.update(|cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            open_window(report, Theme::kiln(), cx).unwrap()
        });
        let mut window = VisualTestContext::from_window(handle.into(), &app);
        assert_eq!(window.window_title().as_deref(), Some("About Rex Ox"));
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

    #[::core::prelude::v1::test]
    fn install_progress_shows_downloaded_megabytes_until_canceled() {
        use updates::progress::{Phase, Progress};
        let mut app = TestAppContext::single();
        let handle = app.add_window(|window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            AboutWindow::new(report, Theme::kiln(), window, cx)
        });
        handle
            .update(&mut app, |about, _, _| {
                let cancel = updates::apply::CancelInstall::new().unwrap();
                about.cancel_install = Some(cancel.clone());
                about.install_progress = Some(("1.2.5".into(), None));
                assert_eq!(about.install_progress_message(), None);
                let downloading = Progress { phase: Phase::Downloading, done: 2_600_000, total: Some(48_200_000) };
                about.install_progress = Some(("1.2.5".into(), Some(downloading)));
                assert_eq!(about.install_progress_message().as_deref(), Some("Downloading version 1.2.5… 3 of 48 MB"));
                for other in
                    [Progress { total: None, ..downloading }, Progress { phase: Phase::Verifying, ..downloading }]
                {
                    about.install_progress = Some(("1.2.5".into(), Some(other)));
                    assert_eq!(about.install_progress_message(), None);
                }
                about.install_progress = Some(("1.2.5".into(), Some(downloading)));
                cancel.cancel();
                assert_eq!(about.install_progress_message(), None);
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn writers_run_on_their_own_thread_and_a_lost_writer_reports_lost() {
        let (name, ran) = std::sync::mpsc::channel();
        let receive = spawn_writer(move |deliver| {
            let _ = name.send(std::thread::current().name().map(str::to_owned));
            deliver(updates::apply::Result::lost());
        })
        .unwrap();
        assert_eq!(ran.recv().unwrap().as_deref(), Some("rex-update-writer"));
        assert!(futures::executor::block_on(receive).is_ok());
        let dropped = spawn_writer(drop).unwrap();
        assert!(futures::executor::block_on(dropped).is_err());
        let panicked = spawn_writer(|_| panic!("synthetic writer failure")).unwrap();
        assert!(futures::executor::block_on(panicked).is_err());
    }

    fn downloading_about(app: &mut TestAppContext) -> (WindowHandle<AboutWindow>, updates::apply::CancelInstall) {
        use updates::progress::{Phase, Progress};
        let cancel = updates::apply::CancelInstall::new().unwrap();
        let handle = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about.install = InstallGuidance::Ready(Arc::new(updates::fixture_status()));
            about.cancel_install = Some(cancel.clone());
            let progress = Progress { phase: Phase::Downloading, done: 1_000_000, total: Some(9_000_000) };
            about.install_progress = Some(("1.2.5".into(), Some(progress)));
            about.mutation_message = "Installing update…";
            about
        });
        app.run_until_parked();
        (handle, cancel)
    }

    #[::core::prelude::v1::test]
    fn escape_and_ctrl_w_keep_a_download_running() {
        let mut app = TestAppContext::single();
        let (handle, cancel) = downloading_about(&mut app);
        for key in ["escape", "ctrl-w"] {
            app.update_window(handle.into(), |_, window, cx| press(window, cx, key)).unwrap();
            app.run_until_parked();
            assert_eq!(app.windows().len(), 1, "{key} must not close About during a download");
            assert!(!cancel.canceled(), "{key} must not cancel the download");
        }
        handle.update(&mut app, |about, _, _| about.cancel_install = None).unwrap();
        app.update_window(handle.into(), |_, window, cx| press(window, cx, "escape")).unwrap();
        app.run_until_parked();
        assert!(app.windows().is_empty(), "Escape closes About once nothing is downloading");
    }

    #[::core::prelude::v1::test]
    fn a_download_says_closing_cancels_it() {
        let mut app = TestAppContext::single();
        let (handle, cancel) = downloading_about(&mut app);
        let mut view = VisualTestContext::from_window(handle.into(), &app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        assert!(view.debug_bounds("about-closing-cancels").is_some());
        cancel.cancel();
        view.update(|window, cx| window.draw(cx).clear(cx));
        assert!(view.debug_bounds("about-closing-cancels").is_none(), "a canceled download has nothing to lose");
        handle
            .update(&mut view, |about, _, _| {
                about.install_progress.as_mut().unwrap().1.as_mut().unwrap().phase =
                    updates::progress::Phase::Switching;
                about.cancel_install = Some(updates::apply::CancelInstall::new().unwrap());
                assert!(!about.downloading());
            })
            .unwrap();
    }

    fn settle(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>) {
        // The writer replies from its own thread.
        let deadline = Instant::now() + Duration::from_secs(5);
        while handle.update(app, |about, _, _| about.mutation.is_some()).unwrap() && Instant::now() < deadline {
            app.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[::core::prelude::v1::test]
    fn an_unstarted_writer_changed_nothing_and_a_lost_one_is_unknown() {
        let mut app = TestAppContext::single();
        let handle = app.add_window(|window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about.install = InstallGuidance::Ready(Arc::new(updates::fixture_status()));
            about
        });
        REFUSE_WRITER.set(true);
        handle
            .update(&mut app, |about, window, cx| {
                about.cancel_install = Some(updates::apply::CancelInstall::new().unwrap());
                about.run_mutation("Installing update…", "Couldn't start the install.", window, cx, |_| {
                    unreachable!("the writer never starts")
                });
                assert!(about.mutation.is_none() && about.cancel_install.is_none());
                assert_eq!((about.mutation_message, about.refresh_required), ("Couldn't start the install.", false));
            })
            .unwrap();
        REFUSE_WRITER.set(false);
        handle
            .update(&mut app, |about, window, cx| {
                about.run_mutation("Installing update…", "Couldn't start the install.", window, cx, drop);
            })
            .unwrap();
        settle(&mut app, handle);
        handle
            .update(&mut app, |about, _, _| {
                assert!(about.mutation.is_none());
                assert_eq!(about.mutation_message, updates::apply::Result::lost().message);
                assert!(about.refresh_required);
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn closing_about_cancels_its_download() {
        let mut app = TestAppContext::single();
        let cancel = updates::apply::CancelInstall::new().unwrap();
        let handle = app.add_window(|window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about.cancel_install = Some(cancel.clone());
            about
        });
        app.run_until_parked();
        assert!(!cancel.canceled());
        app.update_window(handle.into(), |_, window, _| window.remove_window()).unwrap();
        app.run_until_parked();
        assert!(cancel.canceled());
    }

    #[::core::prelude::v1::test]
    fn restart_opener_cannot_confirm_and_enter_cancels() {
        let mut app = TestAppContext::single();
        let handle = app.add_window(|window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about.install = InstallGuidance::Ready(Arc::new(updates::fixture_restart_status()));
            about
        });
        handle
            .update(&mut app, |about, window, cx| {
                about.restart_rex(window, cx);
                about.restart_rex(window, cx);
                assert!(about.confirm_restart, "repeating the opener must never accept");
            })
            .unwrap();
        app.update_window(handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let keystroke = Keystroke::parse("enter").unwrap();
            window.dispatch_keystroke(keystroke.clone(), cx);
            window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        })
        .unwrap();
        handle
            .update(&mut app, |about, _, _| {
                assert!(!about.confirm_restart, "Enter must activate the focused Cancel control");
                assert!(about.mutation_message.is_empty());
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn second_click_on_restart_opener_leaves_confirmation_open() {
        let mut app = TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        app.add_window(|window, cx| crate::workspace::tests::test_workspace_root(rt.handle(), window, cx));
        app.update(|cx| updates::restart::Restart::default().install(true, cx));
        let handle = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about.install = InstallGuidance::Ready(Arc::new(updates::fixture_restart_status()));
            about
        });
        let mut view = VisualTestContext::from_window(handle.into(), &app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        let opener = view.debug_bounds("about-restart").unwrap();
        let position = point(opener.right() - px(10.), opener.center().y);
        for click_count in [1, 2] {
            view.update(|window, cx| {
                let button = MouseButton::Left;
                window.dispatch_event(MouseMoveEvent { position, ..Default::default() }.to_platform_input(), cx);
                window.dispatch_event(
                    MouseDownEvent { position, button, click_count, ..Default::default() }.to_platform_input(),
                    cx,
                );
                window.dispatch_event(
                    MouseUpEvent { position, button, click_count, ..Default::default() }.to_platform_input(),
                    cx,
                );
            });
            handle
                .update(&mut app, |about, _, _| {
                    assert!(about.confirm_restart, "click {click_count} must leave the confirmation open");
                    assert!(about.mutation.is_none());
                })
                .unwrap();
            view.update(|window, cx| window.draw(cx).clear(cx));
        }
        for button in ["about-restart-cancel", "about-restart-confirm"] {
            let bounds = view.debug_bounds(button).unwrap();
            assert!(!opener.intersects(&bounds), "{button} overlaps the restart opener");
        }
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
