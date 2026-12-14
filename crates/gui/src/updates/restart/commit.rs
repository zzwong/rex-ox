//! Hold both reservations from offline apply to normal quit. The writer can
//! never infer permission to switch from an earlier frame of About.

use super::*;
use crate::updates::{RunningCopy, transaction::Selection, writer::Writer};
use futures::channel::oneshot;
use std::sync::mpsc;

type Reply = mpsc::SyncSender<Result<(), &'static str>>;

pub(in crate::updates) struct Commit {
    presence: Presence,
    ask: Option<oneshot::Sender<Reply>>,
    guards: Option<Guards>,
    staged: Option<String>,
    deliver: oneshot::Sender<Pending>,
}

pub(super) struct Guards {
    pub reservation: Reservation,
    pub startup: Option<OwnedFd>,
}

pub(in crate::updates) struct Pending {
    guards: Guards,
    pair: Selection,
}

impl Commit {
    pub fn new(cx: &mut Context<Writer>) -> (Self, oneshot::Receiver<Pending>) {
        let (ask, vote) = oneshot::channel::<Reply>();
        let (deliver, pending) = oneshot::channel();
        let presence = cx.try_global::<Presence>().cloned().unwrap_or_default();
        cx.spawn(async move |writer, cx| {
            if let Ok(reply) = vote.await {
                let _ = writer.update(cx, |_, cx| {
                    let _ = reply.send(capture(cx).map(drop));
                });
            }
        })
        .detach();
        (Self { presence, ask: Some(ask), guards: None, staged: None, deliver }, pending)
    }

    pub fn reserve(&mut self, tarball: &Tarball) -> Result<(), Ended> {
        let reservation = self.presence.reserve(&tarball.data).map_err(|e| refused(e.reason()))?;
        let startup = reserve_startup().map_err(refused)?;
        self.guards = Some(Guards { reservation, startup });
        Ok(())
    }

    pub fn authorize(&mut self, tarball: &Tarball, target: &str) -> Result<(), Ended> {
        let veto = || refused("Rex Ox couldn't confirm it can restart. Nothing was switched.");
        if !matches!(RunningCopy::detect(), RunningCopy::SelectedTarball(t) if t == *tarball)
            || !self.guards.as_ref().is_some_and(|g| g.reservation.covers(&tarball.data))
        {
            return Err(veto());
        }
        let staged = tarball.data.join(".rex-ox-installer-v1").join(target).join("bin/rex-gui");
        if Protocol::probe(tarball) != Some(Protocol::Workspaces)
            || Protocol::probe_path(&staged) != Some(Protocol::Workspaces)
        {
            return Err(refused("Both versions must support reopening workspaces. Use Install update instead."));
        }
        self.guards.as_ref().ok_or_else(veto)?.reservation.recheck().map_err(|e| refused(e.reason()))?;
        let (reply, answer) = mpsc::sync_channel(1);
        self.ask.take().ok_or_else(veto)?.send(reply).map_err(|_| veto())?;
        answer.recv_timeout(Duration::from_secs(2)).map_err(|_| veto())?.map_err(refused)?;
        self.staged = Some(target.to_owned());
        Ok(())
    }

    pub fn switched(self, pair: Selection) {
        if let Some(guards) = self.guards
            && self.staged.as_ref() == Some(&pair.name)
        {
            let _ = self.deliver.send(Pending { guards, pair });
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
        let (commit, pending) = writer.update(&mut app, |_, cx| Commit::new(cx));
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
    pub fn restart(self, copy: &RunningCopy, cx: &mut App) -> Result<(), &'static str> {
        let RunningCopy::EarlierTarball(tarball) = copy else { return Err(PREVIOUS_CHANGED) };
        if tarball.selected != self.pair.name.as_str()
            || !self.pair.previous.as_ref().is_some_and(|old| tarball.release == old.name.as_str())
        {
            return Err(PREVIOUS_CHANGED);
        }
        start_reserved(tarball, Protocol::Workspaces, self.guards, Some(self.pair), cx)
    }
}
