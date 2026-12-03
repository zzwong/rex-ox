use std::{
    fs,
    os::unix::{fs::DirBuilderExt, net::SocketAddr},
    path::{Path, PathBuf},
};

pub(crate) struct SocketDir(PathBuf);

impl SocketDir {
    pub(crate) fn new(name: &str) -> Self {
        let leaf = format!("rex-test-{}", crate::upload::new_uuid().unwrap());
        let fallback = Path::new("/var/tmp");
        let scratch = std::env::var_os("TMPDIR").filter(|dir| !dir.is_empty());
        let base = std::path::absolute(scratch.as_deref().map(Path::new).unwrap_or(fallback)).unwrap();
        let mut dir = base.join(&leaf);
        if SocketAddr::from_pathname(dir.join(name)).is_err() {
            dir = fallback.join(leaf);
            assert!(SocketAddr::from_pathname(dir.join(name)).is_ok());
        }
        // Never reuse or remove an existing directory, even on a name collision.
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
