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
    /// Some desktops assign a tile without reporting any tiled edges.
    requested_size: Size<Pixels>,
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
            requested_size: size(px(WIDTH), px(HEIGHT)),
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

    fn fit_height(&mut self, window: &mut Window, cx: &App) {
        let viewport = window.viewport_size();
        if window.is_maximized()
            || window.is_fullscreen()
            || matches!(window.window_decorations(), Decorations::Client { tiling } if tiling.is_tiled())
        {
            return;
        }
        // Wayland can add the client frame around the requested size when the window maps.
        let requested = |actual: Size<Pixels>| {
            (actual.width - self.requested_size.width).abs() < px(1.0)
                && (actual.height - self.requested_size.height).abs() < px(1.0)
        };
        if !requested(viewport) && !requested(window.inner_window_bounds().get_bounds().size) {
            return;
        }
        let Some(content) = self.scroll.bounds_for_item(0) else { return };
        let height = content.size.height;
        if height <= px(0.0) {
            return;
        }
        // The title bar and the frame's insets sit outside the scrolling area.
        let chrome = viewport.height - self.scroll.bounds().size.height;
        let screen = window.display(cx).map(|display| display.visible_bounds().size.height);
        let max = screen.map_or(px(MAX_HEIGHT), |screen| screen.min(px(MAX_HEIGHT)));
        let target = (chrome + height).ceil().min(max).max(px(MIN_HEIGHT));
        if (target - viewport.height).abs() >= px(1.0) {
            self.requested_size = size(viewport.width, target);
            window.resize(self.requested_size);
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
            .child(status_icon(status.icon, status.tone, theme))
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
            .text_color(color(theme.legible(theme.accent, [theme.chrome])))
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
        let ink = |tone| theme.legible(tone, [kit::control_ground(theme, theme.raised)]);
        color(match self {
            Self::Quiet => theme.muted,
            Self::Accent => ink(theme.accent),
            Self::Good => theme.ok,
            Self::Bad => ink(theme.danger),
        })
    }
}

/// The icon at the start of the update card's main row.
fn status_icon(icon: IconName, tone: Tone, theme: &Theme) -> Div {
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
        .child(sized(icon, 16.0).text_color(tone.color(theme)))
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

        // Wayland can deliver focus and a frame before the tile size in the same event batch.
        if cx.compositor_name() != "Wayland" || window.is_window_active() {
            let viewport = window.viewport_size();
            cx.spawn_in(window, async move |this, cx| {
                let _ = this.update_in(cx, |about, window, cx| {
                    if window.viewport_size() == viewport {
                        about.fit_height(window, cx);
                    }
                });
            })
            .detach();
        }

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
                            )
                            .map(|d| crate::kinetic::list(d, &self.scroll)),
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
mod install_tests;
#[cfg(test)]
mod offer_tests;
#[cfg(test)]
mod restart_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod window_tests;
