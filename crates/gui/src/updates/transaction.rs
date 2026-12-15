//! The journal records a proposal, never permission to replay it. Only a
//! locked inspection of the installer records can establish the outcome.

use super::{
    cache::Candidate,
    guard::Directory,
    install::{Tarball, release_name, version},
    runner::{Invocation, no_vote},
};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

#[cfg(test)]
mod tests;

const FILE: &str = "transaction.json";

pub(super) fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    pub name: String,
    pub version: String,
    pub identity: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    pub current: Release,
    pub previous: Option<Release>,
}

impl std::ops::Deref for Selection {
    type Target = Release;
    fn deref(&self) -> &Release {
        &self.current
    }
}

impl Selection {
    fn parse(packet: &str, expected: &str) -> Option<Self> {
        let fields = packet.split(' ').collect::<Vec<_>>();
        let ["selected-v1", base, number, id, previous, saved, saved_id] = fields.as_slice() else { return None };
        let release = |name: &str, number: &str, id: &str| {
            (release_name(name.as_ref()) && version(number).is_some() && digest(id)).then(|| Release {
                name: name.into(),
                version: number.into(),
                identity: id.into(),
            })
        };
        if *base != expected || base == previous {
            return None;
        }
        let previous = if (*previous, *saved, *saved_id) == ("-", "-", "-") {
            None
        } else {
            Some(release(previous, saved, saved_id)?)
        };
        Some(Self { current: release(base, number, id)?, previous })
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Proposed,
    Unchanged,
    Installed,
    RolledBack,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u8,
    base: String,
    identity: String,
    previous: Option<String>,
    target: String,
    version: String,
    receipt: String,
    phase: Phase,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rollback {
    base: String,
    identity: String,
    previous: String,
    version: String,
}

// A saved installer can leave the source in place instead of moving it to
// the version marker. Neither file is an independent record of what ran.
struct RollbackVersion {
    number: String,
    marked: bool,
}

impl RollbackVersion {
    fn read(dir: &Directory, source: &str) -> io::Result<Option<Self>> {
        let pending = dir.read::<String>(&format!("source-{source}.json"))?;
        let Some(receipt) = dir.read::<Release>(&format!("verified-{source}.json"))? else {
            if pending.is_some() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(None);
        };
        let number = receipt.version;
        if receipt.name != source || !digest(&receipt.identity) || version(&number).is_none() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let marker = dir.read::<String>(&format!("rolled-back-{number}.json"))?;
        if pending.is_none() && marker.is_none()
            || pending.is_some_and(|v| v != number)
            || marker.as_ref().is_some_and(|v| v != &number)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(Self { number, marked: marker.is_some() }))
    }
}

impl Record {
    fn confirmed_return(&self, selected: &Selection, dir: &Directory, store: &Path) -> io::Result<bool> {
        let Some(previous) = &self.previous else { return Ok(false) };
        if !matches!(self.phase, Phase::Proposed | Phase::Unchanged)
            || selected.name != self.base
            || selected.identity != self.identity
            || selected.previous.is_some()
            || !release_name(previous.as_ref())
            || previous == &self.base
            || previous == &self.target
        {
            return Ok(false);
        }
        let restored = |r: &Rollback| r.base == self.base && r.identity == self.identity && r.previous == *previous;
        if self.phase == Phase::Proposed {
            // Only a return from this exact stage can settle an unknown switch.
            return Ok(dir
                .read::<Rollback>(&format!("rollback-{}.json", self.target))?
                .is_some_and(|r| restored(&r) && r.version == self.version));
        }
        // Only one rollback can consume this link. Check for competing claims
        // before using any version marker, even if one of the markers is gone.
        let mut confirmation = None;
        for entry in std::fs::read_dir(dir.path())? {
            let name = entry?.file_name();
            let Some(file) = name.to_str() else { continue };
            let Some(source) = file.strip_prefix("rollback-").and_then(|s| s.strip_suffix(".json")) else { continue };
            if release_name(source.as_ref())
                && let Some(r) = dir.read::<Rollback>(file)?
                && restored(&r)
            {
                if confirmation.is_some() {
                    return Ok(false);
                }
                confirmation = Some((source.to_owned(), r.version));
            }
        }
        let Some((source, number)) = confirmation else { return Ok(false) };
        // A vetoed stage never switched. The terminal update has its own
        // release name and install-time receipt, even for the same version.
        Ok(source != self.base
            && source != *previous
            && source != self.target
            && missing(&store.join(&source))
            && version(&number) > version(&selected.version)
            && RollbackVersion::read(dir, &source)?.is_some_and(|r| r.marked && r.number == number))
    }

    // Older rollback scripts consume .previous and prune the outgoing
    // release, but leave its version receipt behind. A vetoed proposal
    // names that release as its base, not its target.
    fn retired_source(&self, selected: &Selection) -> Option<&str> {
        if selected.previous.is_some() {
            return None;
        }
        match self.phase {
            Phase::Unchanged if self.previous.as_ref() == Some(&selected.name) => Some(&self.base),
            Phase::Proposed if selected.name == self.base && selected.identity == self.identity => Some(&self.target),
            _ => None,
        }
    }

    fn superseded(&self, selected: &Selection, store: &Path) -> bool {
        if self.phase == Phase::Proposed || selected.name == self.base {
            return false;
        }
        if selected.name != self.target {
            return true;
        }
        // A terminal update can prune the old base, then roll back to our target
        // and consume its predecessor before the app sees either change.
        self.phase == Phase::Installed
            && selected.version == self.version
            && selected.previous.is_none()
            && missing(&store.join(&self.base))
    }

    fn reconcile(&self, selected: &Selection, target_gone: bool) -> Option<Phase> {
        if selected.name == self.target
            && selected.version == self.version
            && selected.previous.as_ref().is_some_and(|old| old.name == self.base && old.identity == self.identity)
        {
            return Some(Phase::Installed);
        }
        if selected.name == self.base && selected.identity == self.identity {
            if matches!(self.phase, Phase::Installed | Phase::RolledBack) {
                return (target_gone && selected.previous.is_none()).then_some(Phase::RolledBack);
            }
            if selected.previous.as_ref().map(|old| &old.name) == self.previous.as_ref() {
                return Some(Phase::Unchanged);
            }
        }
        None
    }
}

fn missing(path: &Path) -> bool {
    path.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

pub(super) struct Journal(pub Directory);

impl Journal {
    pub fn open(data: &Path) -> io::Result<Self> {
        Ok(Self(Directory::open(data, false)?.child(".rex-ox-update-v1", true)?.lock()?))
    }

    pub fn inspect(&self, tarball: &Tarball) -> io::Result<Selection> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        let name = tarball.selected.to_str().ok_or_else(invalid)?;
        let proposal = self.0.read::<Record>(FILE)?;
        let mut flags = vec!["--inspect-tarball", name];
        if let Some(record) = &proposal {
            if record.schema != 1
                || !release_name(record.target.as_ref())
                || !release_name(record.base.as_ref())
                || record.base == record.target
                || !digest(&record.identity)
                || !digest(&record.receipt)
                || version(&record.version).is_none()
            {
                return Err(invalid());
            }
            if name == record.target && matches!(record.phase, Phase::Installed | Phase::Proposed) {
                flags.extend([record.base.as_str(), &record.identity, &record.version]);
            }
        }
        let packet = Invocation { tarball, flags: &flags, directory: None, locks: &[&self.0] }
            .run(no_vote)
            .map_err(|_| invalid())?;
        let selection = Selection::parse(&packet, name).ok_or_else(invalid)?;
        let store = tarball.data.join(".rex-ox-installer-v1");
        if !missing(&store.join(name).join(".rollback-unconfirmed")) {
            return Err(invalid());
        }
        if let Some(mut record) = proposal {
            // Only the reopened target of a completed switch may refresh its
            // predecessor identity. The installer checked both receipts under
            // the same locks as the live selection and payloads.
            if record.phase == Phase::Installed
                && tarball.release == record.target.as_str()
                && selection.name == record.target
                && selection.version == record.version
                && let Some(old) = &selection.previous
                && old.name == record.base
                && old.identity != record.identity
                && version(&old.version) < version(&record.version)
            {
                record.identity.clone_from(&old.identity);
                self.0.save(FILE, &record)?;
            }
            let target_gone = missing(&store.join(&record.target));
            let mut reconciled = record.reconcile(&selection, target_gone);
            let returned =
                reconciled.is_none() && target_gone && record.confirmed_return(&selection, &self.0, &store)?;
            if returned && record.phase == Phase::Proposed {
                reconciled = Some(Phase::RolledBack);
            }
            // The next proposal replaces transaction.json. Keep a confirmed
            // rollback even if that proposal is vetoed or itself rolled back.
            if record.phase == Phase::RolledBack || reconciled == Some(Phase::RolledBack) {
                self.record_rollback(&record.version)?;
            } else if let Some(source) = record.retired_source(&selection) {
                // A proposal can be vetoed before either receipt exists. A
                // retired base, in contrast, was definitely installed.
                if let Some(retired) = RollbackVersion::read(&self.0, source)? {
                    if !missing(&store.join(source))
                        || (record.phase == Phase::Proposed && retired.number != record.version)
                    {
                        return Err(invalid());
                    }
                    self.record_rollback(&retired.number)?;
                } else if record.phase == Phase::Unchanged {
                    return Err(invalid());
                }
            }
            match reconciled {
                Some(phase) if phase != record.phase => {
                    record.phase = phase;
                    self.0.save(FILE, &record)?;
                }
                Some(_) => (),
                None if returned || record.superseded(&selection, &store) => {
                    std::fs::remove_file(self.0.path().join(FILE))?;
                    self.0.sync()?;
                }
                None => return Err(invalid()),
            }
        }
        Ok(selection)
    }

    pub fn record_rollback(&self, outgoing: &str) -> io::Result<()> {
        self.suppress("rolled-back", outgoing)
    }

    pub fn record_skip(&self, offered: &str) -> io::Result<()> {
        self.suppress("skipped", offered)
    }

    fn suppress(&self, reason: &str, number: &str) -> io::Result<()> {
        version(number).ok_or(io::ErrorKind::InvalidData)?;
        let marker = format!("{reason}-{number}.json");
        if self.0.read::<String>(&marker)?.is_none() {
            self.0.save(&marker, &number)?;
        }
        Ok(())
    }

    pub fn suppressed(&self, offered: &str) -> io::Result<bool> {
        version(offered).ok_or(io::ErrorKind::InvalidData)?;
        Ok(self.0.read::<String>(&format!("rolled-back-{offered}.json"))?.is_some()
            || self.0.read::<String>(&format!("skipped-{offered}.json"))?.is_some()
            || self.failed()?.is_some_and(|pair| pair.version == offered))
    }

    pub fn installed_pair(&self, tarball: &Tarball) -> io::Result<Option<Selection>> {
        let selected = self.inspect(tarball)?;
        // A restart can follow a separate install. Only a reconciled proposal
        // from this running predecessor qualifies for automatic fallback.
        Ok(self
            .0
            .read::<Record>(FILE)?
            .filter(|r| r.phase == Phase::Installed && r.target == selected.name && tarball.release == r.base.as_str())
            .map(|_| selected))
    }

    pub fn failed(&self) -> io::Result<Option<Selection>> {
        let pair = self.0.read::<Selection>("failed-launch.json")?;
        Ok(pair.filter(|pair| version(&pair.version).is_some() && digest(&pair.identity)))
    }

    pub fn record_failure(&self, pair: &Selection) -> io::Result<()> {
        self.0.save("failed-launch.json", pair)
    }

    pub fn vote(&self, packet: &str, before: &Selection, candidate: &Candidate) -> io::Result<String> {
        let target = packet
            .strip_prefix(&format!("ready-v1 {} ", before.name))
            .filter(|name| *name != before.name && release_name((*name).as_ref()))
            .ok_or(io::ErrorKind::InvalidData)?;
        let record = Record {
            schema: 1,
            base: before.name.clone(),
            identity: before.identity.clone(),
            previous: before.previous.as_ref().map(|old| old.name.clone()),
            target: target.into(),
            version: candidate.version.clone(),
            receipt: candidate.receipt.clone(),
            phase: Phase::Proposed,
        };
        self.0.save(FILE, &record)?;
        Ok(format!("commit-v1 {} {target}\n", before.name))
    }
}
