//! A release notice that never changes the installed copy itself.

use std::{collections::HashSet, fs, io, path::PathBuf, sync::Arc, time::Duration};

use gpui_kit::{prelude::*, *};
use tokio::{runtime::Handle, task::AbortHandle};

use super::{
    Candidate, background, idle,
    install::{NoticeMethod, PACKAGE_UPDATE_COMMAND, version},
    listing::Release,
    writer,
};
use crate::{
    last_session, links,
    settings::Settings,
    workspace::{workspace_windows, write_explicit_clipboard},
};

mod poll;

pub(super) use poll::LOCK;

const FIRST_CHECK: Duration = Duration::from_secs(30);

struct Controller(Entity<Notice>);
impl Global for Controller {}

struct Notice {
    runtime: Handle,
    enabled: bool,
    downloads: Option<bool>,
    automatic: bool,
    target: Option<super::install::Tarball>,
    downloading: Option<String>,
    ready: Option<Candidate>,
    timer: Option<Task<()>>,
    check: Option<CheckTask>,
    offer: Option<Available>,
    owner: Option<AnyWindowHandle>,
    focus: FocusHandle,
    dismissed_here: HashSet<String>,
    #[cfg(test)]
    fixture: Option<poll::Fixture>,
}

struct CheckTask {
    // A blocking prepare cannot be aborted by dropping a Tokio handle.
    _lifetime: Arc<()>,
    abort: AbortHandle,
    _delivery: Task<()>,
}

impl Drop for CheckTask {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

struct Available {
    release: Release,
    method: NoticeMethod,
}

impl Available {
    fn actions(&self) -> &'static [Action] {
        use self::Action::*;
        if self.method == NoticeMethod::InApp {
            &[WhatsNew, Install, Later]
        } else if self.copy_command().is_some() {
            &[WhatsNew, Copy, Later]
        } else {
            &[WhatsNew, Later]
        }
    }

    fn copy_command(&self) -> Option<&'static str> {
        (self.method == NoticeMethod::InstallerCommand).then_some(PACKAGE_UPDATE_COMMAND)
    }

    fn detail(&self) -> &'static str {
        match self.method {
            NoticeMethod::InApp => "You can install it from About Rex Ox. Your sessions keep running.",
            NoticeMethod::InstallerCommand => "Close Rex Ox, then run the update command in a terminal.",
            NoticeMethod::OriginalMethod => "Update Rex Ox the same way you installed it.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    WhatsNew,
    /// Opens About Rex Ox without granting installation permission.
    Install,
    Copy,
    Later,
}

impl Action {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::WhatsNew => "What's new",
            Self::Install => "Install update…",
            Self::Copy => "Copy update command",
            Self::Later => "Later",
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::WhatsNew => "update-notice-whats-new",
            Self::Install => "update-notice-install",
            Self::Copy => "update-notice-copy",
            Self::Later => "update-notice-later",
        }
    }
}

pub(crate) struct Card {
    pub(crate) message: String,
    /// The version the card is about. Its buttons act only while it still is.
    pub(crate) version: String,
    pub(crate) detail: &'static str,
    pub(crate) actions: &'static [Action],
    pub(crate) focus: FocusHandle,
}

fn controller(cx: &App) -> Option<Entity<Notice>> {
    cx.try_global::<Controller>().map(|global| global.0.clone())
}

pub(crate) fn start(settings: &Settings, runtime: &Handle, cx: &mut App) {
    install(false, runtime, cx);
    configure(settings, cx);
    if !settings.check_for_updates_automatically && settings.download_updates_automatically.is_none() {
        runtime.spawn_blocking(background::discard_if_disabled);
    }
    // A standalone Settings process has no workspace to notify. Observe the
    // committed policy even when checks are off, without polling the feed.
    cx.spawn(async |cx| {
        let mut last = None;
        loop {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let (stamp, policy) = cx
                .background_executor()
                .spawn(async move {
                    use std::os::unix::fs::MetadataExt;
                    let stamp = Settings::settings_path()
                        .and_then(|path| fs::metadata(path).ok())
                        .map(|m| (m.ino(), m.ctime(), m.ctime_nsec()));
                    let policy = (last != Some(stamp)).then(|| {
                        Settings::read_committed().unwrap_or_else(|_| Settings {
                            check_for_updates_automatically: false,
                            download_updates_automatically: Some(false),
                            ..Settings::default()
                        })
                    });
                    (stamp, policy)
                })
                .await;
            last = Some(stamp);
            if let Some(saved) = policy {
                cx.update(|cx| {
                    configure(&saved, cx);
                    for window in
                        cx.windows().into_iter().filter_map(|w| w.downcast::<crate::settings_window::SettingsWindow>())
                    {
                        let _ = window.update(cx, |sw, _, cx| sw.sync_update_policy(&saved, cx));
                    }
                });
            }
        }
    })
    .detach();
}

pub(crate) fn configure(settings: &Settings, cx: &mut App) {
    set_policy(
        settings.check_for_updates_automatically,
        settings.download_updates_automatically,
        settings.install_updates_automatically,
        cx,
    );
}

fn install(enabled: bool, runtime: &Handle, cx: &mut App) {
    let notice = cx.new(|cx| Notice {
        runtime: runtime.clone(),
        enabled: false,
        downloads: None,
        automatic: false,
        target: None,
        downloading: None,
        ready: None,
        timer: None,
        check: None,
        offer: None,
        owner: None,
        focus: cx.focus_handle(),
        dismissed_here: HashSet::new(),
        #[cfg(test)]
        fixture: None,
    });
    cx.set_global(Controller(notice));
    set_enabled(enabled, cx);
    cx.on_window_closed(|cx, _| {
        if let Some(notice) = controller(cx) {
            notice.update(cx, |notice, cx| {
                if notice.offer.is_some() {
                    notice.owner = notice_window(notice.owner, cx);
                    cx.refresh_windows();
                }
            });
        }
    })
    .detach();
}

fn set_enabled(enabled: bool, cx: &mut App) {
    set_policy(enabled, None, false, cx);
}

fn set_policy(enabled: bool, downloads: Option<bool>, automatic: bool, cx: &mut App) {
    let Some(notice) = controller(cx) else { return };
    notice.update(cx, |notice, cx| {
        let automatic = enabled && downloads != Some(false) && automatic;
        let changed = notice.automatic != automatic;
        notice.automatic = automatic;
        if (notice.enabled, notice.downloads) == (enabled, downloads) {
            // Changing only the install preference doesn't cancel a transfer
            // or reset the next check. A ready download can start waiting now.
            if changed {
                if automatic {
                    notice.arm(cx);
                } else {
                    idle::cancel_automatic(cx);
                }
                cx.refresh_windows();
            }
            return;
        }
        idle::cancel_automatic(cx);
        notice.target = None;
        notice.enabled = enabled;
        notice.downloads = downloads;
        notice.check = None;
        notice.downloading = None;
        notice.ready = None;
        notice.timer = None;
        notice.replace(None, cx);
        if !enabled || downloads == Some(false) {
            cx.defer(crate::about::downloads_disabled);
            notice.runtime.spawn_blocking(background::discard_if_disabled);
        }
        if enabled {
            notice.schedule(FIRST_CHECK, cx);
        }
        cx.refresh_windows();
    });
}

pub(crate) fn downloading(cx: &App) -> Option<String> {
    controller(cx)?.read(cx).downloading.clone()
}

pub(crate) fn ready(cx: &App) -> Option<Candidate> {
    controller(cx)?.read(cx).ready.clone()
}

pub(crate) fn forget_ready(cx: &mut App) {
    if let Some(notice) = controller(cx) {
        notice.update(cx, |notice, cx| {
            notice.ready = None;
            idle::cancel_automatic(cx);
        });
    }
}

pub(crate) fn observed(version: Option<&str>, cx: &mut App) {
    let Some(notice) = controller(cx) else { return };
    notice.update(cx, |notice, cx| {
        if notice.ready.as_ref().is_some_and(|c| Some(c.version.as_str()) != version) {
            notice.ready = None;
            idle::cancel_automatic(cx);
        }
        if notice.offer.as_ref().is_some_and(|o| Some(o.release.version.as_str()) != version) {
            notice.replace(None, cx);
        }
    });
}

fn notice_window(owner: Option<AnyWindowHandle>, cx: &App) -> Option<AnyWindowHandle> {
    let workspaces = workspace_windows(cx);
    owner
        .filter(|window| workspaces.iter().any(|ws| ws.window_id() == window.window_id()))
        .or_else(|| workspaces.first().map(|ws| (*ws).into()))
}

pub(crate) fn card(window: AnyWindowHandle, cx: &App) -> Option<Card> {
    let controller = controller(cx)?;
    let notice = controller.read(cx);
    let offer = notice.shown(cx)?;
    if notice_window(notice.owner, cx)?.window_id() != window.window_id() {
        return None;
    }
    let ready = notice.ready.as_ref().is_some_and(|c| c.version == offer.release.version);
    let status = if ready { "ready to install" } else { "available" };
    let scheduled = idle::version(cx) == Some(&offer.release.version);
    Some(Card {
        message: format!("Rex Ox {} is {status}.", offer.release.version),
        version: offer.release.version.clone(),
        detail: if scheduled && idle::waiting_for_close(cx) || ready && notice.automatic && idle::failure(cx).is_some()
        {
            "Automatic installation is paused. See About Rex Ox for details."
        } else if scheduled {
            "Rex Ox will reopen when all windows are hidden. Later skips this version."
        } else if ready {
            "Your sessions keep running."
        } else {
            offer.detail()
        },
        actions: offer.actions(),
        focus: notice.focus.clone(),
    })
}

/// Returns whether the displayed card accepted the action. For
/// `Action::Install` the caller opens About Rex Ox, then retires the card.
pub(crate) fn dispatch(window: AnyWindowHandle, action: Action, version: &str, cx: &mut App) -> bool {
    let Some(notice) = controller(cx) else { return false };
    notice.update(cx, |notice, cx| {
        // Buttons from an older frame must not act on a different card.
        if notice_window(notice.owner, cx).is_none_or(|owner| owner.window_id() != window.window_id()) {
            return false;
        }
        let Some(offer) = notice.shown(cx) else { return false };
        if offer.release.version != version || !offer.actions().contains(&action) {
            return false;
        }
        match action {
            Action::WhatsNew => {
                links::open(&offer.release.url, cx);
            }
            Action::Install => (),
            Action::Copy => {
                let Some(command) = offer.copy_command() else { return false };
                write_explicit_clipboard(command.into(), cx);
            }
            Action::Later => {
                if super::idle::version(cx) == Some(version) {
                    super::idle::cancel(cx);
                }
                notice.skip(version, cx);
            }
        }
        true
    })
}

/// Takes the card for `version` down once About Rex Ox has its next step.
/// No dismissal is saved, so the next scheduled check shows an offered release
/// again if it is still not installed.
pub(crate) fn retire(version: &str, cx: &mut App) {
    let Some(notice) = controller(cx) else { return };
    notice.update(cx, |notice, cx| {
        let retired = notice.shown(cx).is_some_and(|offer| offer.release.version == version);
        notice.offer.take_if(|_| retired);
        if retired {
            notice.settle_owner(cx);
        }
    });
}

/// Drops the offer for the version an install from About Rex Ox installed.
pub(super) fn settled(installed: &str, cx: &mut App) {
    let Some(notice) = controller(cx) else { return };
    notice.update(cx, |notice, cx| {
        notice.ready.take_if(|candidate| candidate.version == installed);
        if notice.offer.take_if(|offer| offer.release.version == installed).is_some() {
            notice.restore_focus(cx);
            notice.settle_owner(cx);
        }
    });
}

pub(super) fn skip(version: &str, cx: &mut App) {
    if let Some(notice) = controller(cx) {
        notice.update(cx, |notice, cx| notice.skip(version, cx));
    }
}

impl Notice {
    fn skip(&mut self, version: &str, cx: &mut Context<Self>) {
        self.dismissed_here.insert(version.to_owned());
        if dismiss(version).is_err() {
            let saved = backup_paths(version).is_some_and(|paths| paths.iter().any(|path| save_marker(path).is_ok()))
                || self.target.as_ref().is_some_and(|copy| {
                    super::transaction::Journal::open(&copy.data).and_then(|j| j.record_skip(version)).is_ok()
                });
            let message = if saved {
                format!(
                    "Couldn't save Later in the usual folder. Rex Ox saved a backup and will skip version {version}."
                )
            } else {
                format!(
                    "Couldn't save Later. Version {version} is skipped for this run. Turn off automatic installation before reopening Rex Ox."
                )
            };
            // The notice owner may be handling the click right now.
            cx.defer(move |cx| writer::tell_a_workspace(message, true, cx));
        }
        if self.offer.take_if(|offer| offer.release.version == version).is_some() {
            self.restore_focus(cx);
            self.settle_owner(cx);
        }
    }

    fn arm(&self, cx: &mut App) {
        if self.automatic
            && let (Some(copy), Some(candidate)) = (&self.target, &self.ready)
            && !self.dismissed_here.contains(&candidate.version)
        {
            idle::automatic(copy, candidate, cx);
        }
    }

    /// The card to show. An offer waits while About Rex Ox installs a
    /// release, because a second way in would only compete with it.
    fn shown(&self, cx: &App) -> Option<&Available> {
        self.offer.as_ref().filter(|_| !writer::installing(cx))
    }

    /// Keeps the card in a workspace window while there is one to show.
    fn settle_owner(&mut self, cx: &mut Context<Self>) {
        self.owner =
            if self.offer.is_some() { notice_window(self.owner.or_else(|| cx.active_window()), cx) } else { None };
        cx.refresh_windows();
    }

    fn restore_focus(&self, cx: &mut Context<Self>) {
        let Some(owner) =
            notice_window(self.owner, cx).and_then(|owner| owner.downcast::<crate::workspace::Workspace>())
        else {
            return;
        };
        let focus = self.focus.clone();
        cx.defer(move |cx| {
            let _ = owner.update(cx, |workspace, window, cx| {
                if focus.contains_focused(window, cx) {
                    workspace.surface.focus.focus(window, cx);
                }
            });
        });
    }

    fn schedule(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(delay);
        self.timer = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |notice, cx| {
                if notice.enabled {
                    notice.check(cx);
                }
            });
        }));
    }

    fn replace(&mut self, offer: Option<Available>, cx: &mut Context<Self>) {
        let was_visible = self.offer.is_some();
        self.offer = offer.filter(|offer| {
            let version = &offer.release.version;
            !(self.dismissed_here.contains(version) || dismissed(version))
        });
        if was_visible && self.offer.is_none() {
            self.restore_focus(cx);
        }
        if was_visible || self.offer.is_some() {
            self.settle_owner(cx);
        }
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        let fixture = self.fixture;
        let worker = self.runtime.spawn(async move {
            #[cfg(test)]
            if let Some(fixture) = fixture {
                return (poll::check_fixture(fixture).await, None);
            }
            let result = poll::check().await;
            let target = if result.offer.as_ref().is_some_and(|offer| offer.method == NoticeMethod::InApp) {
                tokio::task::spawn_blocking(background::target).await.unwrap_or_default()
            } else {
                None
            };
            (result, target)
        });
        let abort = worker.abort_handle();
        let lifetime = Arc::new(());
        let active = Arc::downgrade(&lifetime);
        let runtime = self.runtime.clone();
        self.check = Some(CheckTask {
            _lifetime: lifetime,
            abort,
            _delivery: cx.spawn(async move |this, cx| {
                let (mut result, target) = worker.await.unwrap_or_default();
                let mut ready = None;
                if let (Some(copy), Some(offer)) = (target.clone(), &result.offer) {
                    let version = offer.release.version.clone();
                    let _ = this.update(cx, |notice, cx| {
                        notice.downloading = Some(version.clone());
                        notice.replace(None, cx);
                        cx.refresh_windows();
                    });
                    let prepared = runtime
                        .spawn_blocking(move || background::prepare(&copy, &version, || active.upgrade().is_none()))
                        .await;
                    match prepared {
                        Ok(background::Result::Ready(candidate)) => ready = Some(candidate),
                        Ok(background::Result::Busy) => {
                            result.offer = None;
                            result.next = Duration::from_secs(5);
                        }
                        // A failed listing save also invalidates permission. Don't
                        // turn it into a five-second network retry loop.
                        Ok(background::Result::Cancelled) => result.offer = None,
                        _ => (),
                    }
                }
                let _ = this.update(cx, |notice, cx| {
                    notice.check = None;
                    notice.downloading = None;
                    if result.replace_offer {
                        notice.ready = ready;
                        notice.target = target;
                        let version = result.offer.as_ref().map(|o| o.release.version.clone());
                        notice.replace(result.offer, cx);
                        cx.defer(move |cx| crate::about::listing_changed(version.as_deref(), cx));
                        cx.defer(|cx| {
                            if let Some(controller) = controller(cx) {
                                controller.update(cx, |notice, cx| notice.arm(cx));
                            }
                        });
                        cx.refresh_windows();
                    }
                    notice.schedule(result.next, cx);
                });
            }),
        });
    }
}

fn dismissal_path(offered: &str) -> Option<PathBuf> {
    version(offered)?;
    Some(last_session::state_dir()?.join("dismissed-updates").join(offered))
}

// The dismissal directory can be read-only even when its parent is
// writable. The settings profile is independent of a read-only state root.
fn backup_paths(offered: &str) -> Option<[PathBuf; 2]> {
    version(offered)?;
    let marker = format!("skipped-update-{offered}");
    Some([last_session::state_dir()?.join(&marker), Settings::settings_path()?.with_file_name(marker)])
}

pub(super) fn dismissed(offered: &str) -> bool {
    // Only absence is permission. An unreadable marker must not undo Later.
    let absent = |path: PathBuf| path.symlink_metadata().is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
    !dismissal_path(offered).is_some_and(absent)
        || !backup_paths(offered).is_some_and(|paths| paths.into_iter().all(absent))
}

pub(super) fn dismiss(offered: &str) -> io::Result<()> {
    let path = dismissal_path(offered).ok_or_else(|| io::Error::other("could not locate the update state file"))?;
    save_marker(&path)
}

fn save_marker(path: &std::path::Path) -> io::Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    // A marker per version lets two processes dismiss releases without overwriting each other.
    match fs::File::create_new(path) {
        Ok(file) => {
            file.sync_all()?;
            fs::File::open(dir)?.sync_all()
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
pub(crate) fn fixture_ready(runtime: &Handle, cx: &mut App) {
    install(false, runtime, cx);
    controller(cx).unwrap().update(cx, |notice, _| notice.ready = Some(super::cache::tests::candidate()));
}

#[cfg(test)]
mod tests;
