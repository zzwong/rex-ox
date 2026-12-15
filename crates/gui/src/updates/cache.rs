//! One replaceable download per install. Only the installer can turn a
//! receipt and the files it names into permission to extract an archive.

use super::{
    guard::{self, Directory},
    install::Tarball,
    transaction::{Selection, digest},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
pub(super) mod tests;

const RECORD: &str = "receipt.json";
const WEEK: u64 = 7 * 24 * 3600;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Candidate {
    schema: u8,
    pub version: String,
    base: String,
    identity: String,
    arch: String,
    prepared: u64,
    pub receipt: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) background: bool,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

impl Candidate {
    // Keeping a background transfer changes its eviction policy, not the
    // bytes or the installation and receipt the user accepted.
    pub(crate) fn same_download(&self, other: &Self) -> bool {
        self.schema == other.schema
            && self.version == other.version
            && self.base == other.base
            && self.identity == other.identity
            && self.arch == other.arch
            && self.prepared == other.prepared
            && self.receipt == other.receipt
    }

    pub(super) fn from_packet(line: &str, version: &str, selection: &Selection) -> io::Result<Self> {
        let arch = std::env::consts::ARCH;
        let prefix = format!("prepared-v1 v{version} {arch} {} ", selection.name);
        let receipt = line.strip_prefix(&prefix).filter(|s| digest(s)).ok_or(io::ErrorKind::InvalidData)?;
        Ok(Self {
            schema: 1,
            version: version.into(),
            base: selection.name.clone(),
            identity: selection.identity.clone(),
            arch: arch.into(),
            prepared: now(),
            receipt: receipt.into(),
            background: false,
        })
    }

    fn matches(&self, selection: &Selection) -> bool {
        self.schema == 1
            && self.base == selection.name
            && self.identity == selection.identity
            && self.arch == std::env::consts::ARCH
            && digest(&self.receipt)
            && super::install::version(&self.version) > super::install::version(&selection.version)
            && now().checked_sub(self.prepared).is_some_and(|age| age < WEEK)
    }
}

pub(super) struct Cache(pub Directory);

impl Cache {
    pub fn open(tarball: &Tarball) -> io::Result<Self> {
        let root = guard::cache(|key| std::env::var_os(key)).ok_or(io::ErrorKind::NotFound)?;
        if !super::install::safe_dir(&root, rustix::process::getuid().as_raw()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let _ = fs::DirBuilder::new().mode(0o700).create(&root);
        Self::at(&root, tarball)
    }

    fn at(root: &Path, tarball: &Tarball) -> io::Result<Self> {
        let mut hash = Sha256::new();
        for path in [&tarball.bin, &tarball.data] {
            hash.update(path.as_os_str().as_encoded_bytes());
            hash.update([0]);
        }
        let key = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let app = Directory::open(root, false)?.child("rex-gui", false)?;
        let updates = app.child("updates-v1", true)?;
        Ok(Self(updates.child(&key, true)?.lock()?))
    }

    fn receipt(&self) -> io::Result<Option<Candidate>> {
        // A truncated or invalid receipt cannot vouch for any of the saved bytes.
        // clear() still checks ownership and file type independently of the JSON.
        match self.0.read(RECORD) {
            Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof) => Ok(None),
            other => other,
        }
    }

    pub fn lookup(&self, selection: &Selection) -> io::Result<Option<Candidate>> {
        self.discard("incoming")?;
        if let Some(candidate) = self.receipt()?
            && candidate.matches(selection)
            && self.assets().is_ok()
        {
            return Ok(Some(candidate));
        }
        self.clear()?;
        Ok(None)
    }

    pub fn incoming(&self) -> io::Result<Directory> {
        self.discard("incoming")?;
        self.0.child("incoming", true)
    }

    pub fn publish(&self, candidate: &Candidate) -> io::Result<()> {
        self.clear()?;
        let path = self.0.path();
        fs::rename(path.join("incoming"), path.join("ready"))?;
        self.0.sync()?;
        // A crash before this rename leaves no usable receipt.
        self.0.save(RECORD, candidate)
    }

    pub fn assets(&self) -> io::Result<Directory> {
        let dir = Directory::open(&self.0.path().join("ready"), true)?;
        // Do not advertise an evicted set. The installer checks exact names,
        // sizes and contents again on the copy it will extract.
        if Self::files(&dir)?.len() != 3 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(dir)
    }

    // A separate, explicit choice now owns the bytes even if automatic downloads stop.
    pub fn keep(&self, candidate: &mut Candidate) -> io::Result<()> {
        if candidate.background {
            candidate.background = false;
            self.0.save(RECORD, candidate)?;
        }
        Ok(())
    }

    pub fn discard_background(&self) -> io::Result<()> {
        if self.receipt()?.is_none_or(|c| c.background) {
            self.clear()?;
        }
        self.discard("incoming")
    }

    pub fn clear(&self) -> io::Result<()> {
        if self.0.open_record(RECORD)?.is_some() {
            fs::remove_file(self.0.path().join(RECORD))?;
            self.0.sync()?;
        }
        self.discard("ready")
    }

    fn discard(&self, slot: &str) -> io::Result<()> {
        let path = self.0.path().join(slot);
        let dir = match Directory::open(&path, true) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        for file in Self::files(&dir)? {
            fs::remove_file(file)?;
        }
        fs::remove_dir(path)
    }

    fn files(dir: &Directory) -> io::Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        for entry in fs::read_dir(dir.path())? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if files.len() == 3
                || !entry.file_name().to_str().is_some_and(asset_name)
                || !meta.is_file()
                || meta.nlink() != 1
                || meta.uid() != rustix::process::getuid().as_raw()
                || meta.mode() & 0o7777 != 0o600
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            files.push(entry.path());
        }
        Ok(files)
    }
}

fn asset_name(name: &str) -> bool {
    if matches!(name, "SHA256SUMS" | "SHA256SUMS-aarch64") {
        return true;
    }
    let Some(stem) = name.strip_suffix(".tar.gz").or_else(|| name.strip_suffix(".manifest-v1.json")) else {
        return false;
    };
    let Some((version, "x86_64" | "aarch64")) = stem.strip_prefix("rex-ox-").and_then(|s| s.split_once("-linux-"))
    else {
        return false;
    };
    super::install::version(version).is_some()
}
