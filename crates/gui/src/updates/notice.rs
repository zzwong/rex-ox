//! A release notice that never changes the installed copy.

use std::{
    collections::HashSet,
    fs, io,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use gpui_kit::{prelude::*, *};
use tokio::{runtime::Handle, task::AbortHandle};

use super::{
    install::{NoticeMethod, version},
    listing::Release,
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
    owner: Option<AnyWindowHandle>,
    focus: FocusHandle,
    dismissed_here: HashSet<(String, bool)>,
    #[cfg(test)]
    fixture: Option<poll::Fixture>,
}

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
        if self.copy_command().is_some() { &[WhatsNew, Copy, Later] } else { &[WhatsNew, Later] }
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
    WhatsNew,
    Copy,
    Later,
}

impl Action {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::WhatsNew => "What's new",
            Self::Copy => "Copy update command",
            Self::Later => "Later",
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::WhatsNew => "update-notice-whats-new",
            Self::Copy => "update-notice-copy",
            Self::Later => "update-notice-later",
        }
    }
}

pub(crate) struct Card {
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
            if notice.offer.take().is_some() {
                notice.restore_focus(cx);
                cx.refresh_windows();
            }
            notice.owner = None;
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
    let offer = notice.offer.as_ref()?;
    if notice_window(notice.owner, cx)?.window_id() != window.window_id() {
        return None;
    }
    Some(Card {
        version: offer.release.version.clone(),
        detail: offer.detail(),
        actions: offer.actions(),
        focus: notice.focus.clone(),
    })
}

/// Returns whether the displayed offer accepted the action.
pub(crate) fn dispatch(window: AnyWindowHandle, action: Action, version: &str, cx: &mut App) -> bool {
    let Some(notice) = controller(cx) else { return false };
    notice.update(cx, |notice, cx| {
        let Some(offer) = &notice.offer else { return false };
        // Buttons from an older frame must not act on a different release.
        if offer.release.version != version
            || !offer.actions().contains(&action)
            || notice_window(notice.owner, cx).is_none_or(|owner| owner.window_id() != window.window_id())
        {
            return false;
        }
        match action {
            Action::WhatsNew => {
                links::open(&offer.release.url, cx);
            }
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
                notice.owner = None;
                cx.refresh_windows();
            }
        }
        true
    })
}

impl Notice {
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
                            if was_visible && notice.offer.is_none() {
                                notice.restore_focus(cx);
                            }
                            notice.owner = if notice.offer.is_some() {
                                notice_window(notice.owner.or_else(|| cx.active_window()), cx)
                            } else {
                                None
                            };
                            if was_visible || notice.offer.is_some() {
                                cx.refresh_windows();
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
