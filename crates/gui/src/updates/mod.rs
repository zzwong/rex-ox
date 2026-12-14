//! Update notices, About Rex Ox's check and install, and client restart.

mod background;
mod cache;
mod check;
pub(crate) mod coordinator;
mod guard;
pub(crate) mod idle;
mod install;
mod latest;
mod listing;
pub(crate) mod notice;
pub(crate) mod presence;
pub(crate) mod restart;
pub(crate) mod runner;
mod transaction;
pub(crate) mod writer;

pub(crate) use cache::Candidate;
pub(crate) use check::{Outcome, check};
#[cfg(test)]
pub(crate) use install::Manager;
pub(crate) use install::RunningCopy;

#[cfg(test)]
pub(crate) use check::FIXTURE as CHECK_FIXTURE;

/// A one-line tarball install at synthetic roots. `selected` says whether
/// this client runs the release the install selects.
#[cfg(test)]
pub(crate) fn fixture_tarball(selected: bool, previous: bool) -> RunningCopy {
    let tarball = install::Tarball {
        bin: "/var/tmp/Lab Alpha bin".into(),
        data: "/var/tmp/Lab Alpha data".into(),
        release: "release.a1B2c3D4".into(),
        selected: if selected { "release.a1B2c3D4" } else { "release.01234567" }.into(),
        previous,
    };
    if selected { RunningCopy::SelectedTarball(tarball) } else { RunningCopy::EarlierTarball(tarball) }
}
