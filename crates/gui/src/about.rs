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
    updates::{
        self, Interrupted, NoReturn,
        writer::{Cancel, Writer},
    },
    workspace::{EditorThemePreview, write_explicit_clipboard},
};

pub(crate) const CHANGELOG_URL: &str = "https://github.com/zzwong/rex-ox/blob/main/CHANGELOG.md";
pub(crate) const CHANGELOG_LABEL: &str = "Project changelog";

/// The window, shadow included: the frame gives 20 px a side to the drop
/// shadow, leaving this for what it draws. The height fits a refused version
/// change with both recovery commands wrapped, the tallest common state,
/// without scrolling. Longer install paths scroll.
const WIDTH: f32 = 440.0;
const HEIGHT: f32 = 620.0;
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
    /// The app's install or version change. It outlives this window.
    writer: Entity<Writer>,
    _writer_sub: Subscription,
    /// The writer result this window already took its status and line from.
    seen_result: u64,
    /// The check between **Restart now** and the quit.
    restart_check: Option<Task<()>>,
    mutation_message: String,
    refresh_required: bool,
    /// The last version change was refused, so the buttons may not work.
    select_refused: bool,
    confirm_restart: bool,
    manual_restart: bool,
    /// Start a check once the install is known. The update notice's
    /// **Install update…** opens About to do this.
    check_requested: bool,
}

/// What closing About does to the install it shows, said while one runs
/// because the window looks like its owner. `last_window` is About with
/// nothing else open: closing it quits Rex Ox, and quitting cancels an
/// install that has not started its switch.
fn closing_line(last_window: bool, cancel: Cancel) -> Option<(&'static str, &'static str)> {
    match (last_window, cancel) {
        // The install is already stopping.
        (_, Cancel::Requested) => None,
        (false, _) => Some(("about-install-continues", "You can close this window. The install keeps running.")),
        (true, Cancel::Offered) => {
            Some(("about-install-quits", "Closing this window quits Rex Ox and cancels the install."))
        }
        // Nothing stops the switch, so the line promises neither ending.
        (true, Cancel::Unavailable) => Some(("about-install-quits", "Closing this window quits Rex Ox.")),
    }
}

fn keep_line(can_roll_back: bool) -> &'static str {
    if can_roll_back {
        "Try both clients, then keep this version or go back."
    } else {
        "Try both clients, then keep this version. The earlier version is missing or changed, so you can't go back."
    }
}

fn interrupted_line(interrupted: Interrupted) -> &'static str {
    match interrupted {
        Interrupted { no_return: Some(NoReturn::FirstInstall), .. } => "The first install didn't finish.",
        Interrupted { no_return: Some(NoReturn::EarlierMissing), .. } => {
            "An update was interrupted. The earlier version is missing or changed, so you can't go back."
        }
        Interrupted { cancellation: true, .. } => "An update stopped while it was being canceled.",
        Interrupted { finish: true, .. } => "An update was interrupted.",
        Interrupted { finish: false, .. } => {
            "An update was interrupted. Its files are missing or changed, so it can't be finished."
        }
    }
}

/// The button that runs the helper's `--recover`. For a recorded
/// cancellation it completes the cancellation, not the update.
fn finish_label(interrupted: Interrupted) -> &'static str {
    if interrupted.cancellation { "Finish canceling" } else { "Finish update" }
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
        let writer = updates::writer::writer(cx);
        let writer_sub = cx.observe_in(&writer, window, |about, _, window, cx| about.writer_changed(window, cx));
        // The next window reads the install again, so it has no use for a
        // result this one already showed.
        cx.on_release(|about, cx| about.writer.update(cx, |writer, cx| writer.forget_result(cx))).detach();
        let (seen_result, mutation_message, select_refused) = writer.update(cx, |writer, _| {
            writer
                .result_for_new_window()
                .map(|finished| (finished.serial, finished.message.clone(), finished.refused_selection))
                .unwrap_or_default()
        });
        let running = writer.read(cx).running().map(|job| job.status().clone());
        let (install, task) = match running {
            Some(status) => (InstallGuidance::Ready(status), Task::ready(())),
            None => (
                InstallGuidance::Reading,
                cx.spawn_in(window, async |this, cx| {
                    let status = cx.background_executor().spawn(async { updates::inspect() }).await;
                    let _ = this.update_in(cx, |about, window, cx| {
                        let install = status
                            .map_or(InstallGuidance::Unavailable, |status| InstallGuidance::Ready(Arc::new(status)));
                        about.set_install(install, window, cx);
                    });
                }),
            ),
        };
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
            install,
            _install_task: task,
            check: None,
            outcome: None,
            expiry: None,
            writer,
            _writer_sub: writer_sub,
            seen_result,
            restart_check: None,
            mutation_message,
            refresh_required: false,
            select_refused,
            confirm_restart: false,
            manual_restart: false,
            check_requested: false,
        }
    }

    fn set_install(&mut self, install: InstallGuidance, window: &mut Window, cx: &mut Context<Self>) {
        self.install = install;
        self.start_requested_check(window, cx);
        cx.notify();
    }

    /// Starts the verified check as soon as the install is known, unless this
    /// window already holds an offer or the copy can't check.
    pub(crate) fn check_when_ready(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.check_requested = true;
        self.start_requested_check(window, cx);
    }

    fn start_requested_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.install, InstallGuidance::Reading) || !std::mem::take(&mut self.check_requested) {
            return;
        }
        if !matches!(self.outcome, Some(updates::Outcome::Available(_))) {
            self.check_updates(window, cx);
        }
    }

    #[cfg(test)]
    fn status(&self) -> Option<Arc<updates::Status>> {
        match &self.install {
            InstallGuidance::Ready(status) => Some(status.clone()),
            _ => None,
        }
    }

    /// An install, a version change or a restart check is running.
    fn busy(&self, cx: &App) -> bool {
        self.restart_check.is_some() || self.writer.read(cx).running().is_some()
    }

    fn writer_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let writer = self.writer.read(cx);
        let result = writer.finished().filter(|finished| finished.serial != self.seen_result).map(|finished| {
            (
                finished.serial,
                finished.status.clone(),
                finished.message.clone(),
                finished.refresh_required,
                finished.refused_selection,
            )
        });
        let waiting = writer.running().is_some_and(|job| job.cancel() == Cancel::Unavailable);
        if let Some((serial, status, message, refresh_required, select_refused)) = result {
            self.seen_result = serial;
            // A refused job changed nothing, so the status it started from still holds.
            if let Some(status) = status {
                self.install = InstallGuidance::Ready(status);
            }
            self.mutation_message = message;
            self.refresh_required = refresh_required;
            self.select_refused = select_refused;
            self.focus.focus(window, cx);
        } else if waiting && self.update_focus.is_focused(window) {
            // Cancel install leaves the window when the switch starts.
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn check_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(status) = &self.install else { return };
        if self.check.is_some() || self.busy(cx) || self.refresh_required || !status.can_check() {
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
        self.mutation_message.clear();
        self.select_refused = false;
        self.writer.update(cx, |writer, cx| writer.forget_result(cx));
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

    fn install_update(&mut self, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(status) = &self.install else { return };
        if self.check.is_some() || self.busy(cx) || self.refresh_required {
            return;
        }
        let Some(updates::Outcome::Available(offer)) = self.outcome.take() else { return };
        let Some(version) = offer.version(status, Instant::now()).map(str::to_owned) else {
            self.set_outcome(updates::Outcome::expired(), cx);
            return;
        };
        self.expiry = None;
        let status = status.clone();
        let started = self.writer.update(cx, |writer, cx| writer.install(offer, version, status, cx));
        self.mutation_message = started.err().unwrap_or_default().into();
        cx.notify();
    }

    fn select_release(&mut self, selection: updates::apply::Select, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(status) = &self.install else { return };
        if self.busy(cx) || self.refresh_required {
            return;
        }
        let status = status.clone();
        let started = self.writer.update(cx, |writer, cx| writer.select(status, selection, cx));
        self.select_refused = started.is_err();
        self.mutation_message = started.err().unwrap_or_default().into();
        cx.notify();
    }

    fn restart_rex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(status) = &self.install else { return };
        if self.confirm_restart
            || self.busy(cx)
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
        if !self.confirm_restart || self.busy(cx) {
            return;
        }
        self.confirm_restart = false;
        self.mutation_message = "Checking the installed version…".into();
        self.focus.focus(window, cx);
        let status = status.clone();
        self.restart_check = Some(cx.spawn_in(window, async move |this, cx| {
            let (status, eligible) = cx
                .background_executor()
                .spawn(async move {
                    let eligible = updates::restart::preflight(&status);
                    (status, eligible)
                })
                .await;
            let _ = this.update_in(cx, |about, _, cx| {
                use updates::restart::Eligibility;
                about.restart_check = None;
                let message = match eligible {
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
                about.mutation_message = message.into();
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

    /// The advice above the install method.
    fn guidance(&self, cx: &App) -> &str {
        match &self.install {
            InstallGuidance::Reading => "Checking how this copy was installed…",
            InstallGuidance::Unavailable => "Couldn't identify this copy. Update it the same way you installed it.",
            // The helper's advice is for the install as the job found it.
            InstallGuidance::Ready(_) if self.writer.read(cx).running().is_some() => "",
            // These states have their own line and buttons below. The helper's
            // advice for them names installer commands.
            InstallGuidance::Ready(status)
                if status.needs_restart() && status.unconfirmed()
                    || status.can_keep()
                    || status.interrupted().is_some() =>
            {
                ""
            }
            // **Check for updates** below says the same thing.
            InstallGuidance::Ready(status) if status.advice_is_check() && !self.busy(cx) && !self.refresh_required => {
                ""
            }
            InstallGuidance::Ready(status) => status.guidance(),
        }
    }

    /// Whether the installer's command lines show. A button runs the same
    /// action with less to get wrong, so the lines are for when no button
    /// does: this window offers none, it can't trust the status it holds, or
    /// a button's change was just refused.
    fn shows_commands(&self, status: &updates::Status) -> bool {
        let buttons =
            status.needs_restart() && !self.manual_restart || status.can_keep() || status.interrupted().is_some();
        self.refresh_required || self.select_refused || !buttons
    }

    fn render_install(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.guidance(cx);
        let mut details = div().flex().flex_col().gap(px(4.0)).children((!text.is_empty()).then(|| text.to_owned()));
        if let InstallGuidance::Ready(status) = &self.install {
            details = details.child(format!("Install method: {}", status.install_method()));
            if status.path_shadowed() {
                details = details.child("Your shell finds a different copy of rex-gui first.");
            }
        }
        let commands = match &self.install {
            InstallGuidance::Ready(status) if self.shows_commands(status) => status.commands().collect::<Vec<_>>(),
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
            // Each line sits above the buttons it explains.
            .children(self.render_mutation(theme, cx))
            .children(self.render_check(theme, cx))
            .children(commands.into_iter().map(|command| {
                div()
                    .debug_selector(|| "about-recovery-command".into())
                    .font_family("monospace")
                    .text_color(color(theme.muted))
                    .child(command)
            }))
    }

    /// The line under **How to update** for a running job, its result, or
    /// the installed version's next step.
    fn update_line(&self, status: &updates::Status, cx: &App) -> String {
        let settled = !self.refresh_required;
        let restart = status.needs_restart() && settled && !self.manual_restart;
        if let Some(job) = self.writer.read(cx).running() {
            job.message()
        } else if !self.mutation_message.is_empty() {
            self.mutation_message.clone()
        } else if let Some(version) = status.selected_version().filter(|_| restart) {
            format!("Version {version} is installed. {RESTART_REX_OX} to use it. Your sessions keep running.")
        } else if status.can_keep() && settled {
            keep_line(status.can_roll_back()).into()
        } else if let Some(interrupted) = status.interrupted().filter(|_| settled) {
            interrupted_line(interrupted).into()
        } else {
            String::new()
        }
    }

    fn render_mutation(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let InstallGuidance::Ready(status) = &self.install else { return None };
        let job = self.writer.read(cx).running();
        let installing = job.is_some_and(|job| job.installing());
        let cancel = job.map_or(Cancel::Unavailable, |job| job.cancel());
        let idle = !self.busy(cx);
        let restart = status.needs_restart() && !self.refresh_required && !self.manual_restart;
        let blocked = restart.then(|| updates::restart::blocked(cx)).flatten();
        let message = self.update_line(status, cx);
        let closing = installing.then(|| closing_line(crate::workspace::last_window_quits(cx), cancel)).flatten();
        let focus_ring = color(theme.text);
        let mut controls = div().flex().justify_center().gap(px(6.0));
        if installing {
            // Once the switch starts there is nothing to press: the result comes next.
            if cancel != Cancel::Unavailable {
                let enabled = cancel == Cancel::Offered;
                controls = controls.child(
                    kit::dialog_button(
                        "about-cancel-install",
                        "Cancel install",
                        ButtonStyle::Neutral,
                        enabled,
                        theme,
                        cx.listener(|about, _, _, cx| about.writer.update(cx, |writer, cx| writer.cancel_install(cx))),
                    )
                    .map_element(|d| {
                        d.debug_selector(|| "about-cancel-install".into())
                            .track_focus(&self.update_focus.clone().tab_stop(enabled))
                            .focus_visible(move |d| d.border_color(focus_ring))
                    }),
                );
            }
        } else if restart && self.confirm_restart {
            let enabled = blocked.is_none() && idle;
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
                            .focus_visible(move |d| d.border_color(focus_ring))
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
                            .focus_visible(move |d| d.border_color(focus_ring))
                    }),
                );
        } else if restart {
            let enabled = blocked.is_none() && idle;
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
                            .focus_visible(move |d| d.border_color(focus_ring))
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
            controls = controls.child(
                kit::dialog_button(
                    "about-keep-version",
                    "Keep this version",
                    ButtonStyle::Primary,
                    idle,
                    theme,
                    cx.listener(|about, _, _, cx| about.select_release(updates::apply::Select::Keep, cx)),
                )
                .map_element(|d| d.debug_selector(|| "about-keep-version".into())),
            );
            if status.can_roll_back() {
                controls = controls.child(
                    kit::dialog_button(
                        "about-previous-version",
                        "Use previous version",
                        ButtonStyle::Neutral,
                        idle,
                        theme,
                        cx.listener(|about, _, _, cx| about.select_release(updates::apply::Select::Previous, cx)),
                    )
                    .map_element(|d| d.debug_selector(|| "about-previous-version".into())),
                );
            }
        } else if let Some(interrupted) = status.interrupted().filter(|_| !self.refresh_required) {
            // One tab stop, on the first button the helper offers.
            let stop = |button: gpui_kit::Stateful<Div>, first: bool| {
                button
                    .when(first, |d| d.track_focus(&self.update_focus.clone().tab_stop(idle)))
                    .focus_visible(move |d| d.border_color(focus_ring))
            };
            if interrupted.finish {
                controls = controls.child(
                    kit::dialog_button(
                        "about-finish-update",
                        finish_label(interrupted),
                        ButtonStyle::Primary,
                        idle,
                        theme,
                        cx.listener(|about, _, _, cx| about.select_release(updates::apply::Select::Finish, cx)),
                    )
                    .map_element(|d| stop(d.debug_selector(|| "about-finish-update".into()), true)),
                );
            }
            if interrupted.previous {
                let style = if interrupted.finish { ButtonStyle::Neutral } else { ButtonStyle::Primary };
                controls = controls.child(
                    kit::dialog_button(
                        "about-previous-version",
                        "Use previous version",
                        style,
                        idle,
                        theme,
                        cx.listener(|about, _, _, cx| about.select_release(updates::apply::Select::Previous, cx)),
                    )
                    .map_element(|d| stop(d.debug_selector(|| "about-previous-version".into()), !interrupted.finish)),
                );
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
                .children(closing.map(|(selector, line)| div().debug_selector(move || selector.into()).child(line)))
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
        if self.busy(cx) || self.refresh_required {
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
                        cx.listener(|about, _, _, cx| about.install_update(cx)),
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
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .mt(px(4.0))
                .child(
                    div()
                        .id("about-update-status")
                        .role(Role::Status)
                        .aria_label(message.clone())
                        .a11y_synthetic_children(|tree| tree.parent_node().set_live(accesskit::Live::Polite))
                        // An empty line would still take a row above the buttons.
                        .children((!message.is_empty()).then_some(message)),
                )
                .children(controls)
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

        window_frame(content, &theme, decorations, insets, window)
    }
}

/// Bring the same About window forward from any local entry point.
pub(crate) fn open_or_raise(report: Report, theme: Theme, cx: &mut App) -> anyhow::Result<()> {
    shown(report, theme, cx).map(|_| ())
}

/// Shows About and starts its verified check once the install is known.
pub(crate) fn open_and_check(report: Report, theme: Theme, cx: &mut App) -> anyhow::Result<()> {
    let about = shown(report, theme, cx)?;
    about.update(cx, |about, window, cx| about.check_when_ready(window, cx))
}

/// Whether an About window is on screen to show an install's result.
pub(crate) fn is_open(cx: &App) -> bool {
    cx.windows().into_iter().any(|window| window.downcast::<AboutWindow>().is_some())
}

fn shown(report: Report, theme: Theme, cx: &mut App) -> anyhow::Result<WindowHandle<AboutWindow>> {
    let open: Vec<WindowHandle<AboutWindow>> =
        cx.windows().into_iter().filter_map(|window| window.downcast()).collect();
    if show(open.len()) == Show::Raise {
        for handle in open {
            if handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
                return Ok(handle);
            }
        }
    }
    open_window(report, theme, cx)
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
                cx.simulate_window_resize(handle.into(), size(px(WIDTH), px(420.0)));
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
                            about.mutation_message = "Lab update needs verification before restart. Check the installed version and review the update instructions. Lab update needs verification before restart. Check the installed version and review the update instructions.".into();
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

    fn about_with(app: &mut TestAppContext, status: updates::Status) -> WindowHandle<AboutWindow> {
        let handle = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about._install_task = Task::ready(());
            about.install = InstallGuidance::Ready(Arc::new(status));
            about
        });
        app.run_until_parked();
        handle
    }

    /// The line and the buttons **How to update** shows, as drawn.
    fn shown(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>) -> (String, Vec<&'static str>) {
        app.run_until_parked();
        let line = handle
            .update(app, |about, _, cx| {
                let InstallGuidance::Ready(status) = &about.install else { panic!("the install is not known") };
                about.update_line(status, cx)
            })
            .unwrap();
        let mut view = VisualTestContext::from_window(handle.into(), app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        let buttons = [
            "about-cancel-install",
            "about-install-continues",
            "about-install-quits",
            "about-restart",
            "about-keep-version",
            "about-finish-update",
            "about-previous-version",
        ];
        (line, buttons.into_iter().filter(|button| view.debug_bounds(button).is_some()).collect())
    }

    fn click(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>, button: &'static str) {
        let mut view = VisualTestContext::from_window(handle.into(), app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        let at = view.debug_bounds(button).unwrap_or_else(|| panic!("{button} is not shown")).center();
        view.simulate_mouse_move(at, None, Default::default());
        view.simulate_mouse_down(at, MouseButton::Left, Default::default());
        view.simulate_mouse_up(at, MouseButton::Left, Default::default());
    }

    fn at(phase: updates::progress::Phase, done: u64) -> updates::progress::Progress {
        updates::progress::Progress { phase, done, total: Some(52_000_000) }
    }

    /// A second window, so that closing About would not quit the app. The
    /// runtime lives as long as the workspace needs it.
    fn beside_a_workspace(app: &mut TestAppContext) -> Runtime {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        app.add_window(|window, cx| crate::workspace::tests::test_workspace_root(rt.handle(), window, cx));
        rt
    }

    /// Whether the installer's command lines are drawn.
    fn lists_commands(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>) -> bool {
        app.run_until_parked();
        let mut view = VisualTestContext::from_window(handle.into(), app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        view.debug_bounds("about-recovery-command").is_some()
    }

    #[::core::prelude::v1::test]
    fn an_install_shows_each_phase_and_drops_cancel_at_the_switch() {
        use updates::progress::Phase;
        let mut app = TestAppContext::single();
        let _rt = beside_a_workspace(&mut app);
        let handle = about_with(&mut app, updates::fixture_status());
        let writer = app.update(updates::writer::writer);
        let status = handle.update(&mut app, |about, _, _| about.status().unwrap()).unwrap();
        handle
            .update(&mut app, |about, _, cx| assert_eq!(about.guidance(cx), "Ready.", "the helper's advice, at rest"))
            .unwrap();
        let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.2.5", status, cx)).unwrap();
        handle
            .update(&mut app, |about, _, cx| {
                assert_eq!(about.guidance(cx), "", "advice to check for a release does not fit a running install");
            })
            .unwrap();
        let running = ["about-cancel-install", "about-install-continues"];
        assert_eq!(shown(&mut app, handle), ("Preparing to download version 1.2.5…".into(), running.to_vec()));
        held.progress.unbounded_send(at(Phase::Downloading, 18_400_000)).unwrap();
        assert_eq!(shown(&mut app, handle), ("Downloading version 1.2.5… 18 of 52 MB".into(), running.to_vec()));
        held.progress.unbounded_send(at(Phase::Verifying, 52_000_000)).unwrap();
        assert_eq!(shown(&mut app, handle), ("Verifying version 1.2.5…".into(), running.to_vec()));
        handle.update(&mut app, |about, window, cx| about.update_focus.focus(window, cx)).unwrap();
        held.progress.unbounded_send(at(Phase::Switching, 0)).unwrap();
        assert_eq!(
            shown(&mut app, handle),
            ("Installing version 1.2.5…".into(), vec!["about-install-continues"]),
            "nothing can stop the switch, so nothing is offered"
        );
        handle
            .update(&mut app, |about, window, _| {
                assert!(about.focus.is_focused(window), "focus leaves the button that went away");
            })
            .unwrap();
        held.finish.send(updates::apply::Result::fixture_installed(updates::fixture_restart_status())).unwrap();
        updates::writer::tests::settle(&mut app, &writer);
        let (line, buttons) = shown(&mut app, handle);
        assert_eq!(line, "Version 1.2.4 is installed. Restart Rex Ox to use it. Your sessions keep running.");
        assert_eq!(buttons, ["about-restart"]);
    }

    #[::core::prelude::v1::test]
    fn about_says_what_closing_it_does_to_the_install() {
        use updates::progress::Phase;
        assert_eq!(
            [Cancel::Offered, Cancel::Unavailable].map(|cancel| closing_line(false, cancel)),
            [Some(("about-install-continues", "You can close this window. The install keeps running.")); 2]
        );
        assert_eq!(
            closing_line(true, Cancel::Offered),
            Some(("about-install-quits", "Closing this window quits Rex Ox and cancels the install."))
        );
        // Quitting can't stop the switch, so the line does not say it cancels.
        assert_eq!(
            closing_line(true, Cancel::Unavailable),
            Some(("about-install-quits", "Closing this window quits Rex Ox."))
        );
        assert_eq!([true, false].map(|last| closing_line(last, Cancel::Requested)), [None, None]);

        // About alone: closing it closes the last window.
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_status());
        let writer = app.update(updates::writer::writer);
        let status = handle.update(&mut app, |about, _, _| about.status().unwrap()).unwrap();
        let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.2.5", status, cx)).unwrap();
        assert!(app.update(|cx| crate::workspace::last_window_quits(cx)));
        assert_eq!(shown(&mut app, handle).1, ["about-cancel-install", "about-install-quits"]);
        // A window opens beside it, and the same install now outlives About.
        let _rt = beside_a_workspace(&mut app);
        assert!(!app.update(|cx| crate::workspace::last_window_quits(cx)));
        assert_eq!(shown(&mut app, handle).1, ["about-cancel-install", "about-install-continues"]);
        held.progress.unbounded_send(at(Phase::Switching, 0)).unwrap();
        assert_eq!(shown(&mut app, handle).1, ["about-install-continues"]);
    }

    #[::core::prelude::v1::test]
    fn cancel_install_asks_the_writer_and_waits_for_its_answer() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_status());
        let writer = app.update(updates::writer::writer);
        let status = handle.update(&mut app, |about, _, _| about.status().unwrap()).unwrap();
        let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.2.5", status, cx)).unwrap();
        held.progress.unbounded_send(at(updates::progress::Phase::Downloading, 1_000_000)).unwrap();
        app.run_until_parked();
        click(&mut app, handle, "about-cancel-install");
        assert!(writer.read_with(&app, |writer, _| writer.cancel_requested()));
        // The button stays, disabled, until the helper answers. The window no
        // longer says the install keeps running.
        assert_eq!(
            shown(&mut app, handle),
            ("Waiting for the install to stop or finish…".into(), vec!["about-cancel-install"])
        );
        held.finish.send(updates::apply::Result::fixture_refusal(r#"{"kind": "canceled"}"#)).unwrap();
        updates::writer::tests::settle(&mut app, &writer);
        assert_eq!(shown(&mut app, handle), ("Install canceled. Rex Ox didn't switch versions.".into(), vec![]));
        handle.update(&mut app, |about, _, _| assert!(!about.refresh_required)).unwrap();
    }

    #[::core::prelude::v1::test]
    fn closing_about_leaves_the_install_running_and_the_next_about_shows_it() {
        use updates::progress::Phase;
        let mut app = TestAppContext::single();
        // With no other window, closing About would quit the app and cancel the install.
        let _rt = beside_a_workspace(&mut app);
        let first = about_with(&mut app, updates::fixture_status());
        let writer = app.update(updates::writer::writer);
        let status = first.update(&mut app, |about, _, _| about.status().unwrap()).unwrap();
        let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.2.5", status.clone(), cx)).unwrap();
        held.progress.unbounded_send(at(Phase::Downloading, 9_000_000)).unwrap();
        assert_eq!(shown(&mut app, first).0, "Downloading version 1.2.5… 9 of 52 MB");

        for (key, done, megabytes) in [("escape", 20_000_000, 20), ("ctrl-w", 31_000_000, 31)] {
            let open = app.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap();
            app.update_window(open.into(), |_, window, cx| press(window, cx, key)).unwrap();
            app.run_until_parked();
            assert!(!app.update(|cx| is_open(cx)), "{key} closes About during an install");
            writer.read_with(&app, |writer, _| {
                assert!(writer.running().is_some(), "{key} must not end the install");
                assert!(!writer.cancel_requested(), "{key} must not cancel the install");
            });
            held.progress.unbounded_send(at(Phase::Downloading, done)).unwrap();
            app.run_until_parked();

            // The helper holds the install's locks, so the new window takes
            // the status from the job instead of reading the install again.
            let next = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
                let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
                AboutWindow::new(report, Theme::kiln(), window, cx)
            });
            next.update(&mut app, |about, _, _| assert!(Arc::ptr_eq(&about.status().unwrap(), &status))).unwrap();
            assert_eq!(
                shown(&mut app, next),
                (
                    format!("Downloading version 1.2.5… {megabytes} of 52 MB"),
                    vec!["about-cancel-install", "about-install-continues"]
                )
            );
        }

        let last = app.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap();
        held.finish.send(updates::apply::Result::fixture_installed(updates::fixture_restart_status())).unwrap();
        updates::writer::tests::settle(&mut app, &writer);
        let (line, buttons) = shown(&mut app, last);
        assert_eq!(line, "Version 1.2.4 is installed. Restart Rex Ox to use it. Your sessions keep running.");
        assert_eq!(buttons, ["about-restart"]);
    }

    #[::core::prelude::v1::test]
    fn a_result_that_arrives_with_about_closed_waits_for_the_next_about() {
        let mut app = TestAppContext::single();
        let writer = app.update(updates::writer::writer);
        let status = Arc::new(updates::fixture_status());
        let open = |app: &mut TestAppContext| about_with(app, updates::fixture_status());
        let close = |app: &mut TestAppContext, handle: WindowHandle<AboutWindow>| {
            app.update_window(handle.into(), |_, window, _| window.remove_window()).unwrap();
            app.run_until_parked();
        };

        let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.2.5", status.clone(), cx)).unwrap();
        held.finish.send(updates::apply::Result::fixture_refusal(r#"{"kind": "insufficient_space"}"#)).unwrap();
        updates::writer::tests::settle(&mut app, &writer);
        let about = open(&mut app);
        assert_eq!(
            shown(&mut app, about).0,
            "Not enough disk space for the update. Nothing was switched. Free some space, then check again."
        );
        // The window that showed it closes, and the line goes with it.
        close(&mut app, about);
        let about = open(&mut app);
        assert_eq!(shown(&mut app, about).0, "");
        close(&mut app, about);

        // An unknown outcome asks the user to reopen About. A window opened
        // afterwards is that reopened About, and reads the install itself.
        let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.2.5", status, cx)).unwrap();
        held.finish.send(updates::apply::Result::fixture_refusal(r#"{"kind": "unknown"}"#)).unwrap();
        updates::writer::tests::settle(&mut app, &writer);
        let about = open(&mut app);
        assert_eq!(shown(&mut app, about).0, "");
        about.update(&mut app, |about, _, _| assert!(!about.refresh_required)).unwrap();
    }

    #[::core::prelude::v1::test]
    fn an_unknown_outcome_holds_this_window_until_it_is_reopened() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_status());
        let writer = app.update(updates::writer::writer);
        let status = handle.update(&mut app, |about, _, _| about.status().unwrap()).unwrap();
        let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.2.5", status, cx)).unwrap();
        // The writer went away without a result.
        drop(held);
        updates::writer::tests::settle(&mut app, &writer);
        let (line, buttons) = shown(&mut app, handle);
        assert_eq!(line, updates::apply::Result::lost().message);
        assert!(buttons.is_empty());
        handle
            .update(&mut app, |about, window, cx| {
                assert!(about.refresh_required);
                about.check_updates(window, cx);
                assert!(about.check.is_none(), "no check until About is reopened");
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn an_install_that_cannot_start_says_so_and_runs_nothing() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_status());
        let writer = app.update(updates::writer::writer);
        updates::writer::REFUSE_WRITER.set(true);
        handle
            .update(&mut app, |about, _, cx| {
                let status = about.status().unwrap();
                about.set_outcome(updates::fixture_offer(status, Duration::from_secs(60)), cx);
                about.install_update(cx);
                assert_eq!(about.mutation_message, "Couldn't start the install. Check for updates and try again.");
                about.mutation_message.clear();
                about.select_release(updates::apply::Select::Keep, cx);
                assert_eq!(about.mutation_message, "Couldn't change the installed version.");
                assert!(!about.refresh_required);
            })
            .unwrap();
        updates::writer::REFUSE_WRITER.set(false);
        assert!(writer.read_with(&app, |writer, _| writer.running().is_none() && writer.finished().is_none()));
    }

    #[::core::prelude::v1::test]
    fn advice_that_only_offers_a_check_gives_way_to_the_button() {
        const ADVICE: &str = "Rex Ox can check GitHub for a newer version.";
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_discovery_ready_status());
        handle
            .update(&mut app, |about, _, cx| {
                assert!(about.status().unwrap().can_check());
                assert_eq!(about.guidance(cx), "");
                // Without the button below, the advice is the only way to learn a check is possible.
                about.refresh_required = true;
                assert_eq!(about.guidance(cx), ADVICE);
            })
            .unwrap();
        // A test build's advice says more than the button does.
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_status());
        handle.update(&mut app, |about, _, cx| assert_eq!(about.guidance(cx), "Ready.")).unwrap();
    }

    #[::core::prelude::v1::test]
    fn an_interrupted_update_offers_the_actions_the_helper_has() {
        use updates::apply::Select;
        const INTERRUPTED: &str = "An update was interrupted.";
        const UNFINISHABLE: &str =
            "An update was interrupted. Its files are missing or changed, so it can't be finished.";
        const NO_RETURN: &str =
            "An update was interrupted. The earlier version is missing or changed, so you can't go back.";
        const FIRST_INSTALL: &str = "The first install didn't finish.";
        const CANCELING: &str = "An update stopped while it was being canceled.";
        let interrupted = updates::fixture_interrupted_status;
        for (status, line, buttons, button, selection) in [
            (
                interrupted(&["--recover", "--rollback"]),
                INTERRUPTED,
                &["about-finish-update", "about-previous-version"][..],
                "about-finish-update",
                Select::Finish,
            ),
            (
                interrupted(&["--recover", "--rollback"]),
                INTERRUPTED,
                &["about-finish-update", "about-previous-version"],
                "about-previous-version",
                Select::Previous,
            ),
            // Finishing a recorded cancellation keeps the earlier version, so
            // the line does not say that version is gone.
            (
                updates::fixture_interrupted_cancellation_status(),
                CANCELING,
                &["about-finish-update"],
                "about-finish-update",
                Select::Finish,
            ),
            (
                updates::fixture_no_return_status(),
                NO_RETURN,
                &["about-finish-update"],
                "about-finish-update",
                Select::Finish,
            ),
            (
                updates::fixture_first_install_status(),
                FIRST_INSTALL,
                &["about-finish-update"],
                "about-finish-update",
                Select::Finish,
            ),
            (
                interrupted(&["--rollback"]),
                UNFINISHABLE,
                &["about-previous-version"],
                "about-previous-version",
                Select::Previous,
            ),
        ] {
            let label = status.interrupted().map(finish_label);
            let expected = if line == CANCELING { "Finish canceling" } else { "Finish update" };
            assert_eq!(label, Some(expected), "{line}");
            let mut app = TestAppContext::single();
            let handle = about_with(&mut app, status);
            let writer = app.update(updates::writer::writer);
            assert_eq!(shown(&mut app, handle), (line.into(), buttons.to_vec()), "{line} {button}");
            if buttons.contains(&"about-finish-update") {
                let mut view = VisualTestContext::from_window(handle.into(), &app);
                view.simulate_accessibility_activation();
                let tree = view.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    window.debug_a11y_tree_json().unwrap_or_default()
                });
                let other = if expected == "Finish update" { "Finish canceling" } else { "Finish update" };
                assert!(tree.contains(expected) && !tree.contains(other), "{line}: the button reads {expected}");
            }
            assert!(!lists_commands(&mut app, handle), "the buttons run the helper's actions");
            app.update_window(handle.into(), |_, window, cx| press(window, cx, "tab")).unwrap();
            handle
                .update(&mut app, |about, window, cx| {
                    // The helper's advice names installer commands; the buttons replace it.
                    assert!(about.guidance(cx).is_empty());
                    assert!(about.update_focus.is_focused(window), "Tab reaches the first button");
                })
                .unwrap();
            click(&mut app, handle, button);
            assert_eq!(writer.read_with(&app, |writer, _| writer.selections.clone()), [selection], "{button}");
            // The fixture names no real install, so the helper never runs and
            // the change ends without an answer.
            updates::writer::tests::settle(&mut app, &writer);
            let (line, buttons) = shown(&mut app, handle);
            assert_eq!(line, updates::apply::Result::lost_selection().message);
            assert!(buttons.is_empty(), "an unknown outcome offers nothing until About is reopened");
            assert!(lists_commands(&mut app, handle), "with no button left, the commands are the way out");
        }
    }

    #[::core::prelude::v1::test]
    fn a_finished_interrupted_update_moves_to_the_state_it_ended_in() {
        use updates::apply::{Result, Select};
        let interrupted = || updates::fixture_interrupted_status(&["--recover", "--rollback"]);
        for (before, after, line, buttons) in [
            (
                interrupted(),
                updates::fixture_restart_status(),
                "Version 1.2.4 is installed. Restart Rex Ox to use it. Your sessions keep running.",
                &["about-restart"][..],
            ),
            (
                interrupted(),
                updates::fixture_unconfirmed_status(true),
                "Try both clients, then keep this version or go back.",
                &["about-keep-version", "about-previous-version"],
            ),
            (
                updates::fixture_interrupted_cancellation_status(),
                updates::fixture_status(),
                "The update was canceled. Version 1.2.3 is still installed.",
                &[],
            ),
            (updates::fixture_first_install_status(), updates::fixture_status(), "Version 1.2.3 is installed.", &[]),
        ] {
            let mut app = TestAppContext::single();
            let offered: Vec<_> = ["about-finish-update", "about-previous-version"]
                .into_iter()
                .filter(|button| *button == "about-finish-update" || before.interrupted().unwrap().previous)
                .collect();
            let handle = about_with(&mut app, before);
            let writer = app.update(updates::writer::writer);
            let status = handle.update(&mut app, |about, _, _| about.status().unwrap()).unwrap();
            let finish = writer.update(&mut app, |writer, cx| writer.hold_selection(status.clone(), cx)).unwrap();
            let (running, disabled) = shown(&mut app, handle);
            assert_eq!(running, "Changing the installed version…");
            assert_eq!(disabled, offered);
            // A second request while the first runs starts nothing.
            click(&mut app, handle, "about-finish-update");
            assert!(writer.read_with(&app, |writer, _| writer.selections.is_empty()));
            finish.send(Result::fixture_selected(Select::Finish, &status, after)).unwrap();
            updates::writer::tests::settle(&mut app, &writer);
            assert_eq!(shown(&mut app, handle), (line.into(), buttons.to_vec()));
        }
    }

    #[::core::prelude::v1::test]
    fn command_lines_show_only_when_no_button_does_the_same() {
        use updates::apply::{Result, Select};
        // Each of these states has buttons for the helper's actions.
        for status in [
            updates::fixture_unkept_restart_status(),
            updates::fixture_unconfirmed_status(true),
            updates::fixture_interrupted_status(&["--recover", "--rollback"]),
        ] {
            assert!(status.commands().count() > 0, "the fixture has commands to hide");
            let mut app = TestAppContext::single();
            let handle = about_with(&mut app, status);
            assert!(!lists_commands(&mut app, handle));
            handle.update(&mut app, |about, _, cx| assert_eq!(about.guidance(cx), "")).unwrap();
        }

        // A restart this window can't do leaves no button for the update.
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_unkept_restart_status());
        handle
            .update(&mut app, |about, _, cx| {
                about.manual_restart = true;
                cx.notify();
            })
            .unwrap();
        assert!(lists_commands(&mut app, handle));

        // A status this window can't trust has no buttons left to press.
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_unconfirmed_status(true));
        handle
            .update(&mut app, |about, _, cx| {
                about.refresh_required = true;
                cx.notify();
            })
            .unwrap();
        assert!(shown(&mut app, handle).1.is_empty());
        assert!(lists_commands(&mut app, handle));

        // A refused version change leaves the buttons, which may fail again.
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_unconfirmed_status(true));
        let writer = app.update(updates::writer::writer);
        let status = handle.update(&mut app, |about, _, _| about.status().unwrap()).unwrap();
        let finish = writer.update(&mut app, |writer, cx| writer.hold_selection(status.clone(), cx)).unwrap();
        assert!(!lists_commands(&mut app, handle), "nothing was refused yet");
        finish.send(Result::fixture_refused_selection()).unwrap();
        updates::writer::tests::settle(&mut app, &writer);
        assert_eq!(
            shown(&mut app, handle),
            (
                "Couldn't change the installed version. Nothing was switched.".into(),
                vec!["about-keep-version", "about-previous-version"]
            )
        );
        assert!(lists_commands(&mut app, handle));
        // The change goes through on the next try, and the lines leave.
        let finish = writer.update(&mut app, |writer, cx| writer.hold_selection(status.clone(), cx)).unwrap();
        finish
            .send(Result::fixture_selected(Select::Keep, &status, updates::fixture_unconfirmed_status(true)))
            .unwrap();
        updates::writer::tests::settle(&mut app, &writer);
        assert!(!lists_commands(&mut app, handle));

        // A refusal that arrived with About closed shows in the next one.
        app.update_window(handle.into(), |_, window, _| window.remove_window()).unwrap();
        app.run_until_parked();
        let finish = writer.update(&mut app, |writer, cx| writer.hold_selection(status.clone(), cx)).unwrap();
        finish.send(Result::fixture_refused_selection()).unwrap();
        updates::writer::tests::settle(&mut app, &writer);
        let handle = about_with(&mut app, updates::fixture_unconfirmed_status(true));
        assert_eq!(shown(&mut app, handle).0, "Couldn't change the installed version. Nothing was switched.");
        assert!(lists_commands(&mut app, handle));
        handle
            .update(&mut app, |about, _, cx| {
                about.select_refused = false;
                cx.notify();
            })
            .unwrap();
        assert!(!lists_commands(&mut app, handle));

        // A version change that never started was refused as well.
        updates::writer::REFUSE_WRITER.set(true);
        handle.update(&mut app, |about, _, cx| about.select_release(Select::Keep, cx)).unwrap();
        updates::writer::REFUSE_WRITER.set(false);
        assert!(lists_commands(&mut app, handle));
    }

    #[::core::prelude::v1::test]
    fn after_a_restart_about_asks_to_keep_the_version_or_go_back() {
        for (can_roll_back, line, buttons) in [
            (
                true,
                "Try both clients, then keep this version or go back.",
                &["about-keep-version", "about-previous-version"][..],
            ),
            (
                false,
                "Try both clients, then keep this version. The earlier version is missing or changed, so you can't go back.",
                &["about-keep-version"],
            ),
        ] {
            let mut app = TestAppContext::single();
            let handle = about_with(&mut app, updates::fixture_unconfirmed_status(can_roll_back));
            assert_eq!(shown(&mut app, handle), (line.into(), buttons.to_vec()));
            handle.update(&mut app, |about, _, cx| assert!(about.guidance(cx).is_empty())).unwrap();
        }
        // Going back while the newer client still runs leaves a restart to do.
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_unconfirmed_status(true));
        let writer = app.update(updates::writer::writer);
        let status = handle.update(&mut app, |about, _, _| about.status().unwrap()).unwrap();
        let finish = writer.update(&mut app, |writer, cx| writer.hold_selection(status.clone(), cx)).unwrap();
        let rolled_back = updates::apply::Result::fixture_selected(
            updates::apply::Select::Previous,
            &status,
            updates::fixture_restart_status(),
        );
        finish.send(rolled_back).unwrap();
        updates::writer::tests::settle(&mut app, &writer);
        assert_eq!(shown(&mut app, handle), ("The earlier version is installed.".into(), vec!["about-restart"]));
    }

    #[::core::prelude::v1::test]
    fn the_notice_starts_one_check_once_the_install_is_known() {
        let mut app = TestAppContext::single();
        let reading = |app: &mut TestAppContext| {
            let handle = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
                let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
                let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
                about._install_task = Task::ready(());
                about
            });
            app.run_until_parked();
            handle
        };
        let handle = reading(&mut app);
        handle
            .update(&mut app, |about, window, cx| {
                about.check_when_ready(window, cx);
                assert!(about.check.is_none(), "the install is not known yet");
                about.set_install(InstallGuidance::Ready(Arc::new(updates::fixture_status())), window, cx);
                assert!(about.check.is_some(), "the check starts with the status");
                assert!(!about.check_requested);
                // Raising About from the notice again must not restart it.
                let first = about.check.as_ref().unwrap().cancel.flag();
                about.check_when_ready(window, cx);
                assert!(Arc::ptr_eq(&first, &about.check.as_ref().unwrap().cancel.flag()));
                // Drop the check before its helper request can run.
                about.check = None;
            })
            .unwrap();
        app.update_window(handle.into(), |_, window, _| window.remove_window()).unwrap();
        app.run_until_parked();

        // A copy that can't check, a held offer and a running install each stay as they are.
        let handle = reading(&mut app);
        handle
            .update(&mut app, |about, window, cx| {
                about.check_when_ready(window, cx);
                about.set_install(InstallGuidance::Ready(Arc::new(updates::fixture_restart_status())), window, cx);
                assert!(about.check.is_none() && !about.check_requested);

                let status = Arc::new(updates::fixture_status());
                about.install = InstallGuidance::Ready(status.clone());
                about.set_outcome(updates::fixture_offer(status.clone(), Duration::from_secs(60)), cx);
                about.check_when_ready(window, cx);
                assert!(about.check.is_none(), "the offer on screen is still good");
                assert!(matches!(about.outcome, Some(updates::Outcome::Available(_))));

                about.outcome = None;
                about
                    .writer
                    .update(cx, |writer, cx| writer.hold_install("1.2.5", status, cx))
                    .map(std::mem::forget)
                    .unwrap();
                about.check_when_ready(window, cx);
                assert!(about.check.is_none(), "an install is running");
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn open_and_check_raises_the_one_about_and_asks_it_to_check() {
        let mut app = TestAppContext::single();
        let report = || crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
        let about = app.update(|cx| {
            assert!(!is_open(cx));
            open_and_check(report(), Theme::kiln(), cx).unwrap();
            assert!(is_open(cx));
            cx.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap()
        });
        about.update(&mut app, |about, _, _| assert!(about.check_requested)).unwrap();
        app.update(|cx| open_and_check(report(), Theme::kiln(), cx).unwrap());
        assert_eq!(app.windows().len(), 1);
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
                    assert!(about.restart_check.is_none());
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
