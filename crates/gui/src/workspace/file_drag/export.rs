//! A pending check belongs to one native press. Only motion can take its result.

pub(super) mod remote;

use std::{
    fs::{File, Metadata},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gpui_kit::{Context, FileDragPaths, FileDropId, Window};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, fstatfs, openat2};
use serde_json::Value;
use tokio::sync::oneshot;

use super::{Answer, BrowserRows, Drag, FileDrag, PasteTarget, Phase, Workspace, dirs};
use crate::workspace::same_machine::{self, ExportClaim, ExportPeer, PROVE_WITHIN};

// The server must answer promptly, but a user may pause before crossing the window edge.
pub(super) const DRAG_LIFETIME: Duration = Duration::from_secs(30);

pub(super) struct Export {
    press: FileDropId,
    cell: (u16, u16),
    route: Route,
}

enum Route {
    Local { claim: ExportClaim, candidate: Option<Candidate>, pending: Option<oneshot::Receiver<Verified>> },
    Remote(Box<remote::Remote>),
}

struct Candidate {
    path: PathBuf,
    size: Option<u64>,
}

struct Verified {
    expires: Instant,
    peer: ExportPeer,
    path: PathBuf,
    // Keep the inode alive so a replacement cannot reuse its number.
    file: File,
    stamp: Stamp,
}

impl Export {
    pub(super) fn pressed(ws: &Workspace, pane: &PasteTarget, cell: (u16, u16), window: &Window) -> Option<Self> {
        let press = window.file_drag_press()?;
        let route = match ws.export_claim(pane) {
            Some(claim) => Route::Local { claim, candidate: None, pending: None },
            None => Route::Remote(Box::new(remote::Remote::pressed(ws, pane)?)),
        };
        Some(Self { press, cell, route })
    }

    pub(super) fn current(&self, ws: &Workspace, drag: &FileDrag) -> bool {
        match &self.route {
            Route::Local { claim, .. } => ws.export_claim(&drag.source.pane).as_ref() == Some(claim),
            Route::Remote(remote) => remote.current(ws, &drag.source.pane),
        }
    }

    pub(super) fn named(&mut self, reply: Option<&Value>, rows: &BrowserRows) {
        match &mut self.route {
            Route::Local { candidate: local, .. } => {
                *local =
                    reply.and_then(|reply| candidate(reply, rows, std::env::var_os("HOME").as_deref().map(Path::new)));
            }
            Route::Remote(remote) => remote.named(reply, rows),
        }
    }
}

impl Workspace {
    pub(super) fn check_file_export(&mut self, cx: &Context<Self>) {
        let Some(drag) = self.surface.file_drag.as_ref() else { return };
        if !matches!(drag.phase, Phase::Held { .. })
            || !matches!(drag.answer, Answer::Files(_))
            || !drag.export.as_ref().is_some_and(|export| export.current(self, drag))
            || !self.file_drag_current(drag)
        {
            return;
        }
        let Some(ctl) = self.installed_control().cloned() else { return };
        let Some(export) = self.surface.file_drag.as_mut().and_then(|drag| drag.export.as_mut()) else { return };
        let Route::Local { claim, candidate, pending } = &mut export.route else { return };
        let Some(candidate) = candidate.take() else { return };
        let (mut tx, rx) = oneshot::channel();
        *pending = Some(rx);
        let claim = claim.clone();
        let proc = same_machine::proc_root(cx);
        let expires = cx.background_executor().now() + DRAG_LIFETIME;
        let started = Instant::now();
        self.rt.spawn(async move {
            let check = async {
                let peer = claim.verify(&ctl, proc).await?;
                tokio::task::spawn_blocking(move || candidate.verify(peer, started, expires)).await.ok()?
            };
            tokio::select! {
                biased;
                () = tx.closed() => {},
                result = tokio::time::timeout(PROVE_WITHIN, check) => {
                    if let Ok(Some(verified)) = result {
                        let _ = tx.send(verified);
                    }
                }
            }
        });
    }

    pub(super) fn offer_file_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Consume the opportunity even if the proof is late or the compositor refuses.
        let Some(export) = self.surface.file_drag.as_mut().and_then(|drag| drag.export.take()) else { return };
        let Some(drag) = &self.surface.file_drag else { return };
        let block = &drag.source.pane.block;
        if !window.is_window_active()
            || !matches!(self.surface.drag, Some(Drag::File))
            || !matches!(drag.phase, Phase::Held { .. })
            || !self.file_drag_current(drag)
            || !export.current(self, drag)
            || self.pending_pane_focus().is_some()
            || self.displayed.awaiting_view_paint()
            || self.main_focused_block() != Some(block.as_str())
            || !self.pointer_pane_current(block)
            || self.drop_pane_at(drag.press, window).as_ref() != Some(block)
        {
            return;
        }
        let Some(grid) = self.surface.painted_grids.get(block) else { return };
        if self.terminals.get(block).and_then(|term| grid.listed_cell(term, drag.press)) != Some(export.cell) {
            return;
        }
        let accepted = match export.route {
            Route::Local { claim, pending, .. } => {
                let Some(verified) = pending.and_then(|mut rx| rx.try_recv().ok()) else { return };
                verified.current(cx)
                    && self.export_claim(&drag.source.pane).as_ref() == Some(&claim)
                    && window.start_file_copy(export.press, &FileDragPaths::new([(verified.path, false)]), cx)
            }
            Route::Remote(remote) => remote.offer(self, export.press, window, cx),
        };
        if accepted {
            // GPUI consumes only the trailing physical release, not a subsequent desktop drop.
            self.surface.file_drag = None;
            self.surface.drag = None;
            cx.notify();
        }
    }
}

fn safe_component(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
        && part.trim() == part
        && !part.contains(['…', '→', '\u{200b}', '\u{feff}', char::REPLACEMENT_CHARACTER])
        && !part.chars().any(dirs::unsafe_to_type)
}

fn exact_item<'a>(reply: &'a Value, rows: &BrowserRows, directory: bool) -> Option<&'a Value> {
    let [item] = reply["items"].as_array()?.as_slice() else { return None };
    let path = item["path"].as_str()?;
    let name = item["name"].as_str()?;
    if item["kind"] != (if directory { "directory" } else { "file" })
        || path.len() >= 4096
        || path.matches('/').count() > 64
        || !path.strip_prefix('/')?.split('/').all(safe_component)
        || Path::new(path).file_name()? != name
        || !exact_row(&rows.pressed, name, directory)
    {
        return None;
    }
    Some(item)
}

fn candidate(reply: &Value, rows: &BrowserRows, home: Option<&Path>) -> Option<Candidate> {
    let item = exact_item(reply, rows, false)?;
    let path = item["path"].as_str()?;
    let folder = match rows.folder.as_str() {
        "~" => home?.to_owned(),
        folder if folder.starts_with("~/") => {
            let tail = folder.strip_prefix("~/")?;
            if !tail.split('/').all(safe_component) {
                return None;
            }
            home?.join(tail)
        }
        folder => PathBuf::from(folder),
    };
    if folder.as_os_str() != Path::new(path).parent()?.as_os_str() {
        return None;
    }
    let size = match item.get("size") {
        None => None,
        Some(size) => Some(size.as_u64()?),
    };
    Some(Candidate { path: path.into(), size })
}

// A prefix followed by more name text, a link target or an ellipsis is not a match.
pub(super) fn exact_row(row: &str, name: &str, directory: bool) -> bool {
    let mut chars = row.chars();
    let Some(icon) = chars.next() else { return false };
    if icon.is_whitespace()
        || icon == '\u{f0c1}'
        || (icon == '\u{f07b}') != directory
        || name.contains("  ")
        || row.contains(['…', '→', char::REPLACEMENT_CHARACTER])
    {
        return false;
    }
    let Some(text) = chars.as_str().strip_prefix(' ') else { return false };
    let Some(rest) = text.strip_prefix(name) else { return false };
    let rest = if directory {
        let Some(rest) = rest.strip_prefix('/') else { return false };
        rest
    } else {
        rest
    };
    if rest.trim_matches(' ').is_empty() {
        return true;
    }
    let Some(columns) = rest.strip_prefix("  ") else { return false };
    let mut fields = columns.split_ascii_whitespace();
    let (Some(size), Some(month), Some(day), Some(time), Some(mode), None) =
        (fields.next(), fields.next(), fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return false;
    };
    (if directory {
        size == "-"
    } else {
        size.starts_with(|c: char| c.is_ascii_digit()) && size.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
    }) && month.len() == 3
        && month.chars().all(|c| c.is_ascii_alphabetic())
        && day.parse::<u8>().is_ok_and(|day| (1..=31).contains(&day))
        && matches!(time.len(), 4 | 5)
        && time.chars().all(|c| c.is_ascii_digit() || c == ':')
        && mode.len() == 9
        && mode.chars().all(|c| "rwx-".contains(c))
}

#[derive(PartialEq)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}

fn stamp(metadata: &Metadata) -> Option<Stamp> {
    (metadata.is_file()
        && metadata.uid() == rustix::process::geteuid().as_raw()
        && metadata.mode() & 0o400 != 0
        && metadata.mode() & 0o6022 == 0
        && metadata.nlink() == 1)
        .then(|| Stamp {
            dev: metadata.dev(),
            ino: metadata.ino(),
            size: metadata.len(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
        })
}

fn local_filesystem(file: &File) -> bool {
    // Linux magic.h: ext, XFS, Btrfs, tmpfs, overlay, F2FS and ZFS. Unknown mounts fail closed.
    fstatfs(file).is_ok_and(|fs| {
        matches!(fs.f_type as u32, 0xef53 | 0x58465342 | 0x9123683e | 0x01021994 | 0x794c7630 | 0xf2f52010 | 0x2fc12fc1)
    })
}

fn walk(path: &Path, cached: bool) -> Option<(File, ResolveFlags)> {
    let mut resolve = ResolveFlags::NO_SYMLINKS;
    if cached {
        resolve |= ResolveFlags::CACHED;
    }
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    let mut file = File::from(openat2(CWD, "/", flags, Mode::empty(), resolve).ok()?);
    for part in path.strip_prefix("/").ok()?.iter() {
        let dir = file.metadata().ok()?;
        let trusted = dir.uid() == 0 || dir.uid() == rustix::process::geteuid().as_raw();
        let sticky = dir.uid() == 0 && dir.mode() & 0o1000 != 0;
        if !trusted || !dir.is_dir() || !local_filesystem(&file) || (!sticky && dir.mode() & 0o022 != 0) {
            return None;
        }
        file = File::from(openat2(&file, part, flags, Mode::empty(), resolve).ok()?);
    }
    local_filesystem(&file).then_some((file, resolve))
}

fn inspect(path: &Path, cached: bool) -> Option<(File, Stamp)> {
    let (file, resolve) = walk(path, cached)?;
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    let identity = stamp(&file.metadata().ok()?)?;
    // A parent can be renamed while we walk the pinned directories.
    let named = File::from(openat2(CWD, path, flags, Mode::empty(), resolve).ok()?);
    (stamp(&named.metadata().ok()?)? == identity).then_some((file, identity))
}

impl Candidate {
    fn verify(self, peer: ExportPeer, started: Instant, expires: Instant) -> Option<Verified> {
        if !peer.current() || started.elapsed() >= PROVE_WITHIN {
            return None;
        }
        let (file, stamp) = inspect(&self.path, false)?;
        if self.size.is_some_and(|size| size != stamp.size) {
            return None;
        }
        // Check read access on the pinned regular file, never by opening a substituted device or FIFO.
        let file = File::open(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
        Some(Verified { expires, peer, path: self.path, file, stamp })
    }
}

impl Verified {
    fn current(&self, cx: &Context<Workspace>) -> bool {
        cx.background_executor().now() < self.expires
            && self.peer.current()
            && self.file.metadata().ok().and_then(|m| stamp(&m)).as_ref() == Some(&self.stamp)
            && inspect(&self.path, true).is_some_and(|(_, now)| self.stamp == now)
            && cx.background_executor().now() < self.expires
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    use super::*;
    use serde_json::json;

    #[test]
    fn the_visible_name_and_folder_must_be_unambiguous() {
        let reply = json!({"items":[{"name":"notes", "kind":"file", "path":"/lab/folder/notes"}]});
        let check = |line, title, reply: &Value| {
            let rows = BrowserRows::new(line, title).unwrap();
            candidate(reply, &rows, Some(Path::new("/lab"))).is_some()
        };
        let row = "  F notes     10  Dec 22 03:05  rw-r--r-- ┃";
        assert!(check(row, "~/folder  1/6", &reply));
        assert!(check(row, "/lab/folder  1/6", &reply));
        for title in ["…/folder", "~/fol…", "~//lab/folder", "/folder", "/lab/other"] {
            assert!(!check(row, title, &reply));
        }
        for line in ["  F notes…", "  F notes   2nd copy", "  F notes → link", "  F not…", "  F notes old"] {
            assert!(!check(line, "~/folder", &reply));
        }
        for path in ["/lab/b/../folder/notes", "/lab//folder/notes", "/lab/folder/./notes", "/lab/folder/notes/"] {
            let mut bad = reply.clone();
            bad["items"][0]["path"] = json!(path);
            assert!(!check(row, "~/folder", &bad));
        }
        let mut bad = reply.clone();
        bad["items"][0]["kind"] = json!("directory");
        assert!(!check(row, "~/folder", &bad));
        let item = &reply["items"][0];
        assert!(!check(row, "~/folder", &json!({"items":[item,item]})));
        for invalid in [".", "..", "", "trailing ", "line\nfeed", "right\u{202e}left", "bad\u{fffd}"] {
            assert!(!safe_component(invalid));
        }
    }

    #[test]
    fn the_local_check_never_follows_links_or_opens_special_files() {
        let root = crate::test_socket::socket_dir(&["folder/socket"]);
        let dir = root.path().join("folder");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("notes");
        fs::write(&path, b"x").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(inspect(&path, false).is_some());
        assert!(inspect(&dir, false).is_none());
        symlink(&path, dir.join("link")).unwrap();
        symlink(&dir, root.path().join("alias")).unwrap();
        for link in [dir.join("link"), root.path().join("alias/notes")] {
            assert!(inspect(&link, false).is_none());
        }
        let socket = dir.join("socket");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(inspect(&socket, false).is_none());
        for mode in [0o000, 0o200, 0o666, 0o4600] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert!(inspect(&path, false).is_none());
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(inspect(&path, false).is_none());
    }
}
