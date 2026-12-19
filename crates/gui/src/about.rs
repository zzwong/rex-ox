//! The About Rex Ox window: versions, manual update checks and what's new.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

use crate::{
    ABOUT_REX_OX, DESKTOP_APP_ID, DESKTOP_APP_NAME, RESTART_REX_OX,
    attachments::UndoConsent,
    chrome::{client_frame_insets, frame_corner_radii, frame_resize_clearance, window_frame},
    diagnostics::Report,
    icons::{APP_LOGO, IconName, icon, sized},
    links, scrollbars,
    settings_window::kit::{self, ButtonStyle},
    theme::{Theme, color},
    updates::{self, RunningCopy, presence::Presence, restart::Blocked, writer::Writer},
    workspace::{EditorThemePreview, write_explicit_clipboard},
};

pub(crate) const CHANGELOG_URL: &str =
    concat!("https://github.com/zzwong/rex-ox/blob/main/CHANGELOG.md#", env!("CHANGELOG_ANCHOR"));
pub(crate) const CHANGELOG_LABEL: &str = "What's new";

/// The window, shadow included: the frame gives 20 px a side to the drop
/// shadow, leaving this for what it draws. The window opens at `HEIGHT`,
/// about what an idle install needs, and then takes its content's height,
/// up to `MAX_HEIGHT` or the display's height, as the Mac's About does.
const WIDTH: f32 = 500.0;
const HEIGHT: f32 = 500.0;
const MIN_HEIGHT: f32 = 320.0;
const MAX_HEIGHT: f32 = 720.0;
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
    Command,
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
    /// The content height the window was last sized to. Only a change in
    /// it resizes the window, so a size set by anyone else stands.
    fitted: Option<Pixels>,
    /// The window height the last frame was laid out at. A resize can land
    /// before that frame's bounds are replaced, so the two are read together.
    laid_out: Pixels,
    update_focus: FocusHandle,
    restart_cancel_focus: FocusHandle,
    restart_confirm_focus: FocusHandle,
    install: InstallGuidance,
    _install_task: Task<()>,
    check: Option<Task<()>>,
    outcome: Option<updates::Outcome>,
    /// A failed listing doesn't invalidate an already checked offline offer.
    check_warning: Option<updates::Outcome>,
    expiry: Option<Task<()>>,
    /// The app's install or version change. It outlives this window.
    writer: Entity<Writer>,
    _writer_sub: Subscription,
    /// The writer result this window already took its copy and line from.
    seen_result: u64,
    mutation_message: String,
    /// The terminal command for an update the built-in installer refused.
    refused_command: Option<String>,
    /// `mutation_message` reports a failure.
    failed: bool,
    installed: Option<String>,
    failed_launch: Option<String>,
    offer_generation: u64,
    refresh_required: bool,
    confirm_restart: bool,
    /// The palette request waits for inspection or a check. If the update is
    /// already selected, keep its origin through the restart confirmation.
    relaunch_requested: bool,
    idle_requested: bool,
    confirm_install: bool,
    restart_probe: Option<Task<()>>,
    restart_watch: Option<Task<()>>,
    restart_peer: Option<Blocked>,
    /// Keep the clicked version through inspection, the fallback listing and
    /// any review of a replacement. Only the download hint can go stale.
    notice_check: Option<NoticeCheck>,
}

struct NoticeCheck {
    version: String,
    download: Option<updates::Candidate>,
}

/// What closing About does to the install it shows, said while one runs
/// because the window looks like its owner. `last_window` is About with
/// nothing else open: only an authorized switch can outlive the app.
fn closing_line(last_window: bool) -> (&'static str, &'static str) {
    if last_window {
        ("about-install-quits", "Closing this window quits Rex Ox. The update may stop.")
    } else {
        ("about-install-continues", "You can close this window. The install keeps running.")
    }
}

/// What a finished job leaves for About to show: its line, the command for
/// a refused update, and whether it failed.
fn outcome_of(finished: &updates::writer::Finished) -> (String, Option<String>, bool) {
    (finished.message.clone(), finished.command.clone(), finished.failed)
}

pub(crate) fn downloads_disabled(cx: &mut App) {
    for handle in cx.windows().into_iter().filter_map(|w| w.downcast::<AboutWindow>()) {
        let _ = handle.update(cx, |about, _, cx| {
            if let Some(request) = &mut about.notice_check {
                request.download.take_if(|candidate| candidate.background);
            }
            if matches!(&about.outcome, Some(updates::Outcome::Saved(candidate)) if candidate.background) {
                about.outcome = None;
                about.confirm_install = false;
                about.offer_generation += 1;
                cx.notify();
            }
        });
    }
}

pub(crate) fn listing_changed(version: Option<&str>, cx: &mut App) {
    updates::idle::clear_failure(cx);
    for handle in cx.windows().into_iter().filter_map(|w| w.downcast::<AboutWindow>()) {
        let _ = handle.update(cx, |about, _, cx| {
            if about.outcome.as_ref().and_then(|o| o.offered(Instant::now())).is_some_and(|v| Some(v) != version) {
                about.set_outcome(updates::Outcome::Expired, cx);
            }
            about.accept_prepared(cx);
        });
    }
}

enum InstallGuidance {
    Reading,
    Ready(Arc<RunningCopy>),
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
        let (seen_result, (mutation_message, refused_command, failed)) = writer.update(cx, |writer, _| {
            writer.result_for_new_window().map(|finished| (finished.serial, outcome_of(finished))).unwrap_or_default()
        });
        let running = writer.read(cx).running().map(|job| job.copy().clone());
        let (install, task) = match running {
            Some(copy) => (InstallGuidance::Ready(copy), Task::ready(())),
            None => (InstallGuidance::Reading, Self::read_install(window, cx)),
        };
        Self {
            report,
            theme,
            _editor_theme_sub: editor_theme_sub,
            copied: None,
            focus,
            scroll: ScrollHandle::new(),
            fitted: None,
            laid_out: px(0.0),
            update_focus: cx.focus_handle(),
            restart_cancel_focus: cx.focus_handle(),
            restart_confirm_focus: cx.focus_handle(),
            install,
            _install_task: task,
            check: None,
            outcome: None,
            check_warning: None,
            expiry: None,
            writer,
            _writer_sub: writer_sub,
            seen_result,
            mutation_message,
            refused_command,
            failed,
            installed: None,
            failed_launch: None,
            offer_generation: 0,
            refresh_required: false,
            confirm_restart: false,
            relaunch_requested: false,
            idle_requested: false,
            confirm_install: false,
            restart_probe: None,
            restart_watch: None,
            restart_peer: None,
            notice_check: None,
        }
    }

    fn read_install(window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        let preparing = updates::notice::downloading(cx).is_some() || updates::idle::preparing(cx);
        cx.spawn_in(window, async move |this, cx| {
            let (copy, inspection) = cx
                .background_executor()
                .spawn(async move {
                    let copy = RunningCopy::detect();
                    let inspection = copy.tarball().filter(|_| !preparing).map(updates::coordinator::inspect);
                    (copy, inspection)
                })
                .await;
            let _ = this.update_in(cx, |about, window, cx| {
                if let Some(result) = inspection {
                    about.inspected(result, copy.can_install(), cx);
                }
                about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
            });
        })
    }

    fn inspected(
        &mut self,
        result: std::io::Result<updates::coordinator::Snapshot>,
        selected: bool,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(snapshot) => {
                self.failed_launch = snapshot.recovered;
                if let Some(version) = &self.failed_launch {
                    self.mutation_message =
                        format!("Version {version} didn't open. Rex Ox restored version {}.", snapshot.version);
                    self.failed = true;
                }
                self.installed = Some(snapshot.version);
                if selected {
                    // An old notice cannot vouch for files evicted or replaced since publication.
                    if matches!(self.outcome, Some(updates::Outcome::Saved(_))) {
                        self.outcome = None;
                        self.offer_generation += 1;
                    }
                    let hint = updates::notice::ready(cx);
                    let matches = |candidate: &updates::Candidate| {
                        snapshot.ready.as_ref().is_some_and(|saved| saved.same_download(candidate))
                    };
                    if hint.as_ref().is_some_and(|candidate| !matches(candidate)) {
                        updates::notice::forget_ready(cx);
                        cx.refresh_windows();
                    }
                    // Only the exact download the user clicked can skip the listing.
                    // Keep a replacement until the listing confirms its version.
                    if let Some(request) = &mut self.notice_check
                        && !request.download.as_ref().is_some_and(matches)
                    {
                        request.download = snapshot.ready;
                    } else if let Some(candidate) = snapshot.ready {
                        self.set_outcome(updates::Outcome::Saved(candidate), cx);
                    }
                }
            }
            Err(_) => {
                self.refresh_required = true;
                self.failed = true;
                self.refused_command = None;
                self.mutation_message =
                    "Rex Ox couldn't confirm the installed version. Wait for any installer to finish, then reopen About Rex Ox. If the warning remains, check both clients with --version. After a rollback, use the terminal installer for a release newer than the one you rolled back.".into();
            }
        }
    }

    fn set_install(&mut self, install: InstallGuidance, window: &mut Window, cx: &mut Context<Self>) {
        self.install = install;
        if self.notice_check.is_none() {
            self.accept_prepared(cx);
        }
        self.start_requested_check(window, cx);
        self.offer_relaunch(window, cx);
        cx.notify();
    }

    fn check_when_ready(&mut self, version: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm_install || self.confirm_restart || updates::idle::version(cx).is_some() {
            return;
        }
        let download = updates::notice::ready(cx).filter(|candidate| candidate.version == version);
        // A raised window can outlive its files. While reading, neither the
        // old install button nor a pending listing can act on that offer.
        if matches!(&self.install, InstallGuidance::Ready(copy) if copy.can_install())
            && !self.busy(cx)
            && !self.refresh_required
            && (download.is_some() || matches!(self.outcome, Some(updates::Outcome::Saved(_))))
        {
            self.check = None;
            self.expiry = None;
            self.mutation_message.clear();
            self.refused_command = None;
            self.failed = false;
            self.outcome = None;
            self.offer_generation += 1;
            self.install = InstallGuidance::Reading;
            self._install_task = Self::read_install(window, cx);
            cx.notify();
        }
        self.notice_check = Some(NoticeCheck { version: version.into(), download });
        self.start_requested_check(window, cx);
    }

    fn start_requested_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = &self.notice_check else { return };
        if matches!(self.install, InstallGuidance::Reading) {
            return;
        }
        if self.outcome.as_ref().and_then(|offer| offer.offered(Instant::now())) != Some(&request.version) {
            self.check_updates(window, cx);
        }
        if self.check.is_none() {
            self.notice_check = None;
        }
    }

    fn changed_update(&self) -> Option<(&str, &str)> {
        let clicked = self.notice_check.as_ref()?.version.as_str();
        let offered = self.outcome.as_ref()?.offered(Instant::now())?;
        (clicked != offered).then_some((clicked, offered))
    }

    fn show_update(&mut self, generation: u64, cx: &mut Context<Self>) {
        if generation == self.offer_generation && self.changed_update().is_some() {
            self.notice_check = None;
            self.offer_generation += 1;
            cx.notify();
        }
    }

    fn accept_prepared(&mut self, cx: &mut Context<Self>) {
        if matches!(&self.install, InstallGuidance::Ready(copy) if copy.can_install())
            && self.check.is_none()
            && !self.busy(cx)
            && !self.refresh_required
            && let Some(candidate) = updates::notice::ready(cx)
            && !matches!(&self.outcome, Some(updates::Outcome::Saved(saved)) if saved.same_download(&candidate))
        {
            self.mutation_message.clear();
            self.refused_command = None;
            self.failed = false;
            self.set_outcome(updates::Outcome::Saved(candidate), cx);
        }
    }

    fn request_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.writer.read(cx).running().is_some()
            || self.restart_probe.is_some()
            || self.confirm_restart
            || self.confirm_install
            || updates::idle::version(cx).is_some()
            || self.relaunch_requested
        {
            return;
        }
        self.idle_requested = true;
        self.offer_relaunch(window, cx);
    }

    fn idle_version(&self, copy: &RunningCopy, cx: &App) -> Option<String> {
        if copy.needs_restart() {
            self.installed.clone().or_else(|| self.writer.read(cx).selected_version(copy.tarball()?).map(str::to_owned))
        } else {
            self.outcome.as_ref()?.offered(Instant::now()).map(str::to_owned)
        }
    }

    // Only the palette can ask to discover a release. A button belongs to
    // the exact offer painted in its frame, even before the expiry task runs.
    fn accept_idle(&mut self, generation: u64, version: &str, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(copy) = &self.install else { return };
        if generation != self.offer_generation
            || self.check.is_some()
            || self.busy(cx)
            || self.confirm_install
            || self.confirm_restart
            || self.restart_probe.is_some()
            || self.refresh_required
            || self.changed_update().is_some()
            || updates::idle::version(cx).is_some()
        {
            return;
        }
        let Some(current) = self.idle_version(copy, cx) else {
            if copy.can_install() {
                self.set_outcome(updates::Outcome::Expired, cx);
            }
            return;
        };
        if current == version {
            self.schedule_idle(copy.clone(), current, window, cx);
        }
    }

    fn offer_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(copy) = &self.install else { return };
        if self.check.is_some() {
            return;
        }
        self.idle_requested = false;
        if !copy.can_relaunch() || self.refresh_required || self.changed_update().is_some() {
            return;
        }
        if let Some(version) = self.idle_version(copy, cx).or_else(|| updates::notice::downloading(cx)) {
            self.schedule_idle(copy.clone(), version, window, cx);
        } else if copy.can_install() {
            self.idle_requested = true;
            self.check_updates(window, cx);
        }
    }

    fn schedule_idle(&mut self, copy: Arc<RunningCopy>, version: String, window: &mut Window, cx: &mut Context<Self>) {
        let pinned = match &self.outcome {
            Some(updates::Outcome::Saved(candidate)) => Some(candidate.clone()),
            _ => None,
        };
        updates::idle::request(copy, version, pinned, cx);
        self.offer_generation += 1;
        if updates::idle::version(cx).is_some() {
            self.update_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn cancel_idle(&mut self, generation: u64, window: &mut Window, cx: &mut Context<Self>) {
        if updates::idle::status(cx).is_none_or(|(id, _)| id != generation) {
            return;
        }
        updates::idle::skip(cx);
        self.offer_generation += 1;
        if !self.busy(cx) {
            self.refresh_required = false;
            self.install = InstallGuidance::Reading;
            self._install_task = Self::read_install(window, cx);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn request_relaunch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy(cx) || self.restart_probe.is_some() || self.confirm_restart || self.confirm_install {
            return;
        }
        // The one-shot request may have finished preparing or taken ownership
        // of a background download since this window read the cache.
        if let Some(candidate) = updates::idle::ready(cx) {
            self.set_outcome(updates::Outcome::Saved(candidate), cx);
        }
        updates::idle::cancel(cx);
        self.idle_requested = false;
        self.notice_check = None;
        self.relaunch_requested = true;
        self.offer_relaunch(window, cx);
    }

    fn offer_relaunch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.idle_requested {
            return self.offer_idle(window, cx);
        }
        let InstallGuidance::Ready(copy) = &self.install else { return };
        if !self.relaunch_requested || self.check.is_some() {
            return;
        }
        self.relaunch_requested = false;
        if !copy.can_relaunch() || self.refresh_required || self.busy(cx) {
            return;
        }
        if copy.needs_restart() {
            self.restart_rex(window, cx);
            self.relaunch_requested = self.confirm_restart;
        } else if self.outcome.as_ref().is_some_and(|o| o.offered(Instant::now()).is_some()) {
            self.offer_generation += 1;
            self.confirm_install = true;
            self.restart_cancel_focus.focus(window, cx);
            cx.notify();
        } else {
            self.relaunch_requested = true;
            self.check_updates(window, cx);
        }
    }

    fn busy(&self, cx: &App) -> bool {
        self.writer.read(cx).running().is_some()
            || updates::notice::downloading(cx).is_some()
            || updates::idle::preparing(cx)
    }

    fn writer_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let writer = self.writer.read(cx);
        let result = writer
            .finished()
            .filter(|finished| finished.serial != self.seen_result)
            .map(|finished| (finished.serial, finished.copy.clone(), outcome_of(finished), finished.refresh_required));
        if let Some((serial, copy, (message, command, failed), refresh_required)) = result {
            self.seen_result = serial;
            self.install = InstallGuidance::Ready(copy);
            self.mutation_message = message;
            self.refused_command = command;
            self.failed = failed;
            self.installed = None;
            self.refresh_required = refresh_required;
            self.focus.focus(window, cx);
        } else if self.busy(cx) && self.update_focus.is_focused(window) {
            // The buttons that had focus are disabled while a job runs.
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn check_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(copy) = &self.install else { return };
        if self.confirm_install || self.check.is_some() || self.busy(cx) || self.refresh_required || !copy.can_install()
        {
            return;
        }
        if updates::idle::version(cx).is_some() {
            return;
        }
        updates::idle::cancel(cx);
        let check = updates::check();
        let task = cx.spawn_in(window, async move |this, cx| {
            let outcome = cx.background_executor().spawn(async move { check() }).await;
            let _ = this.update_in(cx, |about, window, cx| {
                about.check = None;
                about.check_warning = None;
                match &outcome {
                    updates::Outcome::Available { version, .. } => updates::notice::observed(Some(version), cx),
                    updates::Outcome::Current => updates::notice::observed(None, cx),
                    _ => (),
                }
                let offered = outcome.offered(Instant::now());
                if let Some(version) = offered.filter(|v| Some(*v) == about.failed_launch.as_deref()) {
                    about.mutation_message = format!("Version {version} didn't open. Wait for a newer release.");
                    about.failed = true;
                    about.relaunch_requested = false;
                    about.idle_requested = false;
                    about.notice_check = None;
                    cx.notify();
                    return;
                }
                about.relaunch_requested &= offered.is_some();
                about.idle_requested &= offered.is_some();
                // A download may also have finished while the listing was in flight.
                about.accept_prepared(cx);
                // A failed listing says nothing about the inspected replacement.
                // Keep it and the clicked version together for a retry.
                let retry = outcome.failed() && about.notice_check.as_ref().is_some_and(|r| r.download.is_some());
                let inspected = about
                    .notice_check
                    .as_mut()
                    .and_then(|request| request.download.take_if(|candidate| offered == Some(&candidate.version)));
                let outcome = inspected.map_or(outcome, updates::Outcome::Saved);
                match &about.outcome {
                    Some(updates::Outcome::Saved(_)) if outcome.failed() => about.check_warning = Some(outcome),
                    Some(updates::Outcome::Saved(candidate))
                        if outcome.offered(Instant::now()) == Some(&candidate.version) => {}
                    _ => about.set_outcome(outcome, cx),
                }
                if !retry && about.changed_update().is_none() {
                    about.notice_check = None;
                }
                about.offer_relaunch(window, cx);
                cx.notify();
            });
        });
        // The button is disabled while the check runs, so focus moves to the window.
        if self.update_focus.is_focused(window) {
            self.focus.focus(window, cx);
        }
        self.expiry = None;
        if !matches!(self.outcome, Some(updates::Outcome::Saved(_))) {
            self.check_warning = None;
            self.outcome = None;
        }
        self.mutation_message.clear();
        self.refused_command = None;
        self.failed = false;
        self.writer.update(cx, |writer, cx| writer.forget_result(cx));
        self.check = Some(task);
        cx.notify();
    }

    fn set_outcome(&mut self, outcome: updates::Outcome, cx: &mut Context<Self>) {
        // A background result must never inherit consent for the previous offer.
        self.confirm_install = false;
        self.check_warning = None;
        self.offer_generation += 1;
        self.expiry = outcome.expires_at().map(|deadline| {
            let timer = cx.background_executor().timer(deadline.saturating_duration_since(Instant::now()));
            cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |about, cx| {
                    about.notice_check = None;
                    about.offer_generation += 1;
                    about.confirm_install = false;
                    about.outcome = Some(updates::Outcome::Expired);
                    cx.notify();
                });
            })
        });
        self.outcome = Some(outcome);
        cx.notify();
    }

    fn install_update(&mut self, generation: u64, cx: &mut Context<Self>) {
        self.start_install(generation, false, cx);
    }

    fn start_install(&mut self, generation: u64, relaunch: bool, cx: &mut Context<Self>) {
        if generation != self.offer_generation
            || relaunch != self.confirm_install
            || self.changed_update().is_some()
            || updates::idle::version(cx).is_some()
        {
            return;
        }
        let consent = UndoConsent::through_now();
        if relaunch && (self.restart_peer.is_some() || updates::restart::blocked_with(consent, cx).is_some()) {
            return;
        }
        let InstallGuidance::Ready(copy) = &self.install else { return };
        if self.check.is_some() || self.busy(cx) || self.refresh_required || !copy.can_install() {
            return;
        }
        self.confirm_install = false;
        let Some(outcome) = self.outcome.take() else { return };
        let Some(version) = outcome.offered(Instant::now()).map(str::to_owned) else {
            self.set_outcome(updates::Outcome::Expired, cx);
            return;
        };
        self.expiry = None;
        let copy = copy.clone();
        let pinned = match outcome {
            updates::Outcome::Saved(candidate) => Some(candidate),
            _ => None,
        };
        updates::idle::cancel(cx);
        let started = self.writer.update(cx, |writer, cx| {
            writer.install(copy, version, pinned, relaunch.then_some(updates::writer::Relaunch::Now(consent)), cx)
        });
        if started.is_ok() {
            // A failed recheck can discard the pinned set. A retry must not reuse that hint.
            updates::notice::forget_ready(cx);
        }
        self.failed = started.is_err();
        self.mutation_message = started.err().unwrap_or_default().into();
        self.refused_command = None;
        cx.notify();
    }

    fn roll_back(&mut self, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(copy) = &self.install else { return };
        if self.confirm_install
            || self.confirm_restart
            || self.restart_probe.is_some()
            || self.check.is_some()
            || self.busy(cx)
            || self.refresh_required
            || !copy.can_roll_back()
        {
            return;
        }
        self.notice_check = None;
        self.outcome = None;
        self.expiry = None;
        let copy = copy.clone();
        updates::idle::cancel(cx);
        let started = self.writer.update(cx, |writer, cx| writer.roll_back(copy, cx));
        self.failed = started.is_err();
        self.mutation_message = started.err().unwrap_or_default().into();
        self.refused_command = None;
        cx.notify();
    }

    fn restart_rex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(copy) = &self.install else { return };
        if self.confirm_restart
            || self.restart_peer.is_some()
            || self.restart_probe.is_some()
            || self.busy(cx)
            || self.refresh_required
            || !copy.needs_restart()
        {
            return;
        }
        updates::idle::cancel(cx);
        self.confirm_restart = true;
        self.restart_cancel_focus.focus(window, cx);
        cx.notify();
    }

    fn cancel_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_restart = false;
        self.relaunch_requested = false;
        self.confirm_install = false;
        self.update_focus.focus(window, cx);
        cx.notify();
    }

    fn restart_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let InstallGuidance::Ready(copy) = &self.install else { return };
        if !self.confirm_restart
            || self.restart_peer.is_some()
            || self.busy(cx)
            || self.refresh_required
            || !copy.needs_restart()
            || self.restart_probe.is_some()
        {
            return;
        }
        let Some(tarball) = copy.tarball().cloned() else { return };
        let consent = UndoConsent::through_now();
        if updates::restart::blocked_with(consent, cx).is_some() {
            return;
        }
        self.confirm_restart = false;
        let combined = std::mem::take(&mut self.relaunch_requested);
        self.focus.focus(window, cx);
        let presence = cx.try_global::<Presence>().cloned().unwrap_or_default();
        let probe = cx.background_executor().spawn(async move {
            let plan = updates::restart::Plan::probe(&tarball, combined);
            let reservation = presence.reserve(&tarball.data);
            (tarball, plan, reservation)
        });
        self.restart_probe = Some(cx.spawn_in(window, async move |this, cx| {
            let (tarball, plan, reservation) = probe.await;
            let _ = this.update_in(cx, |about, _, cx| {
                about.restart_probe = None;
                if about.busy(cx) || about.refresh_required {
                    return;
                }
                match reservation {
                    Err(blocker) => about.restart_peer = Some(blocker),
                    Ok(reservation) => {
                        let result = plan
                            .ok_or("Could not check the installed version. Close and reopen Rex Ox.")
                            .and_then(|plan| updates::restart::start(&tarball, plan, reservation, consent, cx));
                        if let Err(message) = result {
                            about.mutation_message = message.into();
                            about.failed = true;
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Sizes the window to the content laid out in the last frame, so a
    /// short state leaves no empty band and a long one doesn't scroll.
    fn fit_height(&mut self, window: &mut Window, cx: &App) {
        let Some(content) = self.scroll.bounds_for_item(0) else { return };
        let height = content.size.height;
        if height <= px(0.0) || self.fitted == Some(height) {
            return;
        }
        self.fitted = Some(height);
        let viewport = window.viewport_size();
        // The title bar and the frame's insets sit outside the scrolling area.
        let chrome = self.laid_out - self.scroll.bounds().size.height;
        let screen = window.display(cx).map(|display| display.visible_bounds().size.height);
        let max = screen.map_or(px(MAX_HEIGHT), |screen| screen.min(px(MAX_HEIGHT)));
        let target = (chrome + height).ceil().min(max).max(px(MIN_HEIGHT));
        if (target - viewport.height).abs() >= px(1.0) {
            window.resize(size(viewport.width, target));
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
            Copied::Command => {
                let Some(command) = self.refused_command.clone() else { return };
                command
            }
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
        if escape && (self.confirm_restart || self.confirm_install) {
            self.cancel_restart(window, cx);
            cx.stop_propagation();
        } else if escape || close {
            window.remove_window();
            cx.stop_propagation();
        } else if crate::a11y::dialog_tab(ev, &self.focus, window, cx) {
            cx.notify();
        }
    }

    /// The advice for a copy About can't update itself.
    fn guidance(&self, cx: &App) -> &'static str {
        match &self.install {
            InstallGuidance::Reading => "Checking how this copy was installed…",
            // The advice is for the install as the job found it.
            InstallGuidance::Ready(_) if self.busy(cx) => "",
            InstallGuidance::Ready(copy) => copy.guidance(),
        }
    }

    /// The update card's line for a running job, its result, or the
    /// installed version's next step.
    fn update_line(&self, copy: &RunningCopy, cx: &App) -> String {
        let writer = self.writer.read(cx);
        if let Some(job) = writer.running() {
            return job.message();
        }
        let restart =
            copy.tarball().filter(|_| copy.needs_restart() && !self.refresh_required).map(|tarball| {
                match self.installed.as_deref().or_else(|| writer.selected_version(tarball)) {
                    Some(version) => {
                        format!(
                            "Version {version} is installed. {RESTART_REX_OX} to use it. Your sessions keep running."
                        )
                    }
                    None => {
                        format!("Another version is installed. {RESTART_REX_OX} to use it. Your sessions keep running.")
                    }
                }
            });
        restart
            .into_iter()
            .chain([self.mutation_message.clone()])
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    // The buttons act on the current offer, even when inspection also
    // reports a previous launch failure. Keep that history in the detail.
    fn result_status(&self, icon: IconName, tone: Tone, message: String) -> Status {
        if matches!(&self.install, InstallGuidance::Ready(copy) if copy.can_install())
            && !self.refresh_required
            && let Some((title, _)) = self.outcome.as_ref().and_then(|offer| offer.headline(Instant::now()))
        {
            return Status { icon, tone, line: format!("{title}. {message}"), title, detail: message };
        }
        Status::line(icon, tone, message)
    }

    /// What the update card's main row says, and how its icon marks it.
    fn status(&self, cx: &App) -> Status {
        if let Some((_, mut line)) = updates::idle::status(cx) {
            if self.failed_launch.is_some() && !self.mutation_message.is_empty() {
                line.push(' ');
                line.push_str(&self.mutation_message);
            }
            return Status::line(IconName::Clock, Tone::Accent, line);
        }
        if let Some(reason) = updates::idle::failure(cx) {
            return self.result_status(IconName::CircleAlert, Tone::Bad, reason.into());
        }
        let InstallGuidance::Ready(copy) = &self.install else {
            return Status::advice(IconName::Clock, self.guidance(cx));
        };
        if let Some(job) = self.writer.read(cx).running() {
            let (icon, tone) =
                if job.installing() { (IconName::Download, Tone::Accent) } else { (IconName::RotateCcw, Tone::Quiet) };
            return Status::line(icon, tone, job.message());
        }
        if let Some(version) = updates::notice::downloading(cx) {
            return Status::line(IconName::Download, Tone::Accent, format!("Downloading version {version}…"));
        }
        let line = self.update_line(copy, cx);
        if !line.is_empty() {
            let (icon, tone) = if self.failed || self.refresh_required {
                (IconName::CircleAlert, Tone::Bad)
            } else if copy.needs_restart() {
                (IconName::RotateCcw, Tone::Accent)
            } else {
                (IconName::Check, Tone::Good)
            };
            return self.result_status(icon, tone, line);
        }
        if self.check.is_some() {
            let mut status = Status::line(IconName::Hourglass, Tone::Quiet, "Checking for updates…".into());
            if let Some(outcome) = &self.outcome
                && let Some((title, detail)) = outcome.headline(Instant::now())
            {
                status.title = title;
                status.detail = self.check_warning.as_ref().map_or(detail, updates::Outcome::message);
            }
            return status;
        }
        if let Some((clicked, offered)) = self.changed_update() {
            return Status::line(
                IconName::CircleAlert,
                Tone::Accent,
                format!("The update changed. You chose version {clicked}. Version {offered} is now available."),
            );
        }
        if let Some(outcome) = &self.outcome {
            if let Some((title, detail)) = outcome.headline(Instant::now()) {
                if let Some(warning) = &self.check_warning {
                    let detail = warning.message();
                    let line = format!("{title}. {detail}");
                    return Status { icon: IconName::CircleAlert, tone: Tone::Bad, line, title, detail };
                }
                return Status { icon: IconName::Download, tone: Tone::Accent, line: outcome.message(), title, detail };
            }
            let (icon, tone) = if outcome.failed() {
                (IconName::CircleAlert, Tone::Bad)
            } else if outcome.current() {
                (IconName::Check, Tone::Good)
            } else {
                (IconName::Clock, Tone::Quiet)
            };
            return Status::line(icon, tone, outcome.message());
        }
        if copy.can_install() {
            return Status {
                line: String::new(),
                ..Status::advice(IconName::Download, "Rex Ox can update this copy.")
            };
        }
        let icon = if matches!(**copy, RunningCopy::Source) { IconName::Code } else { IconName::Package };
        Status::advice(icon, copy.guidance())
    }

    fn controls(&self, cx: &mut App) -> Controls {
        let InstallGuidance::Ready(copy) = &self.install else { return Controls::default() };
        let job = self.writer.read(cx).running();
        let busy = self.busy(cx) || self.restart_probe.is_some();
        // While a job runs, the installed version is in flux.
        let restart = copy.needs_restart() && !self.refresh_required && !busy;
        Controls {
            busy,
            installing: job.is_some_and(|job| job.installing()),
            restart,
            blocked: (restart || self.confirm_install)
                .then(|| updates::restart::blocked_with(UndoConsent::through_now(), cx).or(self.restart_peer))
                .flatten(),
            previous: copy.can_roll_back() && !self.refresh_required,
            check: copy.can_install() && !busy && !self.refresh_required && !self.confirm_install,
            checking: self.check.is_some(),
            offered: self.outcome.as_ref().is_some_and(|outcome| outcome.offered(Instant::now()).is_some()),
            review: self.changed_update().is_some(),
            refused: self.refused_command.is_some() && !busy,
        }
    }

    fn render_updates(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let controls = self.controls(cx);
        let watch = (controls.restart || self.confirm_install) && updates::idle::version(cx).is_none();
        if watch && self.restart_watch.is_none() {
            // A peer can exit or a transfer can finish without invalidating About.
            let presence = cx.try_global::<Presence>().cloned();
            let mut previous = (controls.blocked, cx.windows().len());
            self.restart_watch = Some(cx.spawn(async move |this, cx| {
                loop {
                    let presence = presence.clone();
                    let peer = cx.background_executor().spawn(async move { presence.and_then(|p| p.blocker()) }).await;
                    if this
                        .update(cx, |about, cx| {
                            about.restart_peer = peer;
                            let next = (
                                updates::restart::blocked_with(UndoConsent::through_now(), cx).or(peer),
                                cx.windows().len(),
                            );
                            if next != previous {
                                previous = next;
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                }
            }));
        } else if !watch {
            self.restart_watch = None;
            self.restart_peer = None;
        }
        let mut rows = vec![self.render_status(&controls, theme, cx)];
        rows.extend(self.render_command(&controls, theme));
        rows.extend(self.render_confirm(&controls, theme, cx));
        rows.extend(self.render_footer(&controls, theme, cx));
        kit::card(theme, rows).w_full().into_any_element()
    }

    fn render_status(&self, c: &Controls, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let status = self.status(cx);
        let muted = color(theme.muted);
        let focus_ring = color(theme.text);
        let closing = (c.installing && updates::idle::version(cx).is_none())
            .then(|| closing_line(crate::workspace::last_window_quits(cx)));
        let title = if status.title.is_empty() { "Updates".into() } else { status.title };
        let text = div()
            .id("about-update-status")
            .role(Role::Status)
            .aria_label(status.line)
            .a11y_synthetic_children(|tree| tree.parent_node().set_live(accesskit::Live::Polite))
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child(title))
            .children(
                (!status.detail.is_empty()).then(|| div().text_size(px(11.5)).text_color(muted).child(status.detail)),
            )
            .children(closing.map(|(selector, line)| {
                div().debug_selector(move || selector.into()).text_size(px(11.5)).text_color(muted).child(line)
            }));

        let action = if let Some((generation, _)) = updates::idle::status(cx) {
            Some(
                kit::dialog_button(
                    "about-cancel-idle",
                    "Cancel",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(move |about, _, window, cx| about.cancel_idle(generation, window, cx)),
                )
                .map_element(|d| {
                    crate::bounds::watching(d, "about-cancel-idle")
                        .debug_selector(|| "about-cancel-idle".into())
                        .track_focus(&self.update_focus.clone().tab_stop(true))
                        .focus_visible(move |d| d.border_color(focus_ring))
                })
                .into_any_element(),
            )
        } else if c.restart && !self.confirm_restart {
            let enabled = c.blocked.is_none();
            let reason = c.blocked.map(Blocked::reason);
            Some(
                kit::dialog_button(
                    "about-restart",
                    RESTART_REX_OX,
                    ButtonStyle::Primary,
                    enabled,
                    theme,
                    cx.listener(|about, _, window, cx| about.restart_rex(window, cx)),
                )
                .map_element(|d| {
                    crate::bounds::watching(d, "about-restart")
                        .debug_selector(|| "about-restart".into())
                        .track_focus(&self.update_focus.clone().tab_stop(enabled))
                        .focus_visible(move |d| d.border_color(focus_ring))
                        .when_some(reason, |d, reason| d.aria_description(reason))
                })
                .into_any_element(),
            )
        } else if c.check && c.offered {
            let generation = self.offer_generation;
            let review = c.review;
            let (id, label) =
                if review { ("about-show-update", "Show update") } else { ("about-install-update", "Install update") };
            Some(
                kit::dialog_button(
                    id,
                    label,
                    ButtonStyle::Primary,
                    !c.checking,
                    theme,
                    cx.listener(move |about, _, _, cx| {
                        if review {
                            about.show_update(generation, cx);
                        } else {
                            about.install_update(generation, cx);
                        }
                    }),
                )
                .map_element(|d| {
                    crate::bounds::watching(d, id)
                        .debug_selector(move || id.into())
                        .track_focus(&self.update_focus.clone().tab_stop(!c.checking))
                        .focus_visible(move |d| d.border_color(focus_ring))
                })
                .into_any_element(),
            )
        } else if c.check {
            let running = c.checking;
            Some(
                kit::dialog_button(
                    "about-check-updates",
                    "Check for updates",
                    ButtonStyle::Primary,
                    !running,
                    theme,
                    cx.listener(|about, _, window, cx| about.check_updates(window, cx)),
                )
                .map_element(|d| {
                    crate::bounds::watching(d, "about-check-updates")
                        .debug_selector(|| "about-check-updates".into())
                        .when(!running, |d| d.track_focus(&self.update_focus.clone().tab_stop(true)))
                        .focus_visible(move |d| d.border_color(focus_ring))
                })
                .into_any_element(),
            )
        } else {
            None
        };
        let blocked = c
            .blocked
            .filter(|_| !self.confirm_restart && updates::idle::version(cx).is_none())
            .map(|blocked| blocked_line(blocked, theme));

        div()
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .size(px(30.0))
                    .flex_shrink_0()
                    .rounded(px(8.0))
                    .bg(kit::control_bg(theme))
                    .border_1()
                    .border_color(kit::hairline(theme))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(sized(status.icon, 16.0).text_color(status.tone.color(theme))),
            )
            .child(text)
            .children(action.map(|action| {
                div().flex_shrink_0().flex().flex_col().items_end().gap(px(4.0)).child(action).children(blocked)
            }))
            .into_any_element()
    }

    /// The terminal command for a copy About can't update, or for an update
    /// the built-in installer refused, across the card's whole width.
    fn render_command(&self, c: &Controls, theme: &Theme) -> Option<AnyElement> {
        let command = match &self.install {
            InstallGuidance::Ready(copy) => copy.update_command().map(str::to_owned),
            InstallGuidance::Reading => None,
        }
        .or(self.refused_command.clone().filter(|_| c.refused))?;
        Some(
            div()
                .px(px(14.0))
                .py(px(10.0))
                .child(
                    div()
                        .debug_selector(|| "about-update-command".into())
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(kit::well_bg(theme))
                        .border_1()
                        .border_color(kit::hairline(theme))
                        .font_family("monospace")
                        .text_size(px(11.0))
                        .text_color(color(theme.muted))
                        .child(command),
                )
                .into_any_element(),
        )
    }

    /// The restart's confirmation, in a row of its own so that a second
    /// click on **Restart Rex Ox** can't land on **Restart now**.
    fn render_confirm(&self, c: &Controls, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let install = self.confirm_install;
        let generation = self.offer_generation;
        if !install && !(c.restart && self.confirm_restart) {
            return None;
        }
        let count = crate::workspace::workspace_windows(cx)
            .into_iter()
            .filter(|handle| handle.read(cx).is_ok_and(|ws| !ws.is_quick_terminal()))
            .count();
        let enabled = c.blocked.is_none();
        let focus_ring = color(theme.text);
        let buttons = div()
            .flex()
            .justify_end()
            .gap(px(6.0))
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
                        // Show the safe default before this window has received keyboard input.
                        .focus(move |d| d.border_color(focus_ring))
                }),
            )
            .child(
                kit::dialog_button(
                    "about-restart-confirm",
                    if install { "Install and relaunch" } else { "Restart now" },
                    ButtonStyle::Primary,
                    enabled,
                    theme,
                    cx.listener(move |about, _, window, cx| {
                        if install {
                            about.start_install(generation, true, cx);
                        } else {
                            about.restart_now(window, cx);
                        }
                    }),
                )
                .map_element(|d| {
                    crate::bounds::watching(d, "about-restart-confirm")
                        .debug_selector(|| "about-restart-confirm".into())
                        .track_focus(&self.restart_confirm_focus.clone().tab_stop(enabled))
                        .focus_visible(move |d| d.border_color(focus_ring))
                }),
            );
        Some(
            div()
                .px(px(14.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(div().text_size(px(12.0)).child(if install {
                    let version = self.outcome.as_ref()?.offered(Instant::now())?;
                    div().debug_selector(|| "about-confirm-install".into()).child(format!(
                        "Install version {version} and reopen your workspace windows? Your sessions keep running."
                    ))
                } else if count > 1 {
                    div()
                        .debug_selector(|| "about-restart-workspaces".into())
                        .child(format!("Restart Rex Ox and reopen all {count} workspaces? Your sessions keep running."))
                } else {
                    div().child("Restart now? Your sessions keep running.")
                }))
                .child(
                    div()
                        .debug_selector(|| "about-undo-warning".into())
                        .text_size(px(12.0))
                        .child("Restarting clears Undo Close history in all workspaces."),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(4.0))
                        .child(buttons)
                        .children(c.blocked.map(|blocked| blocked_line(blocked, theme))),
                )
                .into_any_element(),
        )
    }

    /// The card's quiet last row: the secondary actions, and how this copy
    /// was installed.
    fn render_footer(&self, c: &Controls, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let InstallGuidance::Ready(copy) = &self.install else { return None };
        let focus_ring = color(theme.text);
        let mut buttons: Vec<AnyElement> = Vec::new();
        let idle = updates::idle::status(cx).map(|(id, _)| id);
        if c.restart && !self.confirm_restart {
            buttons.push(
                kit::dialog_button(
                    "about-restart-later",
                    "Later",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(move |_, _, window, cx| {
                        if updates::idle::status(cx).map(|(id, _)| id) != idle {
                            return;
                        }
                        updates::idle::skip(cx);
                        window.remove_window();
                    }),
                )
                .map_element(|d| d.debug_selector(|| "about-restart-later".into()))
                .into_any_element(),
            );
        }
        let waiting = idle.is_some();
        if !waiting
            && updates::idle::failure(cx).is_none()
            && (c.check && c.offered && !c.review || c.restart && !self.confirm_restart)
            && copy.can_relaunch()
            && let Some(version) = self.idle_version(copy, cx)
        {
            let generation = self.offer_generation;
            buttons.push(
                kit::dialog_button(
                    "about-idle",
                    "Relaunch when Idle",
                    ButtonStyle::Neutral,
                    !c.checking,
                    theme,
                    cx.listener(move |about, _, window, cx| about.accept_idle(generation, &version, window, cx)),
                )
                .map_element(|d| {
                    crate::bounds::watching(d, "about-idle")
                        .debug_selector(|| "about-idle".into())
                        .focus_visible(move |d| d.border_color(focus_ring))
                })
                .into_any_element(),
            );
        }
        if !waiting && c.previous && !c.installing && !self.confirm_restart && !self.confirm_install {
            buttons.push(
                kit::dialog_button(
                    "about-previous-version",
                    "Use previous version",
                    ButtonStyle::Neutral,
                    !c.busy && !c.checking,
                    theme,
                    cx.listener(|about, _, _, cx| about.roll_back(cx)),
                )
                .map_element(|d| {
                    crate::bounds::watching(d, "about-previous-version")
                        .debug_selector(|| "about-previous-version".into())
                })
                .into_any_element(),
            );
        }
        if !waiting && c.check && c.offered && !c.review {
            buttons.push(
                kit::dialog_button(
                    "about-check-updates",
                    "Check again",
                    ButtonStyle::Neutral,
                    !c.checking,
                    theme,
                    cx.listener(|about, _, window, cx| about.check_updates(window, cx)),
                )
                .map_element(|d| {
                    d.debug_selector(|| "about-check-updates".into()).focus_visible(move |d| d.border_color(focus_ring))
                })
                .into_any_element(),
            );
        }
        if c.refused {
            buttons.push(
                kit::dialog_button(
                    "about-copy-update-command",
                    "Copy update command",
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(|about, _, _, cx| about.copy(Copied::Command, cx)),
                )
                .map_element(|d| d.debug_selector(|| "about-copy-update-command".into()))
                .into_any_element(),
            );
        }
        let method = copy.install_method();
        let caption = format!("Install method: {method}");
        Some(
            div()
                .px(px(14.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .when(!buttons.is_empty(), |d| d.child(div().flex().flex_wrap().gap(px(6.0)).children(buttons)))
                .child(
                    div().id("about-install-method").text_size(px(11.0)).text_color(color(theme.muted)).child(caption),
                )
                .into_any_element(),
        )
    }

    fn render_changelog(&self, theme: &Theme) -> AnyElement {
        div()
            .id("about-changelog")
            .role(Role::Link)
            .aria_label(CHANGELOG_LABEL)
            .text_size(px(12.0))
            .text_color(color(theme.accent))
            .cursor_pointer()
            .hover(|d| d.underline())
            .on_click(|_, _, cx| {
                links::open(CHANGELOG_URL, cx);
            })
            .child(CHANGELOG_LABEL)
            .into_any_element()
    }
}

/// Which update controls the card shows, from the facts the actions
/// themselves check.
#[derive(Default)]
struct Controls {
    /// An install or a version change is running.
    busy: bool,
    installing: bool,
    restart: bool,
    blocked: Option<Blocked>,
    previous: bool,
    /// **Check for updates** or **Install update** belongs in the card.
    check: bool,
    checking: bool,
    offered: bool,
    review: bool,
    refused: bool,
}

#[derive(Clone, Copy)]
enum Tone {
    Quiet,
    Accent,
    Good,
    Bad,
}

impl Tone {
    fn color(self, theme: &Theme) -> Hsla {
        color(match self {
            Self::Quiet => theme.muted,
            Self::Accent => theme.accent,
            Self::Good => theme.ok,
            Self::Bad => theme.danger,
        })
    }
}

/// The update card's main row.
struct Status {
    icon: IconName,
    tone: Tone,
    /// The whole line, for screen readers.
    line: String,
    title: String,
    detail: String,
}

impl Status {
    /// Heads the row with the line's first sentence, as the Mac's update
    /// rows head theirs, and puts the rest under it.
    fn line(icon: IconName, tone: Tone, line: String) -> Self {
        let (title, detail) = match line.split_once(". ") {
            Some((first, rest)) => (first.to_owned(), rest.to_owned()),
            None => (line.strip_suffix('.').unwrap_or(&line).to_owned(), String::new()),
        };
        Self { icon, tone, line, title, detail }
    }

    /// Advice runs to a sentence or two, too long to head the row.
    fn advice(icon: IconName, advice: &str) -> Self {
        Self { icon, tone: Tone::Quiet, line: advice.into(), title: "Updates".into(), detail: advice.into() }
    }
}

/// Why the restart button is disabled, short enough to sit under it. The
/// whole reason is its tooltip.
fn blocked_line(blocked: Blocked, theme: &Theme) -> AnyElement {
    crate::bounds::watching(div(), "about-restart-blocked")
        .id("about-restart-blocked")
        .debug_selector(|| "about-restart-blocked".into())
        .text_size(px(11.0))
        .text_color(color(theme.muted))
        .whitespace_nowrap()
        .tooltip(kit::text_tooltip(blocked.reason().into(), theme))
        .child(blocked.brief())
        .into_any_element()
}

impl Render for AboutWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = EditorThemePreview::get(cx).unwrap_or(&self.theme).clone();
        let decorations = window.window_decorations();
        let insets = client_frame_insets(decorations);
        let radii = frame_corner_radii(decorations);
        let Edges { right: resize_right, bottom: resize_bottom, .. } = frame_resize_clearance(decorations);
        let muted = color(theme.muted);

        self.laid_out = window.viewport_size().height;
        // The content's height is known once the frame is laid out.
        cx.on_next_frame(window, |about, window, cx| about.fit_height(window, cx));

        // The confirmation takes the caption's line for a moment, so copying
        // doesn't resize the window.
        let caption = match self.copied {
            Some((which, _)) => div()
                .flex()
                .justify_center()
                .items_center()
                .gap(px(5.0))
                .child(sized(IconName::Check, 13.0).text_color(color(theme.ok)))
                .child(match which {
                    Copied::Version => "Copied version info",
                    Copied::Debug => "Copied debug info",
                    Copied::Command => "Copied update command",
                }),
            None => div().child("Unofficial client for Rex. Not affiliated with or endorsed by Superlogical."),
        };

        let close = cx.listener(|_, _, window: &mut Window, _| window.remove_window());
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
            .child(title_bar(None, "about-close", &theme, close, window, cx))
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
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .pl(px(24.0))
                                    .pr(px(24.0) - resize_right)
                                    .pt(px(4.0))
                                    .pb(px(18.0) - resize_bottom)
                                    .child(img(APP_LOGO).size(px(88.0)).flex_shrink_0())
                                    .child(
                                        div()
                                            .mt(px(14.0))
                                            .text_size(px(16.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(DESKTOP_APP_NAME),
                                    )
                                    .child(
                                        div()
                                            .mt(px(4.0))
                                            .text_size(px(12.5))
                                            .child(format!("Version {}", self.report.version_only())),
                                    )
                                    .child(
                                        div()
                                            .debug_selector(|| "about-libghostty-vt".into())
                                            .mt(px(1.0))
                                            .text_size(px(12.0))
                                            .text_color(muted)
                                            .child(library_line()),
                                    )
                                    .child(
                                        div()
                                            .mt(px(1.0))
                                            .text_size(px(12.0))
                                            .text_color(muted)
                                            .child(format!("Rex Server {}", self.report.server_version())),
                                    )
                                    .child(div().mt(px(6.0)).child(self.render_changelog(&theme)))
                                    .child(
                                        div()
                                            .mt(px(20.0))
                                            .w_full()
                                            .flex_shrink_0()
                                            .child(self.render_updates(&theme, cx)),
                                    )
                                    .child(
                                        div()
                                            .mt(px(16.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(kit::icon_button(
                                                "about-copy-version",
                                                IconName::Copy,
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
                                    .child(
                                        caption
                                            .mt(px(14.0))
                                            .min_h(px(16.0))
                                            .w_full()
                                            .whitespace_normal()
                                            .text_center()
                                            .text_size(px(11.0))
                                            .text_color(muted),
                                    ),
                            ),
                    )
                    .child(scrollbars::vertical(&self.scroll, &theme)),
            );

        window_frame(crate::bounds::frames(content), &theme, decorations, insets, window)
    }
}

/// The top strip of a small window that draws its own frame: it moves the
/// window and holds the close button, since GNOME draws neither.
pub(crate) fn title_bar(
    title: Option<&'static str>,
    close_id: &'static str,
    theme: &Theme,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    // Linux ignores drag areas. The move starts on the first motion after a
    // press, as in the other windows' title bars.
    let pressed = window.use_keyed_state("title-bar-press", cx, |_, _| false);
    let (armed, released) = (pressed.clone(), pressed.clone());
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .h(px(32.0))
        .px(px(8.0))
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, move |_, _, cx| armed.write(cx, true))
        .on_mouse_move(move |_, window, cx| {
            if *pressed.read(cx) {
                pressed.write(cx, false);
                window.start_window_move();
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| released.write(cx, false))
        .child(div().flex_1().pl(px(12.0)).font_weight(FontWeight::SEMIBOLD).children(title))
        .child(
            div()
                .id(close_id)
                .debug_selector(move || close_id.into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(|d| d.bg(kit::control_hover(theme)))
                .on_click(on_close)
                .child(icon(IconName::X).text_color(color(theme.muted))),
        )
}

/// Bring the same About window forward from any local entry point.
pub(crate) fn open_or_raise(report: Report, theme: Theme, cx: &mut App) -> anyhow::Result<()> {
    shown(report, theme, cx).map(|_| ())
}

pub(crate) fn open_when_idle(report: Report, theme: Theme, cx: &mut App) -> anyhow::Result<()> {
    shown(report, theme, cx)?.update(cx, |about, window, cx| about.request_idle(window, cx))
}

pub(crate) fn open_and_relaunch(report: Report, theme: Theme, cx: &mut App) -> anyhow::Result<()> {
    shown(report, theme, cx)?.update(cx, |about, window, cx| about.request_relaunch(window, cx))
}

/// Shows About and starts its verified check once the install is known.
pub(crate) fn open_and_check(report: Report, theme: Theme, version: &str, cx: &mut App) -> anyhow::Result<()> {
    let about = shown(report, theme, cx)?;
    about.update(cx, |about, window, cx| about.check_when_ready(version, window, cx))
}

/// Whether an About window is on screen to show an install's result.
pub(crate) fn is_open(cx: &App) -> bool {
    cx.windows().into_iter().any(|window| window.downcast::<AboutWindow>().is_some())
}

/// The terminal library this build links, as `--version` names it.
fn library_line() -> String {
    format!("libghostty-vt {}", rex_core::version::libghostty_vt())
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
        window_min_size: Some(size(px(WIDTH), px(MIN_HEIGHT))),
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
    use crate::updates::{
        runner::{Ended, Phase},
        writer::tests::{Held, settle},
    };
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

    thread_local! {
        static CHECKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// Counts checks on this thread and answers each one.
    fn counted() -> updates::Outcome {
        CHECKS.set(CHECKS.get() + 1);
        updates::Outcome::Current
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
        updates::CHECK_FIXTURE.set(Some(counted));
        let idle = |step: &str| assert_eq!(CHECKS.get(), 0, "{step} checked for updates");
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
        idle("opening the workspace before attachment");
        drive_until(
            &mut app,
            &rt,
            |app| app.update(|cx| matches!(owner.read(cx).unwrap().status(), Link::Up)),
            "startup attachment",
        );
        idle("connected startup");
        let day = Duration::from_secs(24 * 60 * 60);
        app.advance_clock(day);
        drive(&mut app, &rt);
        idle("startup and periodic timers");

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
        idle("typing into the connected workspace terminal");

        let command = |app: &mut TestApp, command| {
            app.update(|cx| owner.update(cx, |ws, window, cx| ws.command_in(command, window, cx)).unwrap());
        };
        command(&mut app, Command::OpenSettings);
        drive(&mut app, &rt);
        let settings = app.windows().into_iter().find_map(|window| window.downcast::<SettingsWindow>()).unwrap();
        idle("opening Settings");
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
        // The test binary is a source build, which About can't update.
        app.update(|cx| {
            about
                .update(cx, |view, _, cx| {
                    assert!(matches!(&view.install, InstallGuidance::Ready(copy) if !copy.can_install()));
                    view.install = InstallGuidance::Ready(Arc::new(updates::fixture_tarball(true, false)));
                    cx.notify();
                })
                .unwrap()
        });
        idle("activating the About Rex Ox button in Settings");

        app.update(|cx| owner.update(cx, |_, window, _| window.activate_window()).unwrap());
        assert!(app.update(|cx| owner.is_active(cx).unwrap()));
        assert!(!app.update(|cx| about.is_active(cx).unwrap()));
        command(&mut app, Command::About);
        assert!(app.update(|cx| about.is_active(cx).unwrap()));
        assert_eq!(app.windows().iter().filter(|w| w.downcast::<AboutWindow>().is_some()).count(), 1);
        idle("deactivating and raising About Rex Ox");

        let key = |app: &mut TestApp, key| {
            app.update(|cx| cx.update_window(about.into(), |_, window, cx| press(window, cx, key)).unwrap());
        };
        key(&mut app, "tab");
        app.update(|cx| about.update(cx, |view, window, _| assert!(view.update_focus.is_focused(window))).unwrap());
        for letter in ["r", "e", "x"] {
            key(&mut app, letter);
        }
        idle("typing with Check for updates focused");
        app.advance_clock(day);
        drive(&mut app, &rt);
        idle("idle eligible About Rex Ox timers");

        app.update(|cx| {
            about
                .update(cx, |view, window, cx| {
                    // A check still awaiting its reply.
                    view.check = Some(Task::ready(()));
                    view.check_updates(window, cx);
                    view.check = None;
                    cx.notify();
                })
                .unwrap()
        });
        idle("dispatch during an in-flight check");

        key(&mut app, "enter");
        assert_eq!(CHECKS.get(), 1);
        drive(&mut app, &rt);
        app.update(|cx| {
            about
                .update(cx, |view, _, cx| {
                    assert_eq!(view.outcome.as_ref().unwrap().message(), "You have the current version.");
                    view.set_outcome(updates::Outcome::fixture_offer("1.3.1", Duration::from_secs(2)), cx);
                })
                .unwrap()
        });
        app.advance_clock(Duration::from_secs(2));
        app.run_until_parked();
        assert_eq!(CHECKS.get(), 1, "an offer expires without another check");
        app.update(|cx| {
            about
                .update(cx, |view, _, _| {
                    assert!(matches!(&view.outcome, Some(updates::Outcome::Expired)));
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
    fn about_scrollbar_tracks_wheel_and_drag_and_hides_when_content_fits() {
        crate::workspace::tests::with_test_native_input_workspace(
            module_path!(),
            "about_scrollbar_tracks_wheel_and_drag_and_hides_when_content_fits",
            |_, cx| {
                let handle = cx.update(|_, cx| {
                    let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
                    open_window(report, Theme::kiln(), cx).unwrap()
                });
                cx.simulate_window_decorations_change(
                    handle.into(),
                    Decorations::Client { tiling: Default::default() },
                );
                let scroll = cx.update(|_, cx| {
                    handle
                        .update(cx, |about, _, cx| {
                            about._install_task = Task::ready(());
                            about.install = InstallGuidance::Ready(Arc::new(updates::fixture_tarball(false, true)));
                            about.confirm_restart = true;
                            about.mutation_message = "Lab update needs verification before restart. Check the installed version and review the update instructions. Lab update needs verification before restart. Check the installed version and review the update instructions.".into();
                            cx.notify();
                            about.scroll.clone()
                        })
                        .unwrap()
                });
                // The window takes the new content's height first. A size
                // set after that stands, and this one makes it scroll.
                let mut window = VisualTestContext::from_window(handle.into(), cx);
                window.update(|window, cx| window.draw(cx).clear(cx));
                cx.update(|_, cx| handle.update(cx, |about, window, cx| about.fit_height(window, cx)).unwrap());
                cx.simulate_window_resize(handle.into(), size(px(WIDTH), px(420.0)));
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
    fn keyboard_reaches_check_for_updates_and_escape_closes_about() {
        updates::CHECK_FIXTURE.set(Some(counted));
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        let press = |app: &mut TestAppContext, key| {
            app.update_window(handle.into(), |_, window, cx| press(window, cx, key)).unwrap();
        };
        press(&mut app, "tab");
        press(&mut app, "enter");
        assert_eq!(CHECKS.get(), 1, "Enter reaches Check for updates");
        press(&mut app, "escape");
        app.run_until_parked();
        assert!(app.windows().is_empty(), "Escape closes About Rex Ox");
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
    fn about_names_the_linked_libghostty_vt() {
        let line = library_line();
        assert!(line.starts_with("libghostty-vt ") && line.ends_with(rex_core::version::libghostty_vt()), "{line}");
        assert_ne!(rex_core::version::libghostty_vt(), "unknown");
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        assert!(drawn(&mut app, handle, "about-libghostty-vt"));
    }

    #[::core::prelude::v1::test]
    fn idle_about_drops_the_offer_at_its_deadline() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        let lifetime = Duration::from_secs(2);
        handle
            .update(&mut app, |about, _, cx| about.set_outcome(updates::Outcome::fixture_offer("1.3.1", lifetime), cx))
            .unwrap();
        assert!(drawn(&mut app, handle, "about-install-update"));
        app.background_executor.advance_clock(lifetime);
        app.run_until_parked();
        handle
            .update(&mut app, |about, _, _| {
                assert!(matches!(about.outcome.as_ref(), Some(updates::Outcome::Expired)));
            })
            .unwrap();
        assert!(!drawn(&mut app, handle, "about-install-update"));
    }

    #[::core::prelude::v1::test]
    fn idle_acceptance_cannot_refresh_or_replace_the_painted_offer() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        let generation = handle
            .update(&mut app, |about, _, cx| {
                about.set_outcome(updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(60)), cx);
                about.offer_generation
            })
            .unwrap();
        assert!(drawn(&mut app, handle, "about-idle"));
        handle
            .update(&mut app, |about, window, cx| {
                // Expiry can precede the repaint that removes the button.
                about.outcome = Some(updates::Outcome::fixture_offer("9.0.2", Duration::ZERO));
                about.accept_idle(generation, "9.0.2", window, cx);
                assert!(about.check.is_none() && !about.idle_requested);
                assert!(matches!(about.outcome, Some(updates::Outcome::Expired)));
                about.set_outcome(updates::Outcome::fixture_offer("9.0.3", Duration::from_secs(60)), cx);
                about.accept_idle(generation, "9.0.2", window, cx);
                assert!(updates::idle::version(cx).is_none());
                assert!(updates::idle::failure(cx).is_none());
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn a_stale_install_button_cannot_accept_the_next_offer() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        let offer = |version| updates::Outcome::fixture_offer(version, Duration::from_secs(60));
        let generation = handle
            .update(&mut app, |about, _, cx| {
                about.set_outcome(offer("1.3.1"), cx);
                about.offer_generation
            })
            .unwrap();
        assert!(drawn(&mut app, handle, "about-install-update"));
        updates::writer::REFUSE_WRITER.set(true);
        handle
            .update(&mut app, |about, window, cx| {
                about.set_outcome(offer("1.3.2"), cx);
                about.install_update(generation, cx);
                assert!(about.writer.read(cx).requests.is_empty());
                assert_eq!(about.status(cx).title, "Version 1.3.2 is available");
                about.update_focus.focus(window, cx);
            })
            .unwrap();
        updates::writer::REFUSE_WRITER.set(false);
        let (_, held) = hold_install(&mut app, handle);
        held.progress.unbounded_send(Phase::Prepared).unwrap();
        assert!(!drawn(&mut app, handle, "about-install-update"));
        handle.update(&mut app, |about, window, _| assert!(about.focus.is_focused(window))).unwrap();
    }

    #[::core::prelude::v1::test]
    fn recovery_blocks_mutation_until_a_locked_read_names_the_selection() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(false, true));
        handle
            .update(&mut app, |about, _, cx| about.inspected(Err(std::io::ErrorKind::WouldBlock.into()), false, cx))
            .unwrap();
        let warning = shown(&mut app, handle).0;
        assert!(warning.contains("couldn't confirm the installed version"));
        assert!(warning.contains("terminal installer"));
        assert!(!drawn(&mut app, handle, "about-previous-version"));
        assert!(!drawn(&mut app, handle, "about-restart"));
        app.update_window(handle.into(), |_, window, _| window.remove_window()).unwrap();
        let next = about_with(&mut app, updates::fixture_tarball(false, true));
        next.update(&mut app, |about, _, cx| {
            about.inspected(
                Ok(updates::coordinator::Snapshot { version: "1.3.1".into(), ready: None, recovered: None }),
                false,
                cx,
            )
        })
        .unwrap();
        assert_eq!(shown(&mut app, next).0, RESTART_LINE);
        assert!(drawn(&mut app, next, "about-previous-version"));
    }

    #[::core::prelude::v1::test]
    fn a_retry_deadline_says_when_to_check_again_and_keeps_the_button() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        let until = Instant::now() + Duration::from_secs(150);
        handle.update(&mut app, |about, _, cx| about.set_outcome(updates::Outcome::Limited { until }, cx)).unwrap();
        assert!(drawn(&mut app, handle, "about-check-updates"), "the user can check again later");
        handle
            .update(&mut app, |about, _, cx| {
                let status = about.status(cx);
                assert!(matches!(status.tone, Tone::Bad));
                assert_eq!(
                    status.line,
                    "GitHub asked Rex Ox to wait before checking for updates again. Try again in 3 minutes."
                );
            })
            .unwrap();
    }

    fn about_with(app: &mut TestAppContext, copy: RunningCopy) -> WindowHandle<AboutWindow> {
        let handle = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about._install_task = Task::ready(());
            about.install = InstallGuidance::Ready(Arc::new(copy));
            about
        });
        app.run_until_parked();
        handle
    }

    fn copy_in(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>) -> Arc<RunningCopy> {
        handle
            .update(app, |about, _, _| match &about.install {
                InstallGuidance::Ready(copy) => copy.clone(),
                InstallGuidance::Reading => panic!("the install is not known"),
            })
            .unwrap()
    }

    fn hold_install(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>) -> (Entity<Writer>, Held) {
        let writer = app.update(updates::writer::writer);
        let copy = copy_in(app, handle);
        let held = writer.update(app, |writer, cx| writer.hold_install("1.3.1", copy, cx));
        (writer, held)
    }

    /// The update card's line and the buttons it shows, as drawn.
    fn shown(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>) -> (String, Vec<&'static str>) {
        app.run_until_parked();
        let line = handle
            .update(app, |about, _, cx| {
                let InstallGuidance::Ready(copy) = &about.install else { panic!("the install is not known") };
                about.update_line(copy, cx)
            })
            .unwrap();
        let buttons = [
            "about-install-continues",
            "about-install-quits",
            "about-restart",
            "about-previous-version",
            "about-copy-update-command",
        ];
        (line, buttons.into_iter().filter(|button| drawn(app, handle, button)).collect())
    }

    fn drawn(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>, selector: &'static str) -> bool {
        app.run_until_parked();
        let mut view = VisualTestContext::from_window(handle.into(), app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        view.debug_bounds(selector).is_some()
    }

    fn click(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>, button: &'static str) {
        let mut view = VisualTestContext::from_window(handle.into(), app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        let at = view.debug_bounds(button).unwrap_or_else(|| panic!("{button} is not shown")).center();
        view.simulate_mouse_move(at, None, Default::default());
        view.simulate_mouse_down(at, MouseButton::Left, Default::default());
        view.simulate_mouse_up(at, MouseButton::Left, Default::default());
    }

    fn attached_workspace(app: &mut TestAppContext, rt: &Runtime) -> (Runtime, crate::workspace::tests::TestPeer) {
        let handle = app.add_window(|window, cx| {
            crate::workspace::tests::test_workspace_root_at(rt.handle(), "/lab/server.sock", window, cx)
        });
        handle.update(app, |ws, _, _| crate::workspace::tests::install_test_terminal_peer(ws)).unwrap()
    }

    /// A second window, so that closing About would not quit the app. The
    /// runtime lives as long as the workspace needs it.
    fn beside_a_workspace(app: &mut TestAppContext) -> Runtime {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        app.add_window(|window, cx| crate::workspace::tests::test_workspace_root(rt.handle(), window, cx));
        rt
    }

    const RESTART_LINE: &str = "Version 1.3.1 is installed. Restart Rex Ox to use it. Your sessions keep running.";

    #[::core::prelude::v1::test]
    fn an_install_shows_each_phase_and_then_the_restart() {
        let mut app = TestAppContext::single();
        let _rt = beside_a_workspace(&mut app);
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        assert!(drawn(&mut app, handle, "about-check-updates"));
        let (writer, held) = hold_install(&mut app, handle);
        assert!(!drawn(&mut app, handle, "about-check-updates"), "no check while an install runs");
        assert_eq!(
            shown(&mut app, handle),
            ("Downloading version 1.3.1…".into(), vec!["about-install-continues"]),
            "the installer is running, so nothing is offered"
        );
        held.progress.unbounded_send(Phase::Prepared).unwrap();
        assert_eq!(shown(&mut app, handle).0, "Checking the saved download for version 1.3.1…");
        held.progress.unbounded_send(Phase::Installing).unwrap();
        assert_eq!(shown(&mut app, handle).0, "Installing version 1.3.1…");
        let done = Ended::Done { version: Some("1.3.1".into()), unchanged: false };
        held.finish.send((done, updates::fixture_tarball(false, true))).unwrap();
        settle(&mut app, &writer);
        assert_eq!(shown(&mut app, handle), (RESTART_LINE.into(), vec!["about-restart", "about-previous-version"]));
    }

    #[::core::prelude::v1::test]
    fn about_says_what_closing_it_does_to_the_install() {
        // About alone: closing it closes the last window.
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        let (_writer, held) = hold_install(&mut app, handle);
        assert!(app.update(|cx| crate::workspace::last_window_quits(cx)));
        assert_eq!(shown(&mut app, handle).1, ["about-install-quits"]);
        // A window opens beside it, and the same install now outlives About.
        let _rt = beside_a_workspace(&mut app);
        assert_eq!(shown(&mut app, handle).1, ["about-install-continues"]);
        drop(held);
    }

    #[::core::prelude::v1::test]
    fn a_refused_update_says_why_and_offers_the_command() {
        let mut app = TestAppContext::single();
        let _rt = beside_a_workspace(&mut app);
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        let (writer, held) = hold_install(&mut app, handle);
        let refused = Ended::Refused(Some("This layout is not recognized.".into()));
        held.finish.send((refused, updates::fixture_tarball(true, false))).unwrap();
        settle(&mut app, &writer);
        let (line, buttons) = shown(&mut app, handle);
        assert!(line.starts_with("The update didn't finish. This layout is not recognized."), "{line}");
        assert_eq!(buttons, ["about-copy-update-command"]);
        assert!(drawn(&mut app, handle, "about-update-command"));
        handle.update(&mut app, |about, _, _| assert!(!about.refresh_required)).unwrap();
    }

    #[::core::prelude::v1::test]
    fn closing_about_leaves_the_install_running_and_the_next_about_shows_it() {
        let mut app = TestAppContext::single();
        // With no other window, closing About would quit the app.
        let _rt = beside_a_workspace(&mut app);
        let first = about_with(&mut app, updates::fixture_tarball(true, false));
        let copy = copy_in(&mut app, first);
        let (writer, held) = hold_install(&mut app, first);
        for (key, phase, line) in [
            ("escape", Phase::Received(1_572_864), "Downloading version 1.3.1… 1.5 MiB received."),
            ("ctrl-w", Phase::Prepared, "Checking the saved download for version 1.3.1…"),
            ("escape", Phase::Installing, "Installing version 1.3.1…"),
        ] {
            let open = app.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap();
            app.update_window(open.into(), |_, window, cx| press(window, cx, key)).unwrap();
            app.run_until_parked();
            assert!(!app.update(|cx| is_open(cx)), "{key} closes About during an install");
            writer.read_with(&app, |writer, _| {
                assert!(writer.running().is_some(), "{key} must not end the install");
            });
            held.progress.unbounded_send(phase).unwrap();
            app.run_until_parked();

            // The new window takes the copy from the job, as the job found it.
            let next = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
                let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
                AboutWindow::new(report, Theme::kiln(), window, cx)
            });
            assert!(Arc::ptr_eq(&copy_in(&mut app, next), &copy));
            assert_eq!(shown(&mut app, next), (line.into(), vec!["about-install-continues"]));
        }

        let last = app.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap();
        let done = Ended::Done { version: Some("1.3.1".into()), unchanged: false };
        held.finish.send((done, updates::fixture_tarball(false, false))).unwrap();
        settle(&mut app, &writer);
        assert_eq!(shown(&mut app, last), (RESTART_LINE.into(), vec!["about-restart"]));
    }

    #[::core::prelude::v1::test]
    fn a_result_that_arrives_with_about_closed_waits_for_the_next_about() {
        let mut app = TestAppContext::single();
        let writer = app.update(updates::writer::writer);
        let copy = Arc::new(updates::fixture_tarball(true, false));
        let open = |app: &mut TestAppContext| about_with(app, updates::fixture_tarball(true, false));
        let close = |app: &mut TestAppContext, handle: WindowHandle<AboutWindow>| {
            app.update_window(handle.into(), |_, window, _| window.remove_window()).unwrap();
            app.run_until_parked();
        };

        let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.3.1", copy.clone(), cx));
        let refused = Ended::Refused(Some("Not enough disk space.".into()));
        held.finish.send((refused, updates::fixture_tarball(true, false))).unwrap();
        settle(&mut app, &writer);
        let about = open(&mut app);
        assert!(shown(&mut app, about).0.starts_with("The update didn't finish. Not enough disk space."));
        // The window that showed it closes, and the line goes with it.
        close(&mut app, about);
        let about = open(&mut app);
        assert_eq!(shown(&mut app, about).0, "");
        close(&mut app, about);

        // An unknown outcome asks the user to reopen About. A window opened
        // afterwards is that reopened About, and reads the install itself.
        let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.3.1", copy, cx));
        held.finish.send((Ended::Unknown, updates::fixture_tarball(true, false))).unwrap();
        settle(&mut app, &writer);
        let about = open(&mut app);
        assert_eq!(shown(&mut app, about).0, "");
        about.update(&mut app, |about, _, _| assert!(!about.refresh_required)).unwrap();
    }

    #[::core::prelude::v1::test]
    fn an_unknown_outcome_holds_this_window_until_it_is_reopened() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, true));
        let (writer, held) = hold_install(&mut app, handle);
        // The writer went away without a result.
        drop(held);
        settle(&mut app, &writer);
        let (line, buttons) = shown(&mut app, handle);
        assert!(line.starts_with("Couldn't confirm whether the update finished."), "{line}");
        assert!(buttons.is_empty());
        assert!(!drawn(&mut app, handle, "about-check-updates"));
        handle
            .update(&mut app, |about, window, cx| {
                assert!(about.refresh_required);
                about.check_updates(window, cx);
                assert!(about.check.is_none(), "no check until About is reopened");
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn use_previous_version_runs_the_rollback_and_offers_the_restart() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, true));
        assert_eq!(shown(&mut app, handle), (String::new(), vec!["about-previous-version"]));
        let writer = app.update(updates::writer::writer);
        // The fixture names no real install, so the button must not start the installer.
        updates::writer::REFUSE_WRITER.set(true);
        click(&mut app, handle, "about-previous-version");
        updates::writer::REFUSE_WRITER.set(false);
        assert_eq!(writer.read_with(&app, |writer, _| writer.requests.clone()), [updates::runner::Request::Rollback]);
        assert_eq!(shown(&mut app, handle).0, "Couldn't start the installer. Nothing was switched.");

        let copy = copy_in(&mut app, handle);
        let finish = writer.update(&mut app, |writer, cx| writer.hold_rollback(copy, cx));
        assert_eq!(
            shown(&mut app, handle),
            ("Changing the installed version…".into(), vec!["about-previous-version"]),
            "the button stays, disabled"
        );
        let done = Ended::Done { version: Some("1.2.0".into()), unchanged: false };
        finish.send((done, updates::fixture_tarball(false, false))).unwrap();
        settle(&mut app, &writer);
        assert_eq!(
            shown(&mut app, handle),
            (
                "Version 1.2.0 is installed. Restart Rex Ox to use it. Your sessions keep running.".into(),
                vec!["about-restart"]
            )
        );
    }

    #[::core::prelude::v1::test]
    fn an_install_that_cannot_start_says_so_and_runs_nothing() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        let writer = app.update(updates::writer::writer);
        updates::writer::REFUSE_WRITER.set(true);
        handle
            .update(&mut app, |about, _, cx| {
                about.set_outcome(updates::Outcome::fixture_offer("1.3.1", Duration::from_secs(60)), cx);
                about.install_update(about.offer_generation, cx);
                assert_eq!(about.mutation_message, "Couldn't start the installer. Nothing was switched.");
                assert!(!about.refresh_required);
            })
            .unwrap();
        updates::writer::REFUSE_WRITER.set(false);
        assert!(writer.read_with(&app, |writer, _| writer.running().is_none() && writer.finished().is_none()));
    }

    #[::core::prelude::v1::test]
    fn a_copy_about_cannot_update_gets_advice_instead_of_buttons() {
        use updates::{Manager, RunningCopy::SystemPackage};
        let package = SystemPackage(None);
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, package);
        handle
            .update(&mut app, |about, _, cx| {
                assert_eq!(about.guidance(cx), "Update Rex Ox with your system updater or package manager.");
            })
            .unwrap();
        assert!(!drawn(&mut app, handle, "about-check-updates"));
        assert!(!drawn(&mut app, handle, "about-update-command"));
        // A package the installer manages updates through the installer's command.
        let installer = SystemPackage(Some(Manager::Dnf));
        assert_eq!(
            installer.update_command(),
            Some("curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh -s -- --update --package")
        );
        let handle = about_with(&mut app, installer);
        assert!(drawn(&mut app, handle, "about-update-command"));
        assert!(!drawn(&mut app, handle, "about-check-updates"));
        // About's own buttons replace advice for a tarball install.
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        handle.update(&mut app, |about, _, cx| assert_eq!(about.guidance(cx), "")).unwrap();
        assert!(!drawn(&mut app, handle, "about-update-command"));
    }

    #[::core::prelude::v1::test]
    fn idle_listing_refresh_replaces_the_failure_before_enabling_the_new_offer() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        handle
            .update(&mut app, |about, window, cx| {
                about.set_outcome(updates::Outcome::fixture_offer("1.3.0", Duration::from_secs(60)), cx);
                // The test desktop can't perform a quiet relaunch.
                about.accept_idle(about.offer_generation, "1.3.0", window, cx);
                assert!(updates::idle::failure(cx).is_some());
            })
            .unwrap();
        assert!(!drawn(&mut app, handle, "about-idle"));
        app.update(|cx| {
            updates::notice::fixture_ready(rt.handle(), cx);
            listing_changed(Some("1.3.1"), cx);
        });
        assert!(drawn(&mut app, handle, "about-idle"));
        handle
            .update(&mut app, |about, _, cx| {
                assert_eq!(about.status(cx).title, "Version 1.3.1 is downloaded");
                assert!(updates::idle::failure(cx).is_none());
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn ready_notice_replaces_an_open_about_offer_without_a_request_or_expiry() {
        updates::CHECK_FIXTURE.set(Some(counted));
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        handle
            .update(&mut app, |about, window, cx| {
                about.set_outcome(updates::Outcome::fixture_offer("1.3.0", Duration::from_secs(3)), cx);
                updates::notice::fixture_ready(rt.handle(), cx);
                about.check_when_ready("1.3.1", window, cx);
                about._install_task = Task::ready(());
                let snapshot = updates::coordinator::Snapshot {
                    version: "1.3.0".into(),
                    ready: updates::notice::ready(cx),
                    recovered: None,
                };
                about.inspected(Ok(snapshot), true, cx);
                about.set_install(InstallGuidance::Ready(Arc::new(updates::fixture_tarball(true, false))), window, cx);
                assert!(matches!(&about.outcome, Some(updates::Outcome::Saved(c)) if c.version == "1.3.1"));
            })
            .unwrap();
        app.background_executor.advance_clock(Duration::from_secs(6));
        app.run_until_parked();
        assert!(drawn(&mut app, handle, "about-install-update"));
        assert_eq!(CHECKS.get(), 0);
        app.update(|cx| {
            updates::notice::observed(Some("1.3.2"), cx);
            listing_changed(Some("1.3.2"), cx);
        });
        assert!(!drawn(&mut app, handle, "about-install-update"));
    }

    #[::core::prelude::v1::test]
    fn inspection_rejects_a_missing_or_replaced_notice_download() {
        updates::CHECK_FIXTURE.set(Some(counted));
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        for replacement in [None, Some("1.3.1"), Some("1.3.2")] {
            let mut app = TestAppContext::single();
            let copy = updates::fixture_tarball(true, false);
            let handle = about_with(&mut app, copy.clone());
            let checks = CHECKS.get();
            handle
                .update(&mut app, |about, window, cx| {
                    updates::notice::fixture_ready(rt.handle(), cx);
                    let ready = replacement.map(|version| {
                        let mut candidate = updates::notice::ready(cx).unwrap();
                        candidate.version = version.into();
                        candidate.receipt = "c".repeat(64);
                        candidate
                    });
                    about.install = InstallGuidance::Reading;
                    about.check_when_ready("1.3.1", window, cx);
                    about.inspected(
                        Ok(updates::coordinator::Snapshot { version: "1.3.0".into(), ready, recovered: None }),
                        true,
                        cx,
                    );
                    about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
                    assert_eq!(CHECKS.get(), checks + 1);
                    assert!(updates::notice::ready(cx).is_none());
                })
                .unwrap();
            app.run_until_parked();
            assert!(!drawn(&mut app, handle, "about-install-update"));
            assert!(drawn(&mut app, handle, "about-check-updates"));
        }
    }

    #[::core::prelude::v1::test]
    fn a_changed_notice_requires_review_before_offering_the_replacement() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        for (prepared, retry) in [(true, false), (false, false), (true, true)] {
            let available = || updates::Outcome::fixture_offer("1.3.2", Duration::from_secs(60));
            updates::CHECK_FIXTURE.set(Some(if retry { || updates::Outcome::Unavailable } else { available }));
            let mut app = TestAppContext::single();
            let copy = updates::fixture_tarball(true, false);
            let handle = about_with(&mut app, copy.clone());
            handle
                .update(&mut app, |about, window, cx| {
                    let ready = prepared.then(|| {
                        updates::notice::fixture_ready(rt.handle(), cx);
                        let mut replacement = updates::notice::ready(cx).unwrap();
                        replacement.version = "1.3.2".into();
                        replacement
                    });
                    about.install = InstallGuidance::Reading;
                    about.check_when_ready("1.3.1", window, cx);
                    let snapshot = updates::coordinator::Snapshot { version: "1.3.0".into(), ready, recovered: None };
                    about.inspected(Ok(snapshot), true, cx);
                    about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
                })
                .unwrap();
            if retry {
                assert!(drawn(&mut app, handle, "about-check-updates"));
                assert!(!drawn(&mut app, handle, "about-install-update"));
                assert!(!drawn(&mut app, handle, "about-show-update"));
                updates::CHECK_FIXTURE.set(Some(available));
                click(&mut app, handle, "about-check-updates");
            }
            assert!(!drawn(&mut app, handle, "about-install-update"));
            handle
                .update(&mut app, |about, _, cx| {
                    let status = about.status(cx);
                    assert_eq!(status.title, "The update changed");
                    assert!(status.detail.contains("1.3.1") && status.detail.contains("1.3.2"));
                    assert!(status.line.contains(&status.detail));
                    about.install_update(about.offer_generation, cx);
                    assert!(about.writer.read(cx).running().is_none());
                })
                .unwrap();
            click(&mut app, handle, "about-show-update");
            assert!(drawn(&mut app, handle, "about-install-update"));
            handle
                .update(&mut app, |about, _, cx| {
                    let status = about.status(cx);
                    if prepared {
                        assert_eq!(status.title, "Version 1.3.2 is downloaded");
                        assert!(status.line.contains(&status.title));
                        assert!(matches!(&about.outcome, Some(updates::Outcome::Saved(c)) if c.version == "1.3.2"));
                    } else {
                        assert_eq!(status.title, "Version 1.3.2 is available");
                    }
                    assert!(about.writer.read(cx).running().is_none());
                })
                .unwrap();
        }
    }

    #[::core::prelude::v1::test]
    fn recovery_names_the_new_download_above_both_install_actions() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut app = TestAppContext::single();
        let copy = updates::fixture_tarball(true, false);
        let handle = about_with(&mut app, copy.clone());
        handle
            .update(&mut app, |about, window, cx| {
                updates::notice::fixture_ready(rt.handle(), cx);
                let mut newer = updates::notice::ready(cx).unwrap();
                newer.version = "9.0.3".into();
                newer.background = true;
                let snapshot = updates::coordinator::Snapshot {
                    version: "9.0.1".into(),
                    recovered: Some("9.0.2".into()),
                    ready: Some(newer),
                };
                about.inspected(Ok(snapshot), true, cx);
                about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
            })
            .unwrap();
        assert!(drawn(&mut app, handle, "about-install-update"));
        assert!(drawn(&mut app, handle, "about-idle"));
        handle
            .update(&mut app, |about, _, cx| {
                let status = about.status(cx);
                assert_eq!(status.title, "Version 9.0.3 is downloaded");
                assert_eq!(status.detail, "Version 9.0.2 didn't open. Rex Ox restored version 9.0.1.");
                assert_eq!(status.line, format!("{}. {}", status.title, status.detail));
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn automatic_install_shows_recovery_beside_the_new_wait_and_cancel_skips_it() {
        if !crate::workspace::tests::test_workspace_child(
            module_path!(),
            "automatic_install_shows_recovery_beside_the_new_wait_and_cancel_skips_it",
            |_, _| {},
        ) {
            return;
        }
        let mut app = TestAppContext::single();
        let rt = beside_a_workspace(&mut app);
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        handle
            .update(&mut app, |about, _, cx| {
                updates::notice::fixture_ready(rt.handle(), cx);
                about.inspected(
                    Ok(updates::coordinator::Snapshot {
                        version: "9.0.1".into(),
                        recovered: Some("9.0.2".into()),
                        ready: None,
                    }),
                    true,
                    cx,
                );
                updates::idle::tests::arm_automatic("9.0.3", cx);
                let status = about.status(cx);
                assert!(status.title.contains("9.0.3"));
                assert!(status.detail.contains("Version 9.0.2 didn't open. Rex Ox restored version 9.0.1."));
            })
            .unwrap();
        assert!(drawn(&mut app, handle, "about-cancel-idle"));
        click(&mut app, handle, "about-cancel-idle");
        app.update(|cx| assert!(updates::idle::version(cx).is_none()));
        assert!(crate::last_session::state_dir().unwrap().join("dismissed-updates/9.0.3").is_file());
    }

    #[::core::prelude::v1::test]
    fn direct_about_uses_a_newer_download_from_another_process_on_first_inspection() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut app = TestAppContext::single();
        let copy = updates::fixture_tarball(true, false);
        let handle = about_with(&mut app, copy.clone());
        handle
            .update(&mut app, |about, window, cx| {
                updates::notice::fixture_ready(rt.handle(), cx);
                let mut newer = updates::notice::ready(cx).unwrap();
                newer.version = "1.3.2".into();
                newer.receipt = "d".repeat(64);
                about.install = InstallGuidance::Reading;
                let snapshot = updates::coordinator::Snapshot {
                    version: "1.3.0".into(),
                    ready: Some(newer.clone()),
                    recovered: None,
                };
                about.inspected(Ok(snapshot), true, cx);
                about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
                assert!(updates::notice::ready(cx).is_none());
                assert!(matches!(&about.outcome, Some(updates::Outcome::Saved(c)) if *c == newer));
                assert_eq!(about.status(cx).title, "Version 1.3.2 is downloaded");
            })
            .unwrap();
        assert!(drawn(&mut app, handle, "about-install-update"));
    }

    #[::core::prelude::v1::test]
    fn raising_about_from_a_notice_rechecks_an_evicted_download() {
        updates::CHECK_FIXTURE.set(Some(counted));
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut app = TestAppContext::single();
        let copy = updates::fixture_tarball(true, false);
        let handle = about_with(&mut app, copy.clone());
        app.update(|cx| {
            updates::notice::fixture_ready(rt.handle(), cx);
            listing_changed(Some("1.3.1"), cx);
        });
        assert!(drawn(&mut app, handle, "about-install-update"));
        app.update(|cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            open_and_check(report, Theme::kiln(), "1.3.1", cx).unwrap();
            handle
                .update(cx, |about, window, cx| {
                    assert!(matches!(about.install, InstallGuidance::Reading));
                    assert!(!about.controls(cx).check);
                    // Complete the pending inspection without touching a real store.
                    about._install_task = Task::ready(());
                    let snapshot =
                        updates::coordinator::Snapshot { version: "1.3.0".into(), ready: None, recovered: None };
                    about.inspected(Ok(snapshot), true, cx);
                    about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
                    assert!(updates::notice::ready(cx).is_none());
                    assert_eq!(CHECKS.get(), 1);
                })
                .unwrap();
        });
        assert!(!drawn(&mut app, handle, "about-install-update"));
        assert!(drawn(&mut app, handle, "about-check-updates"));
    }

    #[::core::prelude::v1::test]
    fn checking_again_keeps_the_download_row_and_both_button_positions() {
        updates::CHECK_FIXTURE.set(Some(counted));
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        app.update(|cx| {
            updates::notice::fixture_ready(rt.handle(), cx);
            listing_changed(Some("1.3.1"), cx);
        });
        let layout = |app: &mut TestAppContext| {
            let mut view = VisualTestContext::from_window(handle.into(), app);
            view.update(|window, cx| window.draw(cx).clear(cx));
            let install = view.debug_bounds("about-install-update").unwrap();
            let check = view.debug_bounds("about-check-updates").unwrap();
            handle
                .update(&mut view, |about, _, cx| {
                    let status = about.status(cx);
                    (status.title, status.detail, about.scroll.bounds_for_item(0).unwrap().size.height, install, check)
                })
                .unwrap()
        };
        let before = layout(&mut app);
        handle
            .update(&mut app, |about, window, cx| {
                about.check_updates(window, cx);
                assert!(about.controls(cx).checking);
                // Hold the in-flight frame until both disabled actions have been exercised.
                about.check = Some(Task::ready(()));
            })
            .unwrap();
        assert_eq!(layout(&mut app), before);
        click(&mut app, handle, "about-install-update");
        click(&mut app, handle, "about-check-updates");
        assert_eq!(CHECKS.get(), 1);
        assert_eq!(layout(&mut app), before);
    }

    fn failed_recheck_with_saved_offer(reply: fn() -> updates::Outcome, advice: &str) {
        updates::CHECK_FIXTURE.set(Some(reply));
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        app.update(|cx| {
            updates::notice::fixture_ready(rt.handle(), cx);
            listing_changed(Some("1.3.1"), cx);
        });
        click(&mut app, handle, "about-check-updates");
        app.run_until_parked();
        handle.update(&mut app, |about, _, cx| {
            let status = about.status(cx);
            assert!(status.detail.contains(advice), "{}", status.detail);
            assert!(status.line.contains(advice));
            assert!(status.title.contains("1.3.1"));
            assert!(matches!(&about.outcome, Some(updates::Outcome::Saved(c)) if Some(c) == updates::notice::ready(cx).as_ref()));
        }).unwrap();
        assert!(drawn(&mut app, handle, "about-install-update"));
        assert!(drawn(&mut app, handle, "about-check-updates"));
    }

    #[::core::prelude::v1::test]
    fn manual_rate_limit_stays_visible_beside_the_download() {
        failed_recheck_with_saved_offer(
            || updates::Outcome::Limited { until: Instant::now() + Duration::from_secs(150) },
            "Try again in 3 minutes.",
        );
    }

    #[::core::prelude::v1::test]
    fn manual_listing_failure_stays_visible_beside_the_download() {
        failed_recheck_with_saved_offer(|| updates::Outcome::Unavailable, "Couldn't check for updates.");
    }

    #[::core::prelude::v1::test]
    fn the_notice_starts_one_check_once_the_install_is_known() {
        updates::CHECK_FIXTURE.set(Some(counted));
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
                about.check_when_ready("1.3.1", window, cx);
                assert_eq!(CHECKS.get(), 0, "the install is not known yet");
                about.set_install(InstallGuidance::Ready(Arc::new(updates::fixture_tarball(true, false))), window, cx);
                assert_eq!(CHECKS.get(), 1, "the check starts with the install");
                assert_eq!(about.notice_check.as_ref().unwrap().version, "1.3.1");
                // Raising About from the notice again must not start another.
                about.check_when_ready("1.3.1", window, cx);
                assert_eq!(CHECKS.get(), 1);
            })
            .unwrap();
        app.update_window(handle.into(), |_, window, _| window.remove_window()).unwrap();
        app.run_until_parked();

        // A copy that can't install, a held offer and a running install each stay as they are.
        let handle = reading(&mut app);
        handle
            .update(&mut app, |about, window, cx| {
                about.check_when_ready("1.3.1", window, cx);
                about.set_install(InstallGuidance::Ready(Arc::new(updates::fixture_tarball(false, true))), window, cx);
                assert!(about.check.is_none() && about.notice_check.is_none());

                let copy = Arc::new(updates::fixture_tarball(true, false));
                about.install = InstallGuidance::Ready(copy.clone());
                about.set_outcome(updates::Outcome::fixture_offer("1.3.1", Duration::from_secs(60)), cx);
                about.check_when_ready("1.3.1", window, cx);
                assert!(about.check.is_none(), "the offer on screen is still good");

                about.outcome = None;
                let held = about.writer.update(cx, |writer, cx| writer.hold_install("1.3.1", copy, cx));
                std::mem::forget(held);
                about.check_when_ready("1.3.1", window, cx);
                assert!(about.check.is_none(), "an install is running");
            })
            .unwrap();
        assert_eq!(CHECKS.get(), 1);
    }

    #[::core::prelude::v1::test]
    fn open_and_check_raises_the_one_about_and_asks_it_to_check() {
        let mut app = TestAppContext::single();
        let report = || crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
        let about = app.update(|cx| {
            assert!(!is_open(cx));
            open_and_check(report(), Theme::kiln(), "1.3.1", cx).unwrap();
            assert!(is_open(cx));
            cx.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap()
        });
        about.update(&mut app, |about, _, _| assert!(about.notice_check.is_some())).unwrap();
        app.update(|cx| open_and_check(report(), Theme::kiln(), "1.3.1", cx).unwrap());
        assert_eq!(app.windows().len(), 1);
    }

    #[::core::prelude::v1::test]
    fn install_confirmation_paints_cancel_focus_before_keyboard_input() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, true));
        handle
            .update(&mut app, |about, window, cx| {
                about.set_outcome(updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(60)), cx);
                about.request_relaunch(window, cx);
            })
            .unwrap();
        let mut view = VisualTestContext::from_window(handle.into(), &app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        let cancel = view.debug_bounds("about-restart-cancel").unwrap();
        view.update(|window, _| {
            let scale = window.scale_factor();
            assert!(
                window.painted_quads().iter().any(|quad| {
                    quad.bounds == cancel.scale(scale)
                        && quad.border_widths.top == px(1.).scale(scale)
                        && quad.border_color == color(Theme::kiln().text)
                }),
                "Cancel must have a visible ring on the first confirmation frame"
            );
        });
    }

    #[::core::prelude::v1::test]
    fn install_and_relaunch_checks_once_and_enter_cancels_the_exact_offer() {
        updates::CHECK_FIXTURE.set(Some(|| {
            CHECKS.set(CHECKS.get() + 1);
            updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(60))
        }));
        CHECKS.set(0);
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, true));
        handle
            .update(&mut app, |about, window, cx| {
                about.request_relaunch(window, cx);
                about.request_relaunch(window, cx);
            })
            .unwrap();
        assert!(drawn(&mut app, handle, "about-confirm-install"));
        assert!(!drawn(&mut app, handle, "about-previous-version"));
        handle
            .update(&mut app, |about, window, cx| {
                about.request_relaunch(window, cx);
                assert!(about.restart_cancel_focus.is_focused(window));
                assert!(about.status(cx).title.contains("9.0.2"));
            })
            .unwrap();
        app.update_window(handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let keystroke = Keystroke::parse("enter").unwrap();
            window.dispatch_keystroke(keystroke.clone(), cx);
            window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        })
        .unwrap();
        assert!(drawn(&mut app, handle, "about-previous-version"));
        assert!(drawn(&mut app, handle, "about-install-update"));
        assert_eq!(CHECKS.get(), 1);
        handle
            .update(&mut app, |about, _, cx| {
                about.start_install(about.offer_generation, true, cx);
                assert!(about.writer.read(cx).requests.is_empty());
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn install_and_relaunch_uses_saved_bytes_or_only_restarts_a_selection() {
        updates::CHECK_FIXTURE.set(Some(|| panic!("unexpected listing")));
        for selected in [true, false] {
            let mut app = TestAppContext::single();
            let handle = about_with(&mut app, updates::fixture_tarball(selected, false));
            handle
                .update(&mut app, |about, window, cx| {
                    if selected {
                        let candidate = serde_json::from_value(serde_json::json!({
                            "schema":1,"version":"9.0.2","base":"release.a1B2c3D4","identity":"a".repeat(64),
                            "arch":std::env::consts::ARCH,"prepared":1,"receipt":"b".repeat(64)
                        }))
                        .unwrap();
                        about.set_outcome(updates::Outcome::Saved(candidate), cx);
                    }
                    about.request_relaunch(window, cx);
                    about.request_relaunch(window, cx);
                    assert_eq!((about.confirm_install, about.confirm_restart), (selected, !selected));
                    assert!(about.writer.read(cx).requests.is_empty());
                })
                .unwrap();
            assert!(drawn(&mut app, handle, "about-restart-confirm"));
            assert!(!drawn(&mut app, handle, "about-previous-version"));
            if selected {
                app.update(|cx| listing_changed(Some("9.0.3"), cx));
                assert!(!drawn(&mut app, handle, "about-restart-confirm"));
                assert!(drawn(&mut app, handle, "about-check-updates"));
            }
        }
    }

    #[::core::prelude::v1::test]
    fn restart_opener_cannot_confirm_and_enter_cancels() {
        let mut app = TestAppContext::single();
        let handle = app.add_window(|window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about.install = InstallGuidance::Ready(Arc::new(updates::fixture_tarball(false, true)));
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
    fn idle_wait_survives_about_and_cancel_returns_focus_without_starting_a_job() {
        let mut app = TestAppContext::single();
        let _rt = beside_a_workspace(&mut app);
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        handle
            .update(&mut app, |about, _, cx| {
                about.set_outcome(updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(60)), cx);
            })
            .unwrap();
        assert!(drawn(&mut app, handle, "about-idle"));
        app.update(|cx| updates::idle::tests::arm("9.0.2", cx));
        handle
            .update(&mut app, |about, window, cx| {
                let first = updates::idle::status(cx).unwrap();
                about.request_idle(window, cx);
                assert_eq!(updates::idle::status(cx).unwrap(), first);
                assert!(about.status(cx).detail.contains(Blocked::Transfers.reason()));
                window.remove_window();
            })
            .unwrap();
        let next = about_with(&mut app, updates::fixture_tarball(true, false));
        assert!(drawn(&mut app, next, "about-cancel-idle"));
        assert!(!drawn(&mut app, next, "about-idle"));
        next.update(&mut app, |about, window, cx| {
            about.update_focus.focus(window, cx);
            about.cancel_idle(0, window, cx);
            assert_eq!(updates::idle::version(cx), Some("9.0.2"));
        })
        .unwrap();
        click(&mut app, next, "about-cancel-idle");
        next.update(&mut app, |about, window, cx| {
            assert!(about.focus.is_focused(window));
            assert_eq!(updates::idle::version(cx), None);
            assert!(about.writer.read(cx).requests.is_empty());
        })
        .unwrap();
    }

    #[::core::prelude::v1::test]
    fn later_disarms_an_idle_restart_after_the_switch() {
        let mut app = TestAppContext::single();
        let _rt = beside_a_workspace(&mut app);
        let about = about_with(&mut app, updates::fixture_tarball(false, true));
        app.update(|cx| updates::idle::tests::arm("9.0.2", cx));
        click(&mut app, about, "about-restart-later");
        app.update(|cx| assert_eq!(updates::idle::version(cx), None));
    }

    #[::core::prelude::v1::test]
    fn explicit_undo_warning_allows_only_the_history_already_confirmed() {
        use crate::{attachments::Attachments, updates::restart};
        use serde_json::json;

        for install in [false, true] {
            let mut app = TestAppContext::single();
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let (rt, _peer) = attached_workspace(&mut app, &rt);
            app.update(|cx| restart::Restart::default().install(true, cx));
            let ws = app.update(|cx| crate::workspace::workspace_windows(cx)[0]);
            let (gate, epoch) = ws
                .update(&mut app, |ws, _, _| {
                    let ctl = ws.installed_control().unwrap().clone();
                    let epoch = ctl.connection();
                    let gate = Attachments::new(ctl, epoch, "fixture".into());
                    ws.attachments = Some(gate.clone());
                    (gate, epoch)
                })
                .unwrap();
            let close = |seconds| {
                rt.block_on(async {
                    gate.begin(epoch)
                        .await
                        .unwrap()
                        .finish_close("block.close", "fixture", Duration::from_secs(seconds), (Ok(json!({})), None))
                        .await
                        .unwrap();
                })
            };
            close(601);
            let about = about_with(&mut app, updates::fixture_tarball(install, false));
            if install {
                about
                    .update(&mut app, |about, window, cx| {
                        about.set_outcome(updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(300)), cx);
                        about.request_relaunch(window, cx);
                    })
                    .unwrap();
            } else {
                click(&mut app, about, "about-restart");
            }
            assert!(drawn(&mut app, about, "about-undo-warning"));
            assert!(!drawn(&mut app, about, "about-restart-blocked"));
            let consent = UndoConsent::through_now();
            let check = || app.update(|cx| restart::blocked_with(consent, cx));
            assert_eq!(app.update(restart::blocked), Some(Blocked::UndoClose));
            assert_eq!(check(), None);
            let forward = app.update(|cx| ws.update(cx, |ws, _, _| ws.forward_gate.clone()).unwrap());
            assert_eq!(check(), Some(Blocked::Forwards));
            drop(forward);
            close(61);
            assert_eq!(check(), Some(Blocked::UndoClose), "a shorter hold cannot inherit consent");
        }
    }

    #[::core::prelude::v1::test]
    fn undo_offer_expiry_requires_another_confirmation_for_the_new_version() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        let old = handle
            .update(&mut app, |about, window, cx| {
                about.set_outcome(updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(300)), cx);
                about.request_relaunch(window, cx);
                assert!(about.confirm_install);
                about.offer_generation
            })
            .unwrap();
        app.background_executor.advance_clock(Duration::from_secs(301));
        handle
            .update(&mut app, |about, window, cx| {
                assert!(!about.confirm_install);
                assert!(about.status(cx).line.contains("confirm the version"));
                about.set_outcome(updates::Outcome::fixture_offer("9.0.3", Duration::from_secs(300)), cx);
                assert!(!about.confirm_install);
                about.request_relaunch(window, cx);
                about.start_install(old, true, cx);
                assert!(about.writer.read(cx).requests.is_empty());
                assert!(about.confirm_install);
                assert!(about.status(cx).line.contains("9.0.3"));
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn restart_confirmation_covers_both_workspaces_and_rechecks_deferred_blockers() {
        let mut app = TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let _first = attached_workspace(&mut app, &rt);
        let _second = attached_workspace(&mut app, &rt);
        app.update(|cx| updates::restart::Restart::default().install(true, cx));
        let handle = about_with(&mut app, updates::fixture_tarball(false, false));
        handle.update(&mut app, |about, window, cx| about.restart_rex(window, cx)).unwrap();
        assert!(drawn(&mut app, handle, "about-restart-workspaces"));
        assert!(!drawn(&mut app, handle, "about-restart-blocked"));
        let other = app.update(|cx| crate::workspace::workspace_windows(cx)[1]);
        let pending = other.update(&mut app, |ws, _, _| ws.forward_gate.clone()).unwrap();
        assert!(drawn(&mut app, handle, "about-restart-blocked"));
        drop(pending);
        assert!(!drawn(&mut app, handle, "about-restart-blocked"));
        other.update(&mut app, |ws, _, cx| ws.test_hold_transfer_close(cx)).unwrap();
        assert!(drawn(&mut app, handle, "about-restart-blocked"));
        assert_eq!(app.update(updates::restart::blocked), Some(Blocked::Transfers));
    }

    #[::core::prelude::v1::test]
    fn restart_tracks_a_peer_while_about_stays_open_without_another_job() {
        let mut app = TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let _workspace = attached_workspace(&mut app, &rt);
        let dir = tempfile::tempdir().unwrap();
        app.update(|cx| {
            cx.set_global(Presence::enter(dir.path(), None).unwrap());
            updates::restart::Restart::default().install(true, cx);
        });
        let handle = about_with(&mut app, updates::fixture_tarball(false, false));
        assert!(!drawn(&mut app, handle, "about-restart-blocked"));
        let peer = Presence::enter(dir.path(), None).unwrap();
        app.background_executor.advance_clock(Duration::from_millis(550));
        assert!(drawn(&mut app, handle, "about-restart-blocked"));
        handle
            .update(&mut app, |about, window, cx| {
                assert_eq!(about.controls(cx).blocked, Some(Blocked::Peer));
                about.restart_rex(window, cx);
                assert!(!about.confirm_restart);
            })
            .unwrap();
        drop(peer);
        app.update(|cx| cx.global::<Presence>().wait_for_peer_exit());
        app.background_executor.advance_clock(Duration::from_millis(550));
        assert!(!drawn(&mut app, handle, "about-restart-blocked"));
        handle
            .update(&mut app, |about, _, cx| {
                let writer = about.writer.read(cx);
                assert!(writer.running().is_none() && writer.finished().is_none());
                assert!(about.restart_probe.is_none());
            })
            .unwrap();
    }

    #[::core::prelude::v1::test]
    fn restart_confirmation_does_not_count_a_shown_quick_terminal() {
        let mut app = TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let _first = attached_workspace(&mut app, &rt);
        let _second = attached_workspace(&mut app, &rt);
        app.update(|cx| updates::restart::Restart::default().install(true, cx));
        let handle = about_with(&mut app, updates::fixture_tarball(false, false));
        handle.update(&mut app, |about, window, cx| about.restart_rex(window, cx)).unwrap();
        assert!(drawn(&mut app, handle, "about-restart-workspaces"));
        let quick = app.update(|cx| crate::workspace::workspace_windows(cx)[1]);
        quick.update(&mut app, |ws, _, _| crate::workspace::tests::pin_test_quick_tab(ws)).unwrap();
        assert!(drawn(&mut app, handle, "about-restart-blocked"));
        assert!(!drawn(&mut app, handle, "about-restart-workspaces"));
    }

    #[::core::prelude::v1::test]
    fn second_click_on_restart_opener_leaves_confirmation_open() {
        let mut app = TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let _attached = attached_workspace(&mut app, &rt);
        app.update(|cx| updates::restart::Restart::default().install(true, cx));
        let handle = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about.install = InstallGuidance::Ready(Arc::new(updates::fixture_tarball(false, true)));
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
                })
                .unwrap();
            view.update(|window, cx| window.draw(cx).clear(cx));
        }
        for button in ["about-restart-cancel", "about-restart-confirm"] {
            let bounds = view.debug_bounds(button).unwrap();
            assert!(!opener.intersects(&bounds), "{button} overlaps the restart opener");
        }
    }

    #[::core::prelude::v1::test]
    fn about_takes_its_contents_height_up_to_a_cap() {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, RunningCopy::Other);
        let fitted = |app: &mut TestAppContext| {
            let mut view = VisualTestContext::from_window(handle.into(), app);
            view.update(|window, cx| window.draw(cx).clear(cx));
            handle.update(app, |about, window, cx| about.fit_height(window, cx)).unwrap();
            let mut view = VisualTestContext::from_window(handle.into(), app);
            view.update(|window, _| window.bounds().size.height)
        };
        let short = fitted(&mut app);
        assert!(short < px(HEIGHT) && short >= px(MIN_HEIGHT), "{short:?}");
        handle
            .update(&mut app, |about, _, cx| {
                about.mutation_message = "Lab Alpha needs a longer line. ".repeat(80);
                cx.notify();
            })
            .unwrap();
        let long = fitted(&mut app);
        assert_eq!(long, px(MAX_HEIGHT), "past the cap, the content scrolls");
    }

    #[::core::prelude::v1::test]
    fn the_status_heads_the_row_with_its_first_sentence() {
        let heads = |line: &str| {
            let status = Status::line(IconName::Check, Tone::Good, line.into());
            assert_eq!(status.line, line, "screen readers get the whole line");
            (status.title, status.detail)
        };
        assert_eq!(
            heads(RESTART_LINE),
            ("Version 1.3.1 is installed".into(), "Restart Rex Ox to use it. Your sessions keep running.".into())
        );
        assert_eq!(heads("You have the current version."), ("You have the current version".into(), String::new()));
        assert_eq!(heads("Downloading version 1.3.1…"), ("Downloading version 1.3.1…".into(), String::new()));
    }

    #[::core::prelude::v1::test]
    fn a_blocked_restart_says_why_under_the_button() {
        let mut app = TestAppContext::single();
        // Without a restart context, this process can't start its successor.
        let handle = about_with(&mut app, updates::fixture_tarball(false, false));
        assert!(drawn(&mut app, handle, "about-restart"));
        assert!(drawn(&mut app, handle, "about-restart-blocked"));
        // About beside one workspace, in a process that can restart.
        app.update(|cx| updates::restart::Restart::default().install(true, cx));
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let _attached = attached_workspace(&mut app, &rt);
        assert!(drawn(&mut app, handle, "about-restart"));
        assert!(!drawn(&mut app, handle, "about-restart-blocked"));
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
