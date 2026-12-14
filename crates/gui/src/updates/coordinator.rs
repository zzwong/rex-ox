//! The notice and the app writer share preparation. Only the writer can vote
//! on a stage, after an explicit request or a fresh idle authorization.

use super::{
    cache::{Cache, Candidate},
    install::{Tarball, version},
    latest,
    restart::Commit,
    runner::{Ended, Invocation, Phase, no_vote},
    transaction::{Journal, Selection},
};
use std::{
    io,
    time::{Duration, SystemTime},
};

#[cfg(test)]
pub(super) mod tests;

pub(crate) struct Snapshot {
    pub version: String,
    pub ready: Option<Candidate>,
    pub recovered: Option<String>,
}

fn superseded(offered: &str) -> bool {
    let now = latest::millis(SystemTime::now());
    crate::last_session::state_dir()
        .and_then(|dir| latest::validated(&dir, now).ok())
        .and_then(|(state, _)| state.shared(now, latest::INTERVAL, None))
        .is_some_and(|(reply, _)| reply.is_ok_and(|release| release.version != offered))
}

pub(crate) fn inspect(tarball: &Tarball) -> io::Result<Snapshot> {
    // After a background cancellation the installer shell may be reaped
    // before its transfer helpers close their inherited journal descriptors.
    let journal = super::presence::wait(Duration::from_millis(500), || Journal::open(&tarball.data))?;
    let selected = journal.inspect(tarball)?;
    let recovered = journal
        .failed()?
        .filter(|pair| pair.previous.as_ref() == Some(&selected.current))
        .map(|pair| pair.current.version);
    // Cache eviction must never prevent inspection or offline rollback.
    let ready = Cache::open(tarball).ok().and_then(|cache| {
        let candidate = cache.lookup(&selected).ok()??;
        if recovered.as_ref() == Some(&candidate.version) || superseded(&candidate.version) {
            let _ = cache.clear();
            return None;
        }
        Some(candidate)
    });
    Ok(Snapshot { version: selected.version.clone(), ready, recovered })
}

fn storage(_: io::Error) -> Ended {
    Ended::Refused(Some("Couldn't use the private update cache. Check free space and permissions.".into()))
}

pub(super) fn prepare(
    tarball: &Tarball,
    journal: &Journal,
    cache: &Cache,
    before: &Selection,
    offered: &str,
    report: &mut dyn FnMut(Phase),
    allowed: Option<&dyn Fn() -> bool>,
) -> Result<Candidate, Ended> {
    let incoming = cache.incoming().map_err(storage)?;
    let tag = format!("v{offered}");
    let mut flags = vec!["--prepare-tarball", "--version", &tag, "--base", &before.name];
    if allowed.is_some() {
        flags.push("--background");
    }
    let run = Invocation { tarball, flags: &flags, directory: Some(&incoming.0), locks: &[&journal.0, &cache.0] };
    let packet = run.download(report, allowed)?;
    if allowed.is_some_and(|check| !check()) {
        return Err(changed_offer());
    }
    let mut candidate = Candidate::from_packet(&packet, offered, before).map_err(storage)?;
    candidate.background = allowed.is_some();
    cache.publish(&candidate).map_err(storage)?;
    Ok(candidate)
}

fn changed_offer() -> Ended {
    Ended::Refused(Some("The offer changed. Check for updates again.".into()))
}

pub(super) fn pin(tarball: &Tarball, offered: &str, pinned: Option<&Candidate>) -> Result<Candidate, Ended> {
    let journal =
        super::presence::wait(Duration::from_millis(500), || Journal::open(&tarball.data)).map_err(storage)?;
    let before = journal.inspect(tarball).map_err(|_| Ended::Unknown)?;
    let (cache, mut saved) = candidate(tarball, &journal, &before, offered, pinned, |_| {})?;
    cache.keep(&mut saved).map_err(storage)?;
    Ok(saved)
}

fn candidate(
    tarball: &Tarball,
    journal: &Journal,
    before: &Selection,
    offered: &str,
    pinned: Option<&Candidate>,
    mut report: impl FnMut(Phase),
) -> Result<(Cache, Candidate), Ended> {
    if version(offered) <= version(&before.version) {
        return Err(changed_offer());
    }
    if journal
        .failed()
        .map_err(storage)?
        .is_some_and(|pair| pair.version == offered && pair.previous.as_ref() == Some(&before.current))
    {
        return Err(Ended::Blocked(format!("Version {offered} didn't open. Wait for a newer release.")));
    }
    let cache = Cache::open(tarball).map_err(storage)?;
    let saved = cache.lookup(before).map_err(storage)?;
    if superseded(offered) {
        if saved.as_ref().is_some_and(|c| c.version == offered) {
            cache.clear().map_err(storage)?;
        }
        return Err(changed_offer());
    }
    let candidate = match saved {
        Some(c) if c.version == offered && pinned.is_none_or(|expected| expected.same_download(&c)) => c,
        _ if pinned.is_some() => {
            return Err(Ended::Refused(Some("The saved download changed. Check for updates again.".into())));
        }
        _ => prepare(tarball, journal, &cache, before, offered, &mut report, None)?,
    };
    Ok((cache, candidate))
}

fn update(
    tarball: &Tarball,
    journal: &Journal,
    before: &Selection,
    offered: &str,
    pinned: Option<&Candidate>,
    mut commit: Option<&mut Commit>,
    mut report: impl FnMut(Phase),
) -> Result<String, Ended> {
    if commit.as_ref().is_some_and(|c| c.automatic())
        && (pinned.is_none() || journal.suppressed(offered).map_err(storage)?)
    {
        return Err(changed_offer());
    }
    let (cache, candidate) = candidate(tarball, journal, before, offered, pinned, &mut report)?;
    report(Phase::Prepared);
    if let Some(commit) = &mut commit {
        commit.reserve(tarball)?;
    }
    let assets = cache.assets().map_err(storage)?;
    let tag = format!("v{offered}");
    let run = Invocation {
        tarball,
        flags: &["--apply-tarball", "--version", &tag, "--base", &before.name, "--receipt", &candidate.receipt],
        directory: Some(&assets.0),
        locks: &[&journal.0, &cache.0],
    };
    let mut vetoed = false;
    let mut denied = None;
    let result = run.run(|packet, channel| {
        if superseded(offered) {
            vetoed = true;
            return Err(io::ErrorKind::InvalidData.into());
        }
        let vote = journal.vote(packet, before, &candidate)?;
        let send = || {
            let _ = channel.send(vote.as_bytes());
        };
        if let Some(commit) = &mut commit {
            let target = packet.rsplit_once(' ').ok_or(io::ErrorKind::InvalidData)?.1;
            // Hold settings.lock until the UI vote and the nonblocking send
            // have been serialized against any new restart blocker.
            let _permission = commit.authorize(tarball, target, offered).map_err(|reason| {
                denied = Some(reason);
                io::ErrorKind::PermissionDenied
            })?;
            // A listing may have finished while the probes or UI were busy.
            if superseded(offered) {
                vetoed = true;
                return Err(io::ErrorKind::InvalidData.into());
            }
            commit.send(send).map_err(|reason| {
                denied = Some(reason);
                io::ErrorKind::PermissionDenied
            })?;
        } else {
            send();
        }
        report(Phase::Installing);
        Ok(())
    });
    if let Some(reason) = denied {
        return Err(reason);
    }
    if vetoed {
        // A later failed or expired check can't tell us this download lost its offer.
        cache.clear().map_err(storage)?;
        return Err(changed_offer());
    }
    if matches!(result, Err(Ended::Refused(_))) {
        // A failed recheck must not trap a manual retry on damaged bytes.
        let _ = cache.clear();
    }
    result
}

pub(super) fn install(
    tarball: &Tarball,
    offered: &str,
    pinned: Option<&Candidate>,
    mut commit: Option<Commit>,
    report: impl FnMut(Phase),
) -> Ended {
    let result = change(tarball, Some(offered), |journal, before| {
        update(tarball, journal, before, offered, pinned, commit.as_mut(), report)
    });
    match result {
        Err(ended) => ended,
        Ok(pair) => {
            let done = installed(&pair);
            if let Some(commit) = commit {
                commit.switched(pair);
            }
            done
        }
    }
}

fn installed(pair: &Selection) -> Ended {
    Ended::Done { version: Some(pair.version.clone()), unchanged: false }
}

pub(super) fn rollback(tarball: &Tarball) -> Ended {
    rollback_pair(tarball, None).map_or_else(|ended| ended, |pair| installed(&pair))
}

pub(super) fn rollback_pair(tarball: &Tarball, expected: Option<&Selection>) -> Result<Selection, Ended> {
    change(tarball, None, |journal, before| {
        let saved = before.previous.as_ref().ok_or(Ended::Unknown)?;
        if let Some(expected) = expected {
            if before != expected {
                return Err(Ended::Unknown);
            }
            journal.record_failure(before).map_err(|_| Ended::Unknown)?;
            let _ = super::notice::dismiss(&before.version);
        }
        Invocation {
            tarball,
            flags: &["--rollback-pair", &before.name, &saved.name, &before.identity, &saved.identity],
            directory: None,
            locks: &[&journal.0],
        }
        .run(no_vote)
    })
}

fn change(
    tarball: &Tarball,
    offered: Option<&str>,
    run: impl FnOnce(&Journal, &Selection) -> Result<String, Ended>,
) -> Result<Selection, Ended> {
    let journal = Journal::open(&tarball.data).map_err(|_| Ended::Unknown)?;
    let before = journal.inspect(tarball).map_err(|_| Ended::Unknown)?;
    let result = run(&journal, &before);
    // Reacquire rather than sharing a lock with a child past its deadline.
    drop(journal);
    let journal = Journal::open(&tarball.data).map_err(|_| Ended::Unknown)?;
    let now = tarball.reread().ok_or(Ended::Unknown)?;
    let after = journal.inspect(&now).map_err(|_| Ended::Unknown)?;
    if after.current == before.current && after.previous == before.previous {
        return Err(result.err().unwrap_or(Ended::Unknown));
    }
    let switched = match offered {
        Some(offered) => after.version == offered && after.previous.as_ref() == Some(&before.current),
        None => Some(&after.current) == before.previous.as_ref() && after.previous.is_none(),
    };
    if !switched {
        return Err(Ended::Unknown);
    }
    // A previous installer may have left neither a GUI proposal nor a
    // version receipt. The verified pair still identifies what we removed.
    if offered.is_none() {
        journal.record_rollback(&before.version).map_err(|_| Ended::Unknown)?;
    }
    if let Ok(cache) = Cache::open(tarball) {
        let _ = cache.clear();
    }
    Ok(after)
}
