use std::{
    fs::Permissions,
    os::unix::{fs::PermissionsExt, net::SocketAddr},
    path::Path,
};

pub(crate) fn private_tempdir_in(base: &Path) -> tempfile::TempDir {
    tempfile::Builder::new().prefix("rex-test-").permissions(Permissions::from_mode(0o700)).tempdir_in(base).unwrap()
}

pub(crate) fn socket_dir(names: &[&str]) -> tempfile::TempDir {
    let scratch = std::env::var_os("TMPDIR").filter(|dir| !dir.is_empty());
    let fallback = Path::new("/var/tmp");
    for base in [scratch.as_deref().map(Path::new).unwrap_or(fallback), fallback] {
        let dir = private_tempdir_in(&std::path::absolute(base).unwrap());
        if names.iter().all(|name| SocketAddr::from_pathname(dir.path().join(name)).is_ok()) {
            return dir;
        }
    }
    panic!("fixture socket paths do not fit under /var/tmp: {names:?}");
}
