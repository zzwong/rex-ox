//! A release notice that never changes the installed copy, and a reminder to
//! keep or leave an update after a restart from About Rex Ox.

use std::{
    collections::HashSet,
    fs, io,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use gpui_kit::{prelude::*, *};
use tokio::{runtime::Handle, task::AbortHandle};

use super::{
    Status, inspect,
    install::{NoticeMethod, version},
    listing::Release,
    writer,
};
use crate::{
    last_session, links,
    workspace::{workspace_windows, write_explicit_clipboard},
};

mod poll;

const FIRST_CHECK: Duration = Duration::from_secs(30);
const UPDATE_COMMAND: &str = "curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh -s -- --update";
// The repository publishes a release only after a separate approval, and
// software centres list non-security updates about weekly. Past this age the
// repository or the updater has probably stopped delivering; the installer's
// command installs the release directly.
const REPOSITORY_GRACE: Duration = Duration::from_secs(10 * 24 * 60 * 60);

struct Controller(Entity<Notice>);
impl Global for Controller {}

struct Notice {
    runtime: Handle,
    enabled: bool,
    timer: Option<Task<()>>,
    check: Option<CheckTask>,
    offer: Option<Available>,
    /// The version this client runs while the user has not kept it yet. It
    /// shows ahead of an offer, because the copy can't update until then.
    unconfirmed: Option<String>,
    _unconfirmed_check: Option<Task<()>>,
    owner: Option<AnyWindowHandle>,
    focus: FocusHandle,
    dismissed_here: HashSet<(String, bool)>,
    #[cfg(test)]
    fixture: Option<poll::Fixture>,
}

enum Shown<'a> {
    Unconfirmed(&'a str),
    Offer(&'a Available),
}

const UNCONFIRMED_ACTIONS: &[Action] = &[Action::About, Action::Later];
const UNCONFIRMED_DETAIL: &str = "Try both clients, then open About Rex Ox to keep this version or go back.";

struct CheckTask {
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
    overdue: bool,
}

impl Available {
    fn new(release: Release, method: NoticeMethod, now: SystemTime) -> Self {
        let overdue = release
            .published
            .and_then(|published| now.duration_since(published).ok())
            .is_some_and(|age| age >= REPOSITORY_GRACE);
        Self { release, method, overdue }
    }

    /// The notice a repository install sees before the grace period ends.
    /// Dismissing it leaves the overdue notice to appear once.
    fn early(&self) -> bool {
        matches!(self.method, NoticeMethod::SystemUpdater { .. }) && !self.overdue
    }

    fn actions(&self) -> &'static [Action] {
        use self::Action::*;
        if self.method == NoticeMethod::InApp {
            &[WhatsNew, Install, Later]
        } else if matches!(self.method, NoticeMethod::FinishFirst { .. }) {
            &[WhatsNew, About, Later]
        } else if self.copy_command().is_some() {
            &[WhatsNew, Copy, Later]
        } else {
            &[WhatsNew, Later]
        }
    }

    fn copy_command(&self) -> Option<&'static str> {
        match self.method {
            NoticeMethod::InstallerCommand => Some(UPDATE_COMMAND),
            NoticeMethod::SystemUpdater { command: true } if self.overdue => Some(UPDATE_COMMAND),
            _ => None,
        }
    }

    fn detail(&self) -> &'static str {
        match self.method {
            NoticeMethod::InApp => "You can install it from About Rex Ox. Your sessions keep running.",
            NoticeMethod::FinishFirst { .. } => "Finish the last update in About Rex Ox first.",
            NoticeMethod::InstallerCommand => "Close Rex Ox, then run the update command in a terminal.",
            NoticeMethod::OriginalMethod => "Update Rex Ox the same way you installed it.",
            NoticeMethod::SystemUpdater { .. } if !self.overdue => {
                "Update Rex Ox with your system updater or package manager. Your updater may not list it for a few days."
            }
            NoticeMethod::SystemUpdater { command: true } => {
                "This release came out over a week ago. If your system updater doesn't offer it, run the update command in a terminal, then restart Rex Ox."
            }
            NoticeMethod::SystemUpdater { command: false } => {
                "This release came out over a week ago. If your system updater doesn't offer it, check the updater for errors."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Opens About Rex Ox, where an update the user has not kept is kept or
    /// left, and one that waits for a restart or stopped halfway is finished.
    About,
    WhatsNew,
    /// Opens About Rex Ox, which checks and verifies the release before it
    /// offers to install it. The notice itself only ever read the listing.
    Install,
    Copy,
    Later,
}

impl Action {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::About => "About Rex Ox…",
            Self::WhatsNew => "What's new",
            Self::Install => "Install update…",
            Self::Copy => "Copy update command",
            Self::Later => "Later",
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::About => "update-notice-about",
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

pub(crate) fn install(enabled: bool, runtime: &Handle, cx: &mut App) {
    let notice = cx.new(|cx| Notice {
        runtime: runtime.clone(),
        enabled: false,
        timer: None,
        check: None,
        offer: None,
        unconfirmed: None,
        _unconfirmed_check: None,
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
                if notice.offer.is_some() || notice.unconfirmed.is_some() {
                    notice.owner = notice_window(notice.owner, cx);
                    cx.refresh_windows();
                }
            });
        }
    })
    .detach();
}

pub(crate) fn set_enabled(enabled: bool, cx: &mut App) {
    let Some(notice) = controller(cx) else { return };
    notice.update(cx, |notice, cx| {
        if notice.enabled == enabled {
            return;
        }
        notice.enabled = enabled;
        if enabled {
            notice.schedule(FIRST_CHECK, cx);
        } else {
            notice.timer = None;
            notice.check = None;
            // The reminder is about an update the user installed, not about
            // the automatic check, so it stays.
            if notice.offer.take().is_some() && notice.unconfirmed.is_none() {
                notice.restore_focus(cx);
                cx.refresh_windows();
            }
            if notice.unconfirmed.is_none() {
                notice.owner = None;
            }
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
    let shown = notice.shown(cx)?;
    if notice_window(notice.owner, cx)?.window_id() != window.window_id() {
        return None;
    }
    let focus = notice.focus.clone();
    Some(match shown {
        Shown::Unconfirmed(version) => Card {
            message: format!("You're running Rex Ox {version}."),
            version: version.to_owned(),
            detail: UNCONFIRMED_DETAIL,
            actions: UNCONFIRMED_ACTIONS,
            focus,
        },
        Shown::Offer(offer) => Card {
            message: format!("Rex Ox {} is available.", offer.release.version),
            version: offer.release.version.clone(),
            detail: offer.detail(),
            actions: offer.actions(),
            focus,
        },
    })
}

/// Returns whether the displayed card accepted the action. For
/// `Action::Install` and `Action::About` the caller opens About Rex Ox, then
/// retires the card.
pub(crate) fn dispatch(window: AnyWindowHandle, action: Action, version: &str, cx: &mut App) -> bool {
    let Some(notice) = controller(cx) else { return false };
    notice.update(cx, |notice, cx| {
        // Buttons from an older frame must not act on a different card.
        if notice_window(notice.owner, cx).is_none_or(|owner| owner.window_id() != window.window_id()) {
            return false;
        }
        let offer = match notice.shown(cx) {
            Some(Shown::Unconfirmed(shown)) => {
                if shown != version || !UNCONFIRMED_ACTIONS.contains(&action) {
                    return false;
                }
                if action == Action::Later {
                    notice.unconfirmed = None;
                    notice.settle_owner(cx);
                }
                return true;
            }
            Some(Shown::Offer(offer)) => offer,
            None => return false,
        };
        if offer.release.version != version || !offer.actions().contains(&action) {
            return false;
        }
        match action {
            Action::WhatsNew => {
                links::open(&offer.release.url, cx);
            }
            Action::Install | Action::About => (),
            Action::Copy => {
                let Some(command) = offer.copy_command() else { return false };
                write_explicit_clipboard(command.into(), cx);
            }
            Action::Later => {
                let early = offer.early();
                if let Err(error) = dismiss(version, early) {
                    notice.dismissed_here.insert((version.to_owned(), early));
                    eprintln!("rex-gui: could not save the dismissed update: {error}");
                }
                notice.offer = None;
                notice.settle_owner(cx);
            }
        }
        true
    })
}

/// Takes the card for `version` down once About Rex Ox has its next step.
/// No dismissal is saved, so the next daily check shows an offered release
/// again if it is still not installed.
pub(crate) fn retire(version: &str, cx: &mut App) {
    let Some(notice) = controller(cx) else { return };
    notice.update(cx, |notice, cx| {
        let retired = match notice.shown(cx) {
            Some(Shown::Unconfirmed(shown)) if shown == version => notice.unconfirmed.take().is_some(),
            Some(Shown::Offer(offer)) if offer.release.version == version => notice.offer.take().is_some(),
            _ => false,
        };
        if retired {
            notice.settle_owner(cx);
        }
    });
}

/// Drops what an install or a version change has answered: the offer for the
/// version it `installed`, or the reminder once the user kept or left one.
pub(super) fn settled(installed: Option<&str>, cx: &mut App) {
    let Some(notice) = controller(cx) else { return };
    notice.update(cx, |notice, cx| {
        let dropped = match installed {
            Some(version) => notice.offer.take_if(|offer| offer.release.version == version).is_some(),
            None => notice.unconfirmed.take().is_some(),
        };
        if dropped {
            notice.restore_focus(cx);
            notice.settle_owner(cx);
        }
    });
}

/// After a restart from About Rex Ox, reminds the user to keep the version
/// or go back, if this client runs an update nobody has kept yet.
pub(crate) fn remind_if_unconfirmed(cx: &mut App) {
    let Some(notice) = controller(cx) else { return };
    notice.update(cx, |notice, cx| {
        let unconfirmed = cx.background_executor().spawn(async { inspect().and_then(|status| unconfirmed(&status)) });
        notice._unconfirmed_check = Some(cx.spawn(async move |this, cx| {
            let Some(version) = unconfirmed.await else { return };
            let _ = this.update(cx, |notice, cx| notice.remind(version, cx));
        }));
    });
}

fn unconfirmed(status: &Status) -> Option<String> {
    status.running_version().filter(|_| status.can_keep()).map(str::to_owned)
}

impl Notice {
    /// The card to show. An offer waits while About Rex Ox installs a
    /// release, because a second way in would only compete with it.
    fn shown(&self, cx: &App) -> Option<Shown<'_>> {
        if let Some(version) = &self.unconfirmed {
            return Some(Shown::Unconfirmed(version));
        }
        self.offer.as_ref().filter(|_| !writer::installing(cx)).map(Shown::Offer)
    }

    fn remind(&mut self, version: String, cx: &mut Context<Self>) {
        self.unconfirmed = Some(version);
        self.settle_owner(cx);
    }

    /// Keeps the card in a workspace window while there is one to show.
    fn settle_owner(&mut self, cx: &mut Context<Self>) {
        self.owner = if self.offer.is_some() || self.unconfirmed.is_some() {
            notice_window(self.owner.or_else(|| cx.active_window()), cx)
        } else {
            None
        };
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

    fn check(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        let fixture = self.fixture;
        let worker = self.runtime.spawn(async move {
            #[cfg(test)]
            if let Some(fixture) = fixture {
                return poll::check_fixture(fixture).await;
            }
            poll::check().await
        });
        let abort = worker.abort_handle();
        self.check = Some(CheckTask {
            abort,
            _delivery: cx.spawn(async move |this, cx| {
                let result = worker.await.unwrap_or_default();
                let _ = this.update(cx, |notice, cx| {
                    notice.check = None;
                    if notice.enabled {
                        if result.replace_offer {
                            let was_visible = notice.offer.is_some();
                            notice.offer = result.offer.filter(|offer| {
                                let version = &offer.release.version;
                                let here = |early| notice.dismissed_here.contains(&(version.clone(), early));
                                let early = offer.early();
                                !(here(false) || early && here(true) || dismissed(version, early))
                            });
                            if was_visible && notice.offer.is_none() && notice.unconfirmed.is_none() {
                                notice.restore_focus(cx);
                            }
                            if was_visible || notice.offer.is_some() {
                                notice.settle_owner(cx);
                            }
                        }
                        notice.schedule(result.next, cx);
                    }
                });
            }),
        });
    }
}

fn dismissal_path(offered: &str, early: bool) -> Option<PathBuf> {
    version(offered)?;
    let name = if early { format!("{offered}.early") } else { offered.to_owned() };
    Some(last_session::state_dir()?.join("dismissed-updates").join(name))
}

/// A final dismissal also hides the early notice; an early one hides only that.
fn dismissed(offered: &str, early: bool) -> bool {
    let marked = |early| dismissal_path(offered, early).is_some_and(|path| path.is_file());
    marked(false) || early && marked(true)
}

fn dismiss(offered: &str, early: bool) -> io::Result<()> {
    let path =
        dismissal_path(offered, early).ok_or_else(|| io::Error::other("could not locate the update state file"))?;
    fs::create_dir_all(path.parent().unwrap())?;
    // A marker per version lets two processes dismiss releases without overwriting each other.
    match fs::File::create_new(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests;
