use std::path::Path;

use rustix::fs::{Access, AtFlags, CWD, accessat};
use tokio::sync::{Semaphore, oneshot};

pub(crate) fn check_working_directory(path: &Path) -> Result<(), &'static str> {
    let meta = path.metadata().map_err(|_| "no such folder")?;
    if !meta.is_dir() {
        return Err("not a folder");
    }
    // Entering a directory requires search permission, not permission to list it.
    accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS).map_err(|_| "cannot enter folder")
}

pub(crate) struct FolderIo(Semaphore);

impl FolderIo {
    pub(crate) const fn new() -> Self {
        Self(Semaphore::const_new(1))
    }

    // Keep the permit with the syscall, not the caller. A stuck mount then
    // occupies one thread per lane without stalling the executor or app exit.
    pub(crate) async fn read<T: Send + 'static>(&'static self, read: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let permit = self.0.acquire().await.ok()?;
        let (send, receive) = oneshot::channel();
        std::thread::Builder::new()
            .name("rex-folder-io".into())
            .spawn(move || {
                let _permit = permit;
                if !send.is_closed() {
                    let _ = send.send(read());
                }
            })
            .ok()?;
        receive.await.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropping_a_queued_read_does_not_run_it() {
        static WORK: FolderIo = FolderIo::new();
        let (started, running) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let first = WORK.read(move || {
            started.send(()).unwrap();
            released.blocking_recv().unwrap();
            1
        });
        tokio::pin!(first);
        assert!(futures::poll!(first.as_mut()).is_pending());
        running.await.unwrap();
        {
            let canceled = WORK.read::<()>(|| panic!("canceled reads must not start"));
            tokio::pin!(canceled);
            assert!(futures::poll!(canceled.as_mut()).is_pending());
        }
        release.send(()).unwrap();
        assert_eq!(first.await, Some(1));
        assert_eq!(WORK.read(|| 2).await, Some(2));
    }
}
