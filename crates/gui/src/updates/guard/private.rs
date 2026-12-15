//! Pin the directory inode across inspection, publication and child execution.

use super::*;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    io::{Read, Write},
    os::fd::AsRawFd,
};

pub(in crate::updates) struct Directory(pub File);

impl Directory {
    pub fn open(path: &Path, private: bool) -> io::Result<Self> {
        let file = File::from(open(path, OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?);
        let meta = file.metadata()?;
        if meta.uid() != getuid().as_raw() || meta.mode() & 0o022 != 0 || (private && meta.mode() & 0o7777 != 0o700) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self(file))
    }

    pub fn sync(&self) -> io::Result<()> {
        self.0.sync_all()
    }

    pub fn path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }

    pub fn child(&self, name: &str, private: bool) -> io::Result<Self> {
        match mkdirat(&self.0, name, Mode::RWXU) {
            Ok(()) => self.0.sync_all()?,
            Err(Errno::EXIST) => (),
            Err(error) => return Err(error.into()),
        }
        Self::open(&self.path().join(name), private)
    }

    pub fn lock(self) -> io::Result<Self> {
        flock(&self.0, FlockOperation::NonBlockingLockExclusive)?;
        Ok(self)
    }

    pub fn open_record(&self, name: &str) -> io::Result<Option<(File, u64)>> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let file = match openat(&self.0, name, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let meta = file.metadata()?;
        if !meta.is_file() || meta.uid() != getuid().as_raw() || meta.mode() & 0o7777 != 0o600 || meta.nlink() != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some((file, meta.len())))
    }

    pub fn read<T: DeserializeOwned>(&self, name: &str) -> io::Result<Option<T>> {
        let Some((file, len)) = self.open_record(name)? else { return Ok(None) };
        if len > 4096 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::new();
        file.take(4097).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != len {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    pub fn save(&self, name: &str, value: &impl Serialize) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(self.path())?;
        file.write_all(&serde_json::to_vec(value)?)?;
        file.as_file().sync_all()?;
        file.persist(self.path().join(name))?;
        self.0.sync_all()
    }
}
