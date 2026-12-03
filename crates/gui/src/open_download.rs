//! Stage a terminal download before handing its path to the desktop.

use std::{
    io::ErrorKind,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use futures::Stream;
use rex_core::{
    control::Control,
    open_request::{Deadline, file},
};
use tempfile::TempPath;

const TIME_LIMIT: Duration = Duration::from_secs(30);
const MAX_COLLISIONS: u32 = 999;

/// Dropping this without publishing removes the staged file. The caller must
/// still check that the requesting control connection is current.
pub(crate) struct Download {
    temp: TempPath,
    name: String,
}

impl Download {
    pub(crate) fn publish(self) -> Result<PathBuf> {
        let Self { mut temp, name } = self;
        let dir = temp.parent().context("download staging path has no directory")?.to_owned();
        for n in 0..=MAX_COLLISIONS {
            let dest = dir.join(numbered_name(&name, n));
            match temp.persist_noclobber(&dest) {
                Ok(()) => return Ok(dest),
                Err(e) if e.error.kind() == ErrorKind::AlreadyExists => temp = e.path,
                Err(e) => return Err(e.error).context("could not publish download"),
            }
        }
        bail!("too many downloads with the same name")
    }
}

pub(crate) async fn download(
    ctl: &Control,
    generation: u64,
    server: &str,
    session: &str,
    block: &str,
    path: &str,
    deadline: Deadline,
) -> Result<Download> {
    tokio::time::timeout(TIME_LIMIT, async {
        let ticket = file::start(ctl, generation, session, block, path, deadline).await?;
        // The approved path, not server-provided metadata, names the local file
        // and determines which desktop handler can open it.
        let name = sanitized_name(path);
        check_name(&name)?;
        let staged = tokio::task::spawn_blocking(|| stage_in(&downloads_dir()?)).await??;
        let size = ticket.size;
        let chunks = file::chunks(ticket.connect(server).await?);
        receive(staged, name, size, chunks).await
    })
    .await
    .context("Rex download timed out")?
}

fn stage_in(dir: &Path) -> Result<(std::fs::File, TempPath)> {
    std::fs::create_dir_all(dir).context("could not create the Downloads directory")?;
    let dir = dir.canonicalize().context("could not resolve the Downloads directory")?;
    Ok(tempfile::Builder::new()
        .prefix(".rex-download-")
        .permissions(std::fs::Permissions::from_mode(0o600))
        .tempfile_in(dir)
        .context("could not stage the download in the Downloads directory")?
        .into_parts())
}

async fn receive(
    (file, temp): (std::fs::File, TempPath),
    name: String,
    size: u64,
    chunks: impl Stream<Item = Result<Vec<u8>>>,
) -> Result<Download> {
    let mut file = tokio::fs::File::from_std(file);
    let header = file::receive(&mut file, size, chunks, 4096).await?;
    ensure!(!launcher_header(&header), "Rex will not open a downloaded executable or launcher");
    Ok(Download { temp, name })
}

/// A label for the consent prompt, never used as a local path.
pub(crate) fn safe_name(path: &str) -> String {
    let name = sanitized_name(path);
    if name.chars().count() <= 22 {
        return name;
    }
    let (front, tail) = (name.chars().take(10).collect::<String>(), name.chars().rev().take(10).collect::<Vec<_>>());
    format!("{front}…{}", tail.into_iter().rev().collect::<String>())
}

fn sanitized_name(name: &str) -> String {
    // Only keep the basename, with room for a collision suffix. Never truncate
    // an extension: the desktop may choose its handler using that extension.
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name
        .chars()
        .map(|c| if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { '_' } else { c })
        .collect();
    let name = name.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if name.is_empty() || name.len() > 240 { "download".into() } else { name.to_owned() }
}

fn check_name(name: &str) -> Result<()> {
    let ext = Path::new(name).extension().and_then(|ext| ext.to_str()).unwrap_or_default();
    ensure!(
        !matches!(
            ext.to_ascii_lowercase().as_str(),
            "desktop"
                | "directory"
                | "kdelnk"
                | "appimage"
                | "sh"
                | "bash"
                | "zsh"
                | "fish"
                | "run"
                | "command"
                | "jar"
                | "jnlp"
                | "exe"
                | "com"
                | "msi"
                | "bat"
                | "cmd"
                | "ps1"
                | "vbs"
                | "lnk"
                | "url"
                | "webloc"
        ),
        "Rex will not open a downloaded executable or launcher"
    );
    Ok(())
}

// Some desktop handlers identify launchers by content, not just extension.
fn launcher_header(header: &[u8]) -> bool {
    let header = header.strip_prefix(b"\xef\xbb\xbf").unwrap_or(header);
    header.starts_with(b"#!")
        || header.starts_with(b"\x7fELF")
        || header.starts_with(b"MZ")
        || header.starts_with(b"[Desktop Action")
        || header.starts_with(b"# KDE Config File")
        || header.starts_with(b"# Config File")
        || header.split(|&b| b == b'\n').any(|line| {
            matches!(line.trim_ascii(), b"[Desktop Entry]" | b"[KDE Desktop Entry]" | b"[InternetShortcut]")
        })
}

fn numbered_name(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_owned();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) => format!("{stem} ({n}).{ext}"),
        None => format!("{name} ({n})"),
    }
}

pub(crate) use file::downloads_dir;

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use futures::stream;

    #[test]
    fn keeps_visible_basenames_and_declines_launchers() {
        for (name, expected) in [
            ("../x", "x"),
            ("a/b", "b"),
            ("a\\b", "b"),
            ("new\nline", "new_line"),
            ("", "download"),
            ("..", "download"),
            (".hidden", "hidden"),
        ] {
            assert_eq!(sanitized_name(name), expected);
        }
        for name in ["app.DeSkToP", "foo.AppImage", "x.sh", "../evil.desktop "] {
            assert!(check_name(&sanitized_name(name)).is_err(), "{name:?}");
        }
        for name in ["hello world.txt", "文書.pdf", "archive.tar.gz"] {
            assert!(check_name(name).is_ok(), "{name:?}");
        }
        assert_eq!(safe_name("/dir/hello world.txt"), "hello world.txt");
        assert_eq!(safe_name("/dir/new\nline"), "new_line");
        assert!(safe_name("/dir/a very very long filename.pdf").ends_with(".pdf"));
    }

    #[tokio::test]
    async fn publishes_without_clobbering_a_file_or_dangling_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("archive.tar.gz");
        let dangling = dir.path().join("archive.tar (1).gz");
        let target = dir.path().join("missing");
        std::fs::write(&original, b"original").unwrap();
        std::os::unix::fs::symlink(&target, &dangling).unwrap();
        let download = receive(
            stage_in(dir.path()).unwrap(),
            "archive.tar.gz".into(),
            3,
            stream::iter([Ok(b"new".to_vec()), Ok(vec![])]),
        )
        .await
        .unwrap();
        assert!(!dir.path().join("archive.tar (2).gz").exists());
        let path = download.publish().unwrap();
        assert_eq!(path.file_name().unwrap(), "archive.tar (2).gz");
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read(original).unwrap(), b"original");
        assert_eq!(std::fs::read_link(dangling).unwrap(), target);
        assert!(!target.exists());
    }

    #[tokio::test]
    async fn dropping_a_completed_download_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let download =
            receive(stage_in(dir.path()).unwrap(), "empty.txt".into(), 0, stream::iter([Ok(vec![])])).await.unwrap();
        assert!(!dir.path().join("empty.txt").exists());
        drop(download);
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }

    #[tokio::test]
    async fn rejects_incomplete_or_failed_streams() {
        let dir = tempfile::tempdir().unwrap();
        for chunks in [
            vec![Ok(b"ab".to_vec()), Ok(vec![])],
            vec![Ok(b"abcd".to_vec()), Ok(vec![])],
            vec![Ok(b"abc".to_vec()), Err(anyhow!("connection lost"))],
            vec![Ok(b"abc".to_vec())],
            vec![Ok(vec![]), Ok(b"abc".to_vec())],
        ] {
            let result = receive(stage_in(dir.path()).unwrap(), "note.txt".into(), 3, stream::iter(chunks)).await;
            assert!(result.is_err());
            assert!(dir.path().read_dir().unwrap().next().is_none());
        }
    }

    #[tokio::test]
    async fn refuses_launcher_content_split_across_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let first = b"# comment\n[Desk";
        let last = b"top Entry]\n";
        let chunks = stream::iter([Ok(first.to_vec()), Ok(last.to_vec()), Ok(vec![])]);
        let size = (first.len() + last.len()) as u64;
        let result = receive(stage_in(dir.path()).unwrap(), "note.txt".into(), size, chunks).await;
        assert_eq!(result.err().unwrap().to_string(), "Rex will not open a downloaded executable or launcher");
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }
}
