//! Older desktops have no presence lock. Look for their running image, including
//! a release that has since been pruned. This cannot prevent a late older launch.

use super::*;
use std::io::Read;

pub(super) fn check(data: &Path) -> Result<(), Blocked> {
    let uid = rustix::process::getuid().as_raw();
    let store = data.join(".rex-ox-installer-v1");
    #[cfg(not(test))]
    let processes = Path::new("/proc");
    // Tests provide numeric entries in their own data directory so unrelated desktops cannot affect the scan.
    #[cfg(test)]
    let processes = data;
    for entry in fs::read_dir(processes).map_err(|_| Blocked::Ownership)? {
        let entry = entry.map_err(|_| Blocked::Ownership)?;
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == std::process::id() {
            continue;
        }
        match peer(&entry.path(), uid, &store) {
            Ok(true) => return Err(Blocked::Peer),
            Ok(false) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(_) => return Err(Blocked::Ownership),
        }
    }
    Ok(())
}

fn peer(process: &Path, uid: u32, store: &Path) -> io::Result<bool> {
    if process.metadata()?.uid() != uid {
        return Ok(false);
    }
    let image = match fs::read_link(process.join("exe")) {
        Ok(image) => image,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            return if fs::read(process.join("comm"))? == b"rex-gui\n" { Err(e) } else { Ok(false) };
        }
        Err(e) => return Err(e),
    };
    if !matches!(image.file_name().and_then(|s| s.to_str()), Some("rex-gui" | "rex-gui (deleted)")) {
        return Ok(false);
    }
    let Some(root) = image.ancestors().nth(3) else { return Ok(false) };
    if root != store
        && (!root.ends_with(".rex-ox-installer-v1") || !same_file(&File::open(store)?, &File::open(root)?)?)
    {
        return Ok(false);
    }
    let mut args = Vec::new();
    File::open(process.join("cmdline"))?.take(8192).read_to_end(&mut args)?;
    let first = args.split(|b| *b == 0).nth(1);
    Ok(!matches!(first, Some(b"--version" | b"-V" | b"--help" | b"-h"))
        && first != Some(crate::updates::restart::SUPERVISOR.as_bytes()))
}
