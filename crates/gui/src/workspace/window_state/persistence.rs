use std::{
    fs::{self, File, TryLockError},
    io::{self, Read as _},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use gpui_kit::BackgroundExecutor;
use rustix::fs::{FileType, Mode, OFlags, fstat, open};
use serde_json::{Value, json};

use super::{Record, Sample, x11};

#[derive(Default)]
pub(super) struct Profile {
    owner: u64,
    pub record: Option<Record>,
}

impl Profile {
    pub fn load(path: &Path) -> Option<Self> {
        let fd = open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()).ok()?;
        if FileType::from_raw_mode(fstat(&fd).ok()?.st_mode) != FileType::RegularFile {
            return None;
        }
        let raw: Value = serde_json::from_reader(File::from(fd).take(1024)).ok()?;
        Some(Self { owner: raw.get("owner").and_then(Value::as_u64).unwrap_or_default(), record: Record::parse(&raw) })
    }

    fn store(&self, path: &Path) -> anyhow::Result<()> {
        let mut raw = json!({"owner": self.owner});
        if let Some(record) = self.record {
            raw["normal"] = json!(record.normal);
            raw["maximized"] = json!(record.maximized);
            raw["fullscreen"] = json!(record.fullscreen);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().expect("window state directory"))?;
        serde_json::to_writer(&mut tmp, &raw)?;
        tmp.persist(path)?;
        Ok(())
    }
}

pub(super) struct Lease {
    baseline: u64,
    owner: AtomicU64,
    sample: AtomicU64,
    active: AtomicBool,
    canceled: AtomicBool,
    xid: Option<u32>,
}

impl Lease {
    pub fn new(path: &Path, sample: Sample) -> Arc<Self> {
        Arc::new(Self {
            baseline: Profile::load(path).unwrap_or_default().owner,
            owner: AtomicU64::new(0),
            sample: AtomicU64::new(0),
            active: AtomicBool::new(true),
            canceled: AtomicBool::new(false),
            xid: sample.xid(),
        })
    }

    pub fn blur(&self) {
        self.active.store(false, Ordering::Release);
    }

    pub fn cancel(&self) {
        self.canceled.store(true, Ordering::Release);
    }

    pub fn next_sample(&self) -> u64 {
        self.sample.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn allows(&self, write: Option<(u64, Record)>) -> bool {
        !self.canceled.load(Ordering::Acquire)
            && write.is_none_or(|(sample, _)| self.sample.load(Ordering::Acquire) == sample)
    }

    fn publish(&self, path: &Path, write: Option<(u64, Record)>) -> anyhow::Result<()> {
        let dir = path.parent().expect("window state directory");
        fs::create_dir_all(dir)?;
        let lock = File::options().write(true).create(true).truncate(false).open(path.with_extension("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(io::Error::from(io::ErrorKind::WouldBlock).into()),
            Err(TryLockError::Error(err)) => return Err(err.into()),
        }
        let mut profile = Profile::load(path).unwrap_or_default();
        let owner = self.owner.load(Ordering::Relaxed);
        if owner != 0 {
            if owner != profile.owner || write.is_none_or(|(_, record)| Some(record) == profile.record) {
                return Ok(());
            }
        } else {
            // An auxiliary window doesn't take over the workspace size. If
            // focus moved on, only complete a claim against the unchanged owner.
            if profile.owner != self.baseline
                && !(self.active.load(Ordering::Acquire)
                    && self.xid.is_none_or(x11::focused)
                    && self.active.load(Ordering::Acquire))
            {
                return Ok(());
            }
            profile.owner = profile.owner.checked_add(1).ok_or_else(|| anyhow::anyhow!("window owner overflow"))?;
        }
        if self.allows(write) {
            if let Some((_, record)) = write {
                profile.record = Some(record);
            }
            profile.store(path)?;
            self.owner.store(profile.owner, Ordering::Relaxed);
        }
        Ok(())
    }

    pub async fn retry(self: Arc<Self>, path: PathBuf, write: Option<(u64, Record)>, executor: BackgroundExecutor) {
        while self.allows(write) {
            match self.publish(&path, write) {
                Err(err)
                    if err.downcast_ref::<io::Error>().is_some_and(|err| err.kind() == io::ErrorKind::WouldBlock) =>
                {
                    executor.timer(Duration::from_millis(100)).await;
                }
                Err(err) => {
                    eprintln!(
                        "rex-gui: could not remember the workspace window size: {err}. Check disk space and file permissions, then resize the window again."
                    );
                    break;
                }
                Ok(()) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: Record = Record::normal([900., 620.]);
    const NEW: Record = Record::normal([1030., 710.]);

    #[test]
    fn a_blurred_pending_claim_can_save_once_the_lock_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        let lease = Lease::new(&path, Sample::Wayland(NEW));
        let lock = File::create_new(path.with_extension("lock")).unwrap();
        lock.try_lock().unwrap();
        assert!(
            lease
                .publish(&path, None)
                .unwrap_err()
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock)
        );
        lease.blur();
        drop(lock);
        lease.publish(&path, Some((lease.next_sample(), NEW))).unwrap();
        assert_eq!(Profile::load(&path).unwrap().record, Some(NEW));
    }

    #[test]
    fn an_older_lease_cannot_overwrite_a_newer_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        let old_owner = Lease::new(&path, Sample::Wayland(OLD));
        old_owner.publish(&path, Some((old_owner.next_sample(), OLD))).unwrap();
        let pending = Lease::new(&path, Sample::Wayland(OLD));
        pending.blur();
        let new_owner = Lease::new(&path, Sample::Wayland(NEW));
        new_owner.publish(&path, Some((new_owner.next_sample(), NEW))).unwrap();
        pending.publish(&path, Some((pending.next_sample(), OLD))).unwrap();
        old_owner.publish(&path, Some((old_owner.next_sample(), OLD))).unwrap();
        assert_eq!(Profile::load(&path).unwrap().record, Some(NEW));
    }

    #[test]
    fn a_retry_does_not_publish_an_outdated_sample() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        let lease = Lease::new(&path, Sample::Wayland(OLD));
        lease.publish(&path, None).unwrap();
        let old = lease.next_sample();
        let new = lease.next_sample();
        lease.publish(&path, Some((old, OLD))).unwrap();
        assert_eq!(Profile::load(&path).unwrap().record, None);
        lease.publish(&path, Some((new, NEW))).unwrap();
        assert_eq!(Profile::load(&path).unwrap().record, Some(NEW));
    }
}
