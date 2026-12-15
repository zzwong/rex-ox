//! Hold both reservations from offline apply to normal quit. The writer can
//! never infer permission to switch from an earlier frame of About.

use super::*;
use crate::updates::{RunningCopy, idle, transaction::Selection, writer::Writer};
use futures::channel::oneshot;
use std::sync::mpsc;

type Reply = mpsc::SyncSender<Result<Option<idle::Vote>, &'static str>>;

pub(in crate::updates) struct Commit {
    presence: Presence,
    ask: Option<oneshot::Sender<Reply>>,
    guards: Option<Guards>,
    staged: Option<String>,
    idle: Option<idle::Ticket>,
    vote: Option<idle::Vote>,
    deliver: Option<oneshot::Sender<Decision>>,
}

pub(super) struct Guards {
    pub reservation: Reservation,
    pub startup: Option<OwnedFd>,
}

pub(in crate::updates) enum Decision {
    Deferred,
    Switched(Pending),
}

pub(in crate::updates) struct Pending {
    guards: Guards,
    pub pair: Selection,
}

impl Commit {
    pub fn new(mode: Relaunch, cx: &mut Context<Writer>) -> (Self, oneshot::Receiver<Decision>) {
        let idle = match mode {
            Relaunch::Idle(ticket) => Some(ticket),
            Relaunch::Now(_) => None,
        };
        let (ask, vote) = oneshot::channel::<Reply>();
        let (deliver, pending) = oneshot::channel();
        let presence = cx.try_global::<Presence>().cloned().unwrap_or_default();
        cx.spawn(async move |writer, cx| {
            if let Ok(reply) = vote.await {
                let _ = writer.update(cx, |_, cx| {
                    let result = capture(mode, cx).map(drop).and_then(|_| {
                        if idle.is_some_and(|ticket| !idle::authorize(ticket, cx)) {
                            return Err("Rex Ox is waiting for all windows to be hidden.");
                        }
                        Ok(idle.map(|_| idle::watch_vote(cx)))
                    });
                    let _ = reply.send(result);
                });
            }
        })
        .detach();
        (
            Self { presence, ask: Some(ask), guards: None, staged: None, idle, vote: None, deliver: Some(deliver) },
            pending,
        )
    }

    // An explicit veto is distinguishable from losing the worker or its reply.
    fn defer(&mut self, reason: &str) -> Ended {
        if self.idle.is_some()
            && let Some(deliver) = self.deliver.take()
        {
            let _ = deliver.send(Decision::Deferred);
        }
        refused(reason)
    }

    pub fn reserve(&mut self, tarball: &Tarball) -> Result<(), Ended> {
        let reservation = self.presence.reserve(&tarball.data).map_err(|e| match e {
            Blocked::Peer => self.defer(e.reason()),
            _ => refused(e.reason()),
        })?;
        let startup = reserve_startup().map_err(|reason| self.defer(reason))?;
        self.guards = Some(Guards { reservation, startup });
        Ok(())
    }

    pub fn automatic(&self) -> bool {
        self.idle.is_some_and(|ticket| ticket.automatic())
    }

    pub fn authorize(
        &mut self,
        tarball: &Tarball,
        target: &str,
        offered: &str,
    ) -> Result<Option<std::fs::File>, Ended> {
        let veto = || refused("Rex Ox couldn't confirm it can restart. Nothing was switched.");
        if !matches!(RunningCopy::detect(), RunningCopy::SelectedTarball(t) if t == *tarball)
            || !self.guards.as_ref().is_some_and(|g| g.reservation.covers(&tarball.data))
        {
            return Err(veto());
        }
        let staged = tarball.data.join(".rex-ox-installer-v1").join(target).join("bin/rex-gui");
        if self.idle.is_some() {
            if !Protocol::supports_quiet(&tarball.bin.join("rex-gui")) || !Protocol::supports_quiet(&staged) {
                return Err(refused("This update can't reopen windows quietly. Use Install Update and Relaunch."));
            }
        } else if Protocol::probe(tarball) != Some(Protocol::Workspaces)
            || Protocol::probe_path(&staged) != Some(Protocol::Workspaces)
        {
            return Err(refused("Both versions must support reopening workspaces. Use Install update instead."));
        }
        self.guards.as_ref().ok_or_else(veto)?.reservation.recheck().map_err(|e| self.defer(e.reason()))?;
        let (reply, answer) = mpsc::sync_channel(1);
        self.ask.take().ok_or_else(veto)?.send(reply).map_err(|_| veto())?;
        self.vote =
            answer.recv_timeout(Duration::from_secs(2)).map_err(|_| veto())?.map_err(|reason| self.defer(reason))?;
        let permission = match self.idle {
            Some(ticket) => ticket.permission(tarball, offered).map_err(|_| veto())?,
            None => None,
        };
        self.staged = Some(target.to_owned());
        Ok(permission)
    }

    pub fn send(&mut self, send: impl FnOnce()) -> Result<(), Ended> {
        if let Some(vote) = self.vote.take() {
            if !vote.send(send) {
                return Err(self.defer("Rex Ox is waiting for all windows to be hidden."));
            }
        } else if self.idle.is_none() {
            send();
        } else {
            return Err(refused("Rex Ox couldn't confirm it can restart. Nothing was switched."));
        }
        Ok(())
    }

    pub fn switched(self, pair: Selection) {
        if let Some(guards) = self.guards
            && self.staged.as_ref() == Some(&pair.name)
            && let Some(deliver) = self.deliver
        {
            let _ = deliver.send(Decision::Switched(Pending { guards, pair }));
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn guarded_commit_denied_at_the_stage_keeps_the_download_and_selection() {
    use crate::updates::{coordinator, writer};
    coordinator::tests::offline(|base, _| {
        let mut app = TestAppContext::single();
        let writer = app.update(|cx| {
            cx.set_global(Presence::enter(&base.data, None).unwrap());
            writer::writer(cx)
        });
        let (commit, pending) = writer.update(&mut app, |_, cx| Commit::new(Relaunch::Now(Default::default()), cx));
        // The test process is not the selected GUI, even with valid assets and leases.
        let result = coordinator::install(&base, "9.0.2", None, Some(commit), |_| {});
        assert!(matches!(result, Ended::Blocked(_)), "{result:?}");
        assert!(base.data.join(".rex-ox-update-v1/transaction.json").exists());
        assert!(futures::executor::block_on(pending).is_err());
        assert_eq!(base.reread().unwrap(), base);
        assert_eq!(coordinator::inspect(&base).unwrap().ready.unwrap().version, "9.0.2");
    });
}

fn refused(message: &str) -> Ended {
    Ended::Blocked(message.into())
}

impl Pending {
    pub fn reserve_quiet(tarball: &Tarball, pair: Selection, presence: &Presence) -> Result<Self, &'static str> {
        let reservation = presence.reserve(&tarball.data).map_err(Blocked::reason)?;
        let startup = reserve_startup()?;
        if !Protocol::supports_quiet(&tarball.bin.join("rex-gui"))
            || super::super::transaction::Journal::open(&tarball.data)
                .and_then(|j| j.installed_pair(tarball))
                .ok()
                .flatten()
                .as_ref()
                != Some(&pair)
        {
            return Err(PREVIOUS_CHANGED);
        }
        reservation.recheck().map_err(Blocked::reason)?;
        Ok(Self { guards: Guards { reservation, startup }, pair })
    }

    pub fn clear(&self) -> bool {
        self.guards.reservation.recheck().is_ok()
    }

    pub fn restart(self, copy: &RunningCopy, mode: Relaunch, cx: &mut App) -> Result<(), &'static str> {
        let RunningCopy::EarlierTarball(tarball) = copy else { return Err(PREVIOUS_CHANGED) };
        if tarball.selected != self.pair.name.as_str()
            || !self.pair.previous.as_ref().is_some_and(|old| tarball.release == old.name.as_str())
        {
            return Err(PREVIOUS_CHANGED);
        }
        start_reserved(tarball, Protocol::Workspaces, self.guards, Some(self.pair), mode, cx)
    }
}
