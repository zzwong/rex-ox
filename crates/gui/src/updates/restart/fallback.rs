//! A single fallback belongs to this handoff, never to a journal replay.

use super::*;
use crate::updates::{coordinator, transaction::Journal};

#[derive(Debug)]
pub(super) struct Spawn(pub io::Error);
impl std::fmt::Display for Spawn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for Spawn {}

#[derive(Debug, PartialEq, Eq)]
enum Attempt {
    Ready,
    Failed,
    Unknown,
}

fn outcome(result: anyhow::Result<Restarted>, child: Option<&mut Child>, deadline: Instant) -> Attempt {
    if Instant::now() >= deadline {
        return Attempt::Unknown;
    }
    match result {
        Ok(Restarted::Ready) => return Attempt::Ready,
        Ok(Restarted::Unconfirmed) => return Attempt::Unknown,
        Err(error) if error.is::<Spawn>() => return Attempt::Failed,
        // A local observation error may have lost a valid acknowledgement.
        // Even reaping the child later cannot recover that information.
        Err(error) => match error.downcast_ref::<io::Error>().map(io::Error::kind) {
            Some(io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe) => (),
            _ => return Attempt::Unknown,
        },
    }
    let Some(child) = child else { return Attempt::Unknown };
    // Socket EOF can precede waitability by a scheduling turn. Neither EOF
    // nor an unreadable reply alone is evidence the child is gone.
    let reap_until = deadline.min(Instant::now() + Duration::from_millis(250));
    while Instant::now() < reap_until {
        match child.try_wait() {
            // The supervisor can be descheduled during the final check.
            Ok(Some(_)) if Instant::now() < reap_until => return Attempt::Failed,
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(10).min(reap_until.saturating_duration_since(Instant::now())))
            }
            _ => return Attempt::Unknown,
        }
    }
    Attempt::Unknown
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn guarded_attempt_requires_spawn_failure_or_a_reaped_child() {
    let dir = tempfile::tempdir().unwrap();
    let file = tempfile::tempfile().unwrap();
    let mut request = super::tests::install(dir.path(), "#!/bin/sh\nexit 42\n");
    request.restore = true;
    let gui = request.bin.join("rex-gui");
    assert_eq!(attempt(&request, b"{}", None, &file), Attempt::Failed);
    fs::remove_file(gui).unwrap();
    assert_eq!(attempt(&request, b"{}", None, &file), Attempt::Failed);
    let deadline = Instant::now() + GUARDED_LIMIT;
    assert_eq!(outcome(Err(io::Error::from(io::ErrorKind::InvalidData).into()), None, deadline), Attempt::Unknown);
    let mut child =
        Command::new("/bin/sh").args(["-c", "printf malformed; exec sleep 5"]).stdout(Stdio::piped()).spawn().unwrap();
    let pipe = child.stdout.take().unwrap();
    let result = observe(&mut child, pipe, deadline);
    let observed = outcome(result, Some(&mut child), deadline);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(observed, Attempt::Unknown);
    let lost = Err(io::Error::from(io::ErrorKind::InvalidData).into());
    assert_eq!(outcome(lost, Some(&mut child), deadline), Attempt::Unknown);
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn silent_child_loses_fallback_eligibility_at_the_hard_limit() {
    let mut child = Command::new("/bin/sleep").arg("2").stdout(Stdio::piped()).spawn().unwrap();
    let pipe = child.stdout.take().unwrap();
    let deadline = Instant::now() + Duration::from_millis(80);
    let result = observe(&mut child, pipe, deadline);
    let live = child.try_wait().unwrap().is_none();
    if live {
        child.kill().unwrap();
    }
    child.wait().unwrap();
    assert!(live);
    assert_eq!(outcome(result, Some(&mut child), deadline), Attempt::Unknown);
    assert_eq!(outcome(Ok(Restarted::Ready), Some(&mut child), Instant::now() + READY_LIMIT), Attempt::Ready);
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn eof_before_the_deadline_cannot_authorize_a_later_exit() {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "sleep 0.1; exec 1>&-; sleep 0.18; exit 42"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pipe = child.stdout.take().unwrap();
    let deadline = Instant::now() + Duration::from_millis(200);
    let result = observe(&mut child, pipe, deadline);
    let observed = outcome(result, Some(&mut child), deadline);
    assert_eq!(child.wait().unwrap().code(), Some(42));
    assert_eq!(observed, Attempt::Unknown);
    // Even a child already waitable when observation resumes is too late.
    let eof = Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    assert_eq!(outcome(eof, Some(&mut child), deadline), Attempt::Unknown);
}

fn attempt(request: &Request, snapshot: &[u8], startup: Option<OwnedFd>, reservation: &File) -> Attempt {
    let mut child = None;
    let deadline = Instant::now() + GUARDED_LIMIT;
    let result = launch_workspaces(request, snapshot, startup, reservation, &mut child, deadline);
    outcome(result, child.as_mut(), deadline)
}

pub(super) fn run(
    request: &mut Request,
    snapshot: &[u8],
    startup: Option<OwnedFd>,
    reservation: &File,
    pair: &Selection,
) -> Option<&'static str> {
    let selected = || Tarball::at(&request.data).filter(|t| request.matches(t));
    let Some(tarball) = selected() else { return Some(PREVIOUS_CHANGED) };
    let Some(old) = &pair.previous else { return Some(PREVIOUS_CHANGED) };
    let inspected = Journal::open(&tarball.data).and_then(|journal| journal.inspect(&tarball));
    if !request.restore || inspected.as_ref().ok() != Some(pair) || selected().is_none() {
        return Some(PREVIOUS_CHANGED);
    }
    if let Err(blocked) = Presence::reclaim(&request.data, reservation) {
        return Some(blocked.reason());
    }
    let Ok(gate) = startup.as_ref().map(OwnedFd::try_clone).transpose() else { return Some(Failure::NotSeen.line()) };
    match attempt(request, snapshot, gate, reservation) {
        Attempt::Ready => return None,
        Attempt::Unknown => return Some(Failure::NotSeen.line()),
        Attempt::Failed => (),
    }
    if selected().is_none() {
        return Some(PREVIOUS_CHANGED);
    }
    if let Err(blocked) = Presence::reclaim(&request.data, reservation) {
        return Some(blocked.reason());
    }
    let restored = match coordinator::rollback_pair(&tarball, Some(pair)) {
        Ok(restored) => restored,
        Err(Ended::Unstarted | Ended::Refused(_)) => return Some(PREVIOUS_FAILED),
        Err(_) => return Some(PREVIOUS_UNKNOWN),
    };
    if &restored.current != old || restored.previous.is_some() {
        return Some(PREVIOUS_UNKNOWN);
    }
    request.selected.clone_from(&old.name);
    request.recovered = Some(pair.version.clone());
    if !Tarball::at(&request.data).is_some_and(|t| request.matches(&t) && !t.previous) {
        return Some(PREVIOUS_UNKNOWN);
    }
    match attempt(request, snapshot, startup, reservation) {
        Attempt::Ready => None,
        Attempt::Unknown => Some(Failure::NotSeen.line()),
        Attempt::Failed => Some("Rex Ox restored the previous version, but it didn't open."),
    }
}
