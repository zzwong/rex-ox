//! One update notice and one background schedule per desktop process.

use std::{
    collections::HashSet,
    fs, io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

use super::{
    Cancellation, CheckSource, Outcome, Status, apply, begin_check,
    check::{Checked, Offer},
    install::version,
    restart,
};
use crate::{about, workspace::workspace_windows};

const FIRST_CHECK: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

struct Controller(Entity<Notice>);
impl Global for Controller {}

#[derive(Default)]
struct Notice {
    enabled: bool,
    timer: Option<Task<()>>,
    check: Option<(Cancellation, Task<()>)>,
    mutation: Option<Task<()>>,
    phase: Phase,
    owner: Option<AnyWindowHandle>,
    dismissed_here: HashSet<String>,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Offered(Available),
    Rechecking(Available),
    Installing(apply::CancelInstall),
    Restart {
        status: Arc<Status>,
        confirm: bool,
        feedback: Option<&'static str>,
    },
    Restarting,
    Error(String),
}

struct Available {
    version: String,
    status: Arc<Status>,
    offer: Offer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Update,
    Later,
    CancelInstall,
    Restart,
    ConfirmRestart,
    CancelRestart,
    About,
    Dismiss,
}

pub(crate) struct Card {
    pub(crate) version: Option<String>,
    pub(crate) message: String,
    pub(crate) detail: Option<&'static str>,
    pub(crate) actions: Vec<(Action, bool)>,
}

impl Action {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Update => "Update",
            Self::Later => "Later",
            Self::CancelInstall => "Cancel install",
            Self::Restart | Self::ConfirmRestart => "Restart now",
            Self::CancelRestart => "Cancel",
            Self::About => crate::ABOUT_REX_OX,
            Self::Dismiss => "Dismiss",
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Update => "update-notice-update",
            Self::Later => "update-notice-later",
            Self::CancelInstall => "update-notice-cancel-install",
            Self::Restart => "update-notice-restart",
            Self::ConfirmRestart => "update-notice-confirm-restart",
            Self::CancelRestart => "update-notice-cancel-restart",
            Self::About => "update-notice-about",
            Self::Dismiss => "update-notice-dismiss",
        }
    }
}

fn controller(cx: &App) -> Option<Entity<Notice>> {
    cx.try_global::<Controller>().map(|global| global.0.clone())
}

pub(crate) fn install(enabled: bool, cx: &mut App) {
    let notice = cx.new(|_| Notice::default());
    cx.set_global(Controller(notice));
    set_enabled(enabled, cx);
    cx.on_window_closed(|cx, _| refresh(cx)).detach();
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
            // An explicit Update can finish even if automatic checks turn off.
            if !matches!(notice.phase, Phase::Rechecking(_)) {
                notice.check = None;
            }
            if matches!(notice.phase, Phase::Offered(_)) {
                notice.phase = Phase::Idle;
                cx.refresh_windows();
            }
        }
    });
}

pub(crate) fn refresh(cx: &mut App) {
    if controller(cx).is_some_and(|notice| !matches!(notice.read(cx).phase, Phase::Idle)) {
        cx.refresh_windows();
    }
}

pub(crate) fn hide_offer(cx: &mut App) {
    if let Some(notice) = controller(cx) {
        notice.update(cx, |notice, cx| {
            if matches!(notice.phase, Phase::Offered(_)) {
                notice.phase = Phase::Idle;
                cx.refresh_windows();
            }
        });
    }
}

fn notice_window(owner: Option<AnyWindowHandle>, cx: &App) -> Option<AnyWindowHandle> {
    let workspaces = workspace_windows(cx);
    let candidate = |window: &AnyWindowHandle| workspaces.iter().any(|ws| ws.window_id() == window.window_id());
    owner.filter(candidate).or_else(|| workspaces.first().map(|ws| (*ws).into()))
}

pub(crate) fn card(window: AnyWindowHandle, cx: &App) -> Option<Card> {
    let controller = controller(cx)?;
    let notice = controller.read(cx);
    if matches!(notice.phase, Phase::Idle) || notice_window(notice.owner, cx)?.window_id() != window.window_id() {
        return None;
    }
    use self::Action::*;
    let (message, detail, actions) = match &notice.phase {
        Phase::Idle => return None,
        Phase::Offered(available) => {
            if about::shows_offer(&available.version, cx) {
                return None;
            }
            (format!("Rex Ox {} is available.", available.version), None, vec![(Update, true), (Later, true)])
        }
        Phase::Rechecking(_) => ("Checking for updates…".into(), None, vec![]),
        Phase::Installing(cancel) => (
            if cancel.canceled() { apply::CANCELING } else { apply::INSTALLING }.into(),
            None,
            vec![(CancelInstall, !cancel.canceled())],
        ),
        Phase::Restart { status, confirm, feedback } => {
            let blocked = restart::blocked(restart::Surface::Notice, cx);
            let message = format!("Rex Ox {} is installed.", status.selected_version()?);
            if *confirm {
                (
                    message,
                    blocked.or(Some("Restart now? Your sessions and running rex-tui stay open.")),
                    vec![(CancelRestart, true), (ConfirmRestart, blocked.is_none())],
                )
            } else {
                (message, blocked.or(*feedback), vec![(Restart, blocked.is_none()), (Dismiss, true)])
            }
        }
        Phase::Restarting => ("Checking the installed version…".into(), None, vec![]),
        Phase::Error(message) => (message.clone(), None, vec![(About, true), (Dismiss, true)]),
    };
    let version = match &notice.phase {
        Phase::Offered(available) => Some(available.version.clone()),
        _ => None,
    };
    Some(Card { version, message, detail, actions })
}

/// Returns true when the action needs the workspace to open About.
pub(crate) fn dispatch(window: AnyWindowHandle, action: Action, version: Option<&str>, cx: &mut App) -> bool {
    // A click from an older frame must not install or dismiss a different release.
    if !card(window, cx)
        .is_some_and(|card| card.version.as_deref() == version && card.actions.contains(&(action, true)))
    {
        return false;
    }
    controller(cx).is_some_and(|notice| notice.update(cx, |notice, cx| notice.act(action, cx)))
}

impl Notice {
    fn schedule(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(delay);
        self.timer = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |notice, cx| {
                if notice.enabled {
                    if notice.check.is_none() && !matches!(notice.phase, Phase::Installing(_) | Phase::Restarting) {
                        notice.start_check(CheckSource::Automatic, cx);
                    }
                    notice.schedule(CHECK_INTERVAL, cx);
                }
            });
        }));
    }

    fn start_check(&mut self, source: CheckSource, cx: &mut Context<Self>) {
        let (cancel, result) = begin_check(cx.background_executor(), source);
        let task = cx.spawn(async move |this, cx| {
            let result = result.await.unwrap_or_else(|_| Checked::text("Couldn't check for updates."));
            let _ = this.update(cx, |notice, cx| notice.finish_check(result, cx));
        });
        self.check = Some((cancel, task));
    }

    fn finish_check(&mut self, checked: Checked, cx: &mut Context<Self>) {
        // Hold Cancellation until the helper's publication fence is acknowledged.
        let Some((_cancel, _task)) = self.check.take() else { return };
        // A check doesn't replace the result of an explicit install or restart.
        if matches!(self.phase, Phase::Error(_) | Phase::Restart { .. } | Phase::Restarting | Phase::Installing(_)) {
            return;
        }
        let previous = std::mem::take(&mut self.phase);
        let was_visible = !matches!(previous, Phase::Idle);
        let mut message = None;
        let mut current = false;
        let mut skipped = false;
        let published = checked.publish(|status, outcome| match (status, outcome) {
            (Some(status), Outcome::Available(offer)) => {
                if let Some(version) = offer.version(&status, Instant::now()) {
                    self.phase =
                        Phase::Offered(Available { version: version.to_owned(), status: Arc::new(status), offer });
                }
            }
            (_, Outcome::AutomaticDisabled) => skipped = true,
            (status, outcome) => {
                current = matches!(outcome, Outcome::Current { .. });
                if let Phase::Rechecking(old) = &previous {
                    message = Some(outcome.message(status.as_ref().unwrap_or(&old.status)));
                }
            }
        });
        let dismissed_offer = matches!(&self.phase, Phase::Offered(offer)
            if published && (self.dismissed_here.contains(&offer.version) || dismissed(&offer.version)));
        if !published || dismissed_offer {
            self.phase = Phase::Idle;
        }
        if let Phase::Rechecking(old) = previous {
            if skipped {
                self.phase = Phase::Rechecking(old);
                self.start_check(CheckSource::RefreshOffer, cx);
                return;
            }
            match std::mem::take(&mut self.phase) {
                Phase::Offered(next) if next.version == old.version => self.start_install(next.offer, cx),
                Phase::Offered(next) => self.phase = Phase::Offered(next),
                _ => {
                    self.phase =
                        Phase::Error(message.unwrap_or_else(|| {
                            "Couldn't refresh the update offer. Check again in About Rex Ox.".into()
                        }))
                }
            }
        } else if matches!(self.phase, Phase::Idle) && !(published && current || dismissed_offer) {
            // A failed check is silent. Update will recheck an expired offer.
            self.phase = previous;
        }
        let visible = !matches!(self.phase, Phase::Idle);
        self.owner = if visible { notice_window(self.owner.or_else(|| cx.active_window()), cx) } else { None };
        if was_visible || visible {
            cx.refresh_windows();
        }
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) -> bool {
        let mut open_about = false;
        match (action, std::mem::take(&mut self.phase)) {
            (Action::Later, Phase::Offered(available)) => {
                if let Err(error) = dismiss(&available.version) {
                    self.dismissed_here.insert(available.version);
                    eprintln!("rex-gui: could not save the dismissed update: {error}");
                }
            }
            (Action::Update, Phase::Offered(available)) => match available.update_path(Instant::now()) {
                UpdatePath::About => open_about = true,
                UpdatePath::Install => self.start_install(available.offer, cx),
                UpdatePath::Recheck => {
                    self.phase = Phase::Rechecking(available);
                    if self.check.is_none() {
                        self.start_check(CheckSource::RefreshOffer, cx);
                    }
                }
            },
            (Action::CancelInstall, Phase::Installing(cancel)) => {
                cancel.cancel();
                self.phase = Phase::Installing(cancel);
            }
            (Action::Restart, Phase::Restart { status, .. }) => {
                self.phase = Phase::Restart { status, confirm: true, feedback: None };
            }
            (Action::CancelRestart, Phase::Restart { status, .. }) => {
                self.phase = Phase::Restart { status, confirm: false, feedback: None };
            }
            (Action::ConfirmRestart, Phase::Restart { status, confirm: true, .. }) => self.restart(status, cx),
            (Action::Dismiss, Phase::Error(_)) if self.enabled && self.check.is_none() => {
                self.schedule(FIRST_CHECK, cx);
            }
            (Action::Dismiss, Phase::Error(_) | Phase::Restart { .. }) => (),
            (Action::About, Phase::Error(_)) => open_about = true,
            (_, phase) => self.phase = phase,
        }
        if matches!(self.phase, Phase::Idle) {
            self.owner = None;
        }
        cx.refresh_windows();
        open_about
    }

    fn start_install(&mut self, offer: Offer, cx: &mut Context<Self>) {
        self.check = None;
        let Ok((cancel, result)) = apply::begin(cx.background_executor(), offer) else {
            self.phase = Phase::Error(apply::START_FAILED.into());
            return;
        };
        self.phase = Phase::Installing(cancel);
        self.mutation = Some(cx.spawn(async move |this, cx| {
            let result = result.await.unwrap_or_else(|_| apply::Result::lost());
            let _ = this.update(cx, |notice, cx| {
                notice.mutation = None;
                if !result.publish(|result| {
                    notice.phase = match result.status {
                        Some(status) => Phase::Restart { status: Arc::new(status), confirm: false, feedback: None },
                        None => Phase::Error(result.message.into()),
                    };
                }) {
                    notice.phase = Phase::Error(apply::Result::lost().message.into());
                }
                cx.refresh_windows();
            });
        }));
    }

    fn restart(&mut self, status: Arc<Status>, cx: &mut Context<Self>) {
        self.check = None;
        self.phase = Phase::Restarting;
        self.mutation = Some(cx.spawn(async move |this, cx| {
            let (status, eligible) = cx
                .background_executor()
                .spawn(async move {
                    let eligible = restart::preflight(&status);
                    (status, eligible)
                })
                .await;
            let _ = this.update(cx, |notice, cx| {
                notice.mutation = None;
                notice.phase = match eligible {
                    restart::Eligibility::Ready(_) if restart::blocked(restart::Surface::Notice, cx).is_some() => {
                        Phase::Restart { status, confirm: false, feedback: None }
                    }
                    restart::Eligibility::Ready(prepared) => {
                        match restart::start(&status, prepared, restart::Surface::Notice, cx) {
                            Ok(()) => Phase::Idle,
                            Err(message) => Phase::Restart { status, confirm: false, feedback: Some(message) },
                        }
                    }
                    restart::Eligibility::Manual => Phase::Error(restart::MANUAL.into()),
                    restart::Eligibility::Changed => Phase::Error(restart::CHANGED.into()),
                };
                cx.refresh_windows();
            });
        }));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum UpdatePath {
    About,
    Install,
    Recheck,
}

impl Available {
    fn update_path(&self, now: Instant) -> UpdatePath {
        // This helper currently uses the same capability for checking and installing.
        if !self.status.can_check() {
            UpdatePath::About
        } else if self.offer.version(&self.status, now).is_some() {
            UpdatePath::Install
        } else {
            UpdatePath::Recheck
        }
    }
}

fn dismissal_path(root: &Path, offered: &str) -> Option<std::path::PathBuf> {
    version(offered)?;
    Some(root.join("dismissed-updates").join(offered))
}

fn dismissed(offered: &str) -> bool {
    crate::last_session::state_dir().and_then(|root| dismissal_path(&root, offered)).is_some_and(|path| path.is_file())
}

fn dismiss(offered: &str) -> io::Result<()> {
    let path = crate::last_session::state_dir()
        .and_then(|root| dismissal_path(&root, offered))
        .ok_or_else(|| io::Error::other("could not locate the update state file"))?;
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
