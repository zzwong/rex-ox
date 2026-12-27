//! A Linux-local rendezvous. The directory lock elects a cold starter, not a primary process.

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{
            ffi::OsStrExt,
            fs::{FileTypeExt, MetadataExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use gpui_kit::{App, Global, Platform, Task, Window, WindowHandle, WindowId};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use rustix::{
    fs::{self as at, AtFlags, FlockOperation, Mode, OFlags},
    io::Errno,
    net,
    process::geteuid,
    time::{ClockId, clock_gettime},
};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, oneshot},
};

use crate::workspace::Workspace;

pub(crate) mod background;
mod display_focus;
mod focus_rank;
mod quick;
use display_focus::{DisplayFocus, WindowKey};
pub(crate) use quick::publish_quick;

const DIR: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC).union(OFlags::NOFOLLOW);
const GATE_WAIT: Duration = Duration::from_secs(10);
const EXCHANGE: Duration = Duration::from_secs(2);
const VERSION: u8 = 1;
const QUICK_VERSION: u8 = 2;
const TOGGLE: u8 = 1;
const HANDLED: u8 = 0x11;
const GONE: u8 = 0x12;
const REJECTED: u8 = 0x13;
const TOKEN_LIMIT: usize = 4096;
const STAGING: &str = ".pending-";
const NONCE: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Workspace,
    Quick,
}

impl Endpoint {
    fn prefix(self) -> &'static str {
        match self {
            Self::Workspace => "w-",
            Self::Quick => "q-",
        }
    }
}

pub struct Scope {
    directory: File,
    location: PathBuf,
}

#[derive(Clone, Copy)]
pub enum Publication {
    Required,
    BestEffort,
}

#[derive(Debug)]
pub struct Unpublished;

impl std::fmt::Display for Unpublished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("could not advertise the workspace for desktop activation")
    }
}

impl Scope {
    pub fn for_launch(bare: bool) -> Result<Option<Arc<Self>>> {
        match Self::detect() {
            Err(error) if !bare => {
                eprintln!("rex-gui: desktop activation unavailable: {error:#}");
                Ok(None)
            }
            result => result,
        }
    }

    fn detect() -> Result<Option<Arc<Self>>> {
        let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()) else {
            return Ok(None);
        };
        let home = std::env::var_os("HOME");
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home.as_ref().map(|h| Path::new(h).join(".local/share")));
        let roots = [
            home,
            crate::settings::Settings::settings_path().map(PathBuf::into_os_string),
            crate::last_session::state_dir().map(PathBuf::into_os_string),
            data.map(PathBuf::into_os_string),
            Some(rex_core::server::local_socket().into()),
        ];
        let Some(key) = scope_key(&runtime, |k| std::env::var_os(k), roots) else { return Ok(None) };
        Self::open(&runtime, &key).context("could not open the desktop activation directory")
    }

    fn open(runtime: &Path, key: &str) -> Result<Option<Arc<Self>>> {
        let base = match at::openat2(at::CWD, runtime, DIR, Mode::empty(), at::ResolveFlags::NO_SYMLINKS) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP | Errno::NOSYS) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if !private_directory(&base)? {
            return Ok(None);
        }
        match at::mkdirat(&base, key, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
        let scope = File::from(at::openat(&base, key, DIR, Mode::empty())?);
        ensure!(private_directory(&scope)?, "unsafe desktop activation directory");
        Ok(Some(Arc::new(Self { directory: scope, location: runtime.join(key) })))
    }

    fn path(&self) -> PathBuf {
        // The socket address has a much shorter limit than a filesystem path.
        format!("/proc/self/fd/{}", self.directory.as_raw_fd()).into()
    }

    pub fn elect(&self, token: Option<&str>) -> Result<Option<OwnedFd>> {
        let gate = self.lock(Instant::now() + GATE_WAIT)?;
        if self.handoff(token, Instant::now() + EXCHANGE)? { Ok(None) } else { Ok(Some(gate)) }
    }

    pub fn reserve_restart(&self) -> Result<OwnedFd> {
        let gate = at::openat(&self.directory, ".", DIR, Mode::empty())?;
        at::flock(&gate, FlockOperation::NonBlockingLockExclusive).context("desktop activation is busy")?;
        Ok(gate)
    }

    pub fn lock_only(&self, inherited: Option<OwnedFd>) -> Result<OwnedFd> {
        let Some(gate) = inherited else { return self.lock(Instant::now() + GATE_WAIT) };
        let gate = File::from(gate);
        let expected = self.directory.metadata()?;
        let actual = gate.metadata()?;
        ensure!((actual.dev(), actual.ino()) == (expected.dev(), expected.ino()), "restart profile changed");
        at::flock(&gate, FlockOperation::NonBlockingLockExclusive).context("desktop activation is busy")?;
        Ok(gate.into())
    }

    fn lock(&self, deadline: Instant) -> Result<OwnedFd> {
        // flock is per open file description; dup would also retain the lock for the listener lifetime.
        let gate = at::openat(&self.directory, ".", DIR, Mode::empty())?;
        loop {
            remaining(deadline).context("desktop activation is busy")?;
            match at::flock(&gate, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(gate),
                Err(Errno::AGAIN | Errno::INTR) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn candidates(&self) -> Result<Vec<PathBuf>> {
        self.ranked(Endpoint::Workspace)
    }

    fn ranked(&self, endpoint: Endpoint) -> Result<Vec<PathBuf>> {
        let mut ranked = Vec::new();
        for entry in fs::read_dir(self.path())? {
            let path = entry?.path();
            let leaf = path.file_name().unwrap().as_bytes();
            if leaf.len() != NONCE + 2
                || !leaf.starts_with(endpoint.prefix().as_bytes())
                || !leaf[2..].iter().all(u8::is_ascii_alphanumeric)
            {
                continue;
            }
            match fs::symlink_metadata(&path) {
                Ok(m) if m.file_type().is_socket() && same_user(m.uid()) => {
                    ranked.push(focus_rank::Candidate::new(path, &m))
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(focus_rank::newest_first(ranked))
    }

    fn handoff(&self, token: Option<&str>, deadline: Instant) -> Result<bool> {
        for path in self.candidates().context("could not inspect desktop activation windows")? {
            remaining(deadline).context("desktop activation is busy")?;
            let Some(stream) = connect(&path)? else { continue };
            match exchange(stream, token, deadline)
                .context("desktop activation may have been delivered; not opening another window")?
            {
                HANDLED => return Ok(true),
                GONE => {}
                REJECTED => bail!("could not open the waiting workspace; not opening another window"),
                _ => bail!("invalid desktop activation reply; not opening another window"),
            }
        }
        Ok(false)
    }

    fn stage(&self) -> Result<(UnixListener, tempfile::TempPath)> {
        let staged = tempfile::Builder::new()
            .prefix(STAGING)
            .rand_bytes(NONCE)
            .make_in(self.path(), |p| UnixListener::bind(p))?;
        let (listener, staging) = staged.into_parts();
        listener.set_nonblocking(true)?;
        Ok((listener, staging))
    }

    fn advertise(
        self: &Arc<Self>,
        staging: tempfile::TempPath,
        endpoint: Endpoint,
        active: bool,
    ) -> Result<(Advertisement, oneshot::Receiver<()>)> {
        stamp(&staging, active)?;
        let nonce = staging.file_name().unwrap().to_str().unwrap().strip_prefix(STAGING).unwrap();
        let path = self.path().join(format!("{}{nonce}", endpoint.prefix()));
        at::renameat_with(at::CWD, &*staging, at::CWD, &path, at::RenameFlags::NOREPLACE)?;
        let (stop, stopped) = oneshot::channel();
        Ok((Advertisement { path, _scope: self.clone(), _stop: stop, pending_focus: None, key: None }, stopped))
    }
}

fn scope_key(runtime: &Path, get: impl Fn(&str) -> Option<OsString>, roots: [Option<OsString>; 5]) -> Option<String> {
    if get("GPUI_HEADLESS").is_some() || get("WAYLAND_SOCKET").is_some() {
        return None;
    }
    let (backend, display) = if let Some(name) = get("WAYLAND_DISPLAY").filter(|s| !s.is_empty()) {
        ("Wayland", runtime.join(name).into_os_string())
    } else {
        ("X11", get("DISPLAY").filter(|s| !s.is_empty())?)
    };
    let mut hash = Sha256::new();
    hash.update(b"rex-gui-activation-v1");
    hash.update(geteuid().as_raw().to_le_bytes());
    let session = get("XDG_SESSION_ID").filter(|s| !s.is_empty());
    for part in [
        Some(backend.into()),
        Some(display),
        session.clone(),
        session.is_none().then(|| runtime.as_os_str().to_owned()),
    ]
    .into_iter()
    .chain(roots)
    {
        hash.update([u8::from(part.is_some())]);
        let bytes = part.as_deref().map_or(&[][..], OsStr::as_bytes);
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    Some(format!("rex-act1-{:032x}", u128::from_be_bytes(hash.finalize()[..16].try_into().unwrap())))
}

fn private_directory(file: &File) -> Result<bool> {
    Ok(private_directory_metadata(&file.metadata()?))
}

fn private_directory_metadata(m: &fs::Metadata) -> bool {
    m.is_dir() && same_user(m.uid()) && m.mode() & 0o7777 == 0o700
}

fn same_user(uid: u32) -> bool {
    uid == geteuid().as_raw()
}

fn stamp(path: &Path, active: bool) -> Result<()> {
    let time = if active { clock_gettime(ClockId::Monotonic) } else { Default::default() };
    set_rank(path, time, None)
}

fn set_rank(path: &Path, time: rustix::time::Timespec, order: Option<u32>) -> Result<()> {
    at::utimensat(
        at::CWD,
        path,
        &at::Timestamps { last_access: focus_rank::access_time(time, order), last_modification: time },
        AtFlags::SYMLINK_NOFOLLOW,
    )?;
    Ok(())
}

fn unlink(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn remaining(deadline: Instant) -> Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    ensure!(!left.is_zero(), "desktop activation timed out");
    Ok(left)
}

fn connect(path: &Path) -> Result<Option<UnixStream>> {
    let fd = net::socket_with(
        net::AddressFamily::UNIX,
        net::SocketType::STREAM,
        net::SocketFlags::CLOEXEC | net::SocketFlags::NONBLOCK,
        None,
    )?;
    match net::connect(&fd, &net::SocketAddrUnix::new(path)?) {
        Ok(()) => {}
        Err(Errno::NOENT | Errno::CONNREFUSED) => {
            // Names are single-use, and a staged socket is listening before it becomes visible.
            unlink(path)?;
            return Ok(None);
        }
        Err(e) => return Err(e).context("could not connect to the desktop activation window"),
    }
    ensure!(same_user(net::sockopt::socket_peercred(&fd)?.uid.as_raw()), "desktop activation peer is not this user");
    Ok(Some(UnixStream::from(fd)))
}

fn exchange(stream: UnixStream, token: Option<&str>, deadline: Instant) -> Result<u8> {
    let token = token.unwrap_or_default().as_bytes();
    ensure!(token.len() <= TOKEN_LIMIT, "desktop activation token exceeds size limit");
    let mut frame = vec![VERSION];
    frame.extend((token.len() as u16).to_be_bytes());
    frame.extend(token);
    exchange_frame(stream, &frame, deadline)
}

fn exchange_frame(mut stream: UnixStream, frame: &[u8], deadline: Instant) -> Result<u8> {
    stream.set_nonblocking(false)?;
    let mut rest = frame;
    while !rest.is_empty() {
        stream.set_write_timeout(Some(remaining(deadline)?))?;
        let n = stream.write(rest)?;
        ensure!(n != 0, "desktop activation connection closed");
        rest = &rest[n..];
    }
    stream.set_read_timeout(Some(remaining(deadline)?))?;
    let mut reply = [0];
    stream.read_exact(&mut reply)?;
    Ok(reply[0])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestKind {
    Raise,
    ToggleQuick,
}

struct Request(RequestKind, Option<String>, oneshot::Sender<u8>);

async fn receive(mut stream: tokio::net::UnixStream, requests: &mpsc::Sender<Request>) -> Result<()> {
    let uid = stream.peer_cred()?.uid();
    let (kind, token) = read_request(&mut stream, uid).await?;
    let (reply, result) = oneshot::channel();
    if let Err(error) = requests.try_send(Request(kind, token, reply)) {
        if kind == RequestKind::Raise {
            return Err(error.into());
        }
        stream.write_u8(REJECTED).await?;
    } else {
        stream.write_u8(result.await?).await?;
    }
    Ok(())
}

async fn read_request(stream: &mut tokio::net::UnixStream, uid: u32) -> Result<(RequestKind, Option<String>)> {
    ensure!(same_user(uid), "foreign activation peer");
    let (kind, len) = match stream.read_u8().await? {
        VERSION => (RequestKind::Raise, stream.read_u16().await?),
        QUICK_VERSION => {
            let verb = stream.read_u8().await?;
            let len = stream.read_u16().await?;
            ensure!(verb == TOGGLE, "invalid activation verb");
            (RequestKind::ToggleQuick, len)
        }
        _ => bail!("invalid activation version"),
    };
    let len = usize::from(len);
    ensure!(len <= TOKEN_LIMIT, "invalid activation frame");
    let mut token = vec![0; len];
    stream.read_exact(&mut token).await?;
    let token = (len != 0).then(|| String::from_utf8(token)).transpose()?;
    Ok((kind, token))
}

async fn serve<F>(mut accept: impl FnMut() -> F, mut stop: oneshot::Receiver<()>, tx: mpsc::Sender<Request>)
where
    F: Future<Output = std::io::Result<tokio::net::UnixStream>>,
{
    loop {
        tokio::select! {
            biased;
            _ = &mut stop => break,
            accepted = accept() => match accepted {
                Ok(stream) => { let _ = tokio::time::timeout(EXCHANGE, receive(stream, &tx)).await; }
                Err(_) => {
                    // A temporary resource shortage must not leave a live window advertised as stale.
                    tokio::select! {
                        _ = &mut stop => break,
                        _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                    }
                }
            },
        }
    }
}

struct Advertisement {
    path: PathBuf,
    _scope: Arc<Scope>,
    _stop: oneshot::Sender<()>,
    pending_focus: Option<Task<()>>,
    key: Option<WindowKey>,
}

struct FocusSource {
    workspace: WindowId,
    key: Option<WindowKey>,
    pending: Option<Task<()>>,
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = unlink(&self.path);
    }
}

struct Windows {
    scope: Arc<Scope>,
    entries: HashMap<WindowId, Advertisement>,
    pending: Option<background::Pending>,
    quick: Option<(WindowId, Advertisement)>,
    sources: HashMap<WindowId, FocusSource>,
    platform: Option<Rc<dyn Platform>>,
    reader: Option<DisplayFocus>,
    wayland_drain: Option<Task<()>>,
}
impl Global for Windows {}

impl Windows {
    fn owns_quick(&self, id: WindowId) -> bool {
        self.quick.as_ref().is_some_and(|(owner, _)| *owner == id)
    }

    fn watch(&mut self, window: &Window) -> Result<Option<WindowKey>> {
        if let Some(platform) = self.platform.take() {
            match DisplayFocus::new(window, platform) {
                Ok(reader) => self.reader = reader,
                Err(e) => eprintln!("rex-gui: could not create display focus reader: {e:#}"),
            }
        }
        self.reader.as_ref().map(|reader| reader.watch(window)).transpose().map(Option::flatten)
    }

    fn add_source(&mut self, window: &Window, workspace: WindowId) {
        let key = self.watch(window).ok().flatten();
        self.sources.insert(window.window_handle().window_id(), FocusSource { workspace, key, pending: None });
    }

    fn record(&self, received: rustix::time::Timespec, events: &[(WindowKey, u32)]) {
        for (workspace, entry) in &self.entries {
            if let Some((_, order)) = events.iter().rev().find(|(key, _)| {
                Some(key) == entry.key.as_ref()
                    || self.sources.values().any(|s| s.workspace == *workspace && s.key.as_ref() == Some(key))
            }) {
                entry.record_focus(received, Some(*order));
            }
        }
    }
}

pub fn install(scope: Option<Arc<Scope>>, platform: Option<Rc<dyn Platform>>, cx: &mut App) {
    if let Some(scope) = scope {
        cx.set_global(Windows {
            scope,
            entries: HashMap::new(),
            pending: None,
            quick: None,
            sources: HashMap::new(),
            platform,
            reader: None,
            wayland_drain: None,
        });
        cx.on_window_closed(|cx, id| {
            let windows = cx.global_mut::<Windows>();
            if windows.owns_quick(id) {
                windows.quick = None;
            }
            windows.entries.remove(&id);
            windows.sources.retain(|source, watch| *source != id && watch.workspace != id);
        })
        .detach();
        cx.on_app_quit(|cx| {
            let windows = cx.global_mut::<Windows>();
            windows.quick = None;
            windows.pending = None;
            async {}
        })
        .detach();
    }
}

pub fn publish(handle: WindowHandle<Workspace>, rt: &tokio::runtime::Handle, cx: &mut App) -> Result<()> {
    let Some(scope) = cx.try_global::<Windows>().map(|w| w.scope.clone()) else { return Ok(()) };
    let key = handle.update(cx, |_, window, cx| cx.global_mut::<Windows>().watch(window).ok().flatten())?;
    let mut entry = match cx.global_mut::<Windows>().pending.take() {
        Some(pending) => pending.promote(handle, cx),
        None => listen(&scope, Endpoint::Workspace, move || Some(handle), rt, cx)?,
    };
    entry.key = key;
    let windows = cx.global::<Windows>();
    if windows.wayland_drain.is_none()
        && let Some(DisplayFocus::Wayland(reader)) = &windows.reader
    {
        let (worker, mut ready) = reader.background_drain(cx.background_executor().clone());
        let drain = cx.spawn(async move |cx| {
            let _worker = worker;
            while ready.recv().await.is_some() {
                cx.update(|cx| {
                    let windows = cx.global::<Windows>();
                    if let Some(DisplayFocus::Wayland(reader)) = &windows.reader {
                        windows.record(clock_gettime(ClockId::Monotonic), &reader.take_focus());
                    }
                });
            }
            cx.update(|cx| cx.global_mut::<Windows>().reader = None);
        });
        cx.global_mut::<Windows>().wayland_drain = Some(drain);
    }
    cx.global_mut::<Windows>().entries.insert(handle.window_id(), entry);
    Ok(())
}

fn listen(
    scope: &Arc<Scope>,
    endpoint: Endpoint,
    owner: impl Fn() -> Option<WindowHandle<Workspace>> + 'static,
    rt: &tokio::runtime::Handle,
    cx: &mut App,
) -> Result<Advertisement> {
    let (listener, staging) = scope.stage()?;
    let listener = {
        let _rt = rt.enter();
        tokio::net::UnixListener::from_std(listener)?
    };
    let active = endpoint == Endpoint::Workspace && owner().and_then(|w| w.is_active(cx)) == Some(true);
    let (entry, stop) = scope.advertise(staging, endpoint, active)?;
    let (tx, mut rx) = mpsc::channel(1);
    rt.spawn(async move { serve(|| async { listener.accept().await.map(|(stream, _)| stream) }, stop, tx).await });
    cx.spawn(async move |cx| {
        while let Some(Request(kind, token, reply)) = rx.recv().await {
            if reply.is_closed() {
                continue;
            }
            match kind {
                RequestKind::ToggleQuick => {
                    let status = owner().map_or(REJECTED, |handle| cx.update(|cx| quick::submit(handle, token, cx)));
                    let _ = reply.send(status);
                }
                RequestKind::Raise if endpoint == Endpoint::Quick => {
                    let _ = reply.send(REJECTED);
                }
                RequestKind::Raise => {
                    let Some(handle) = owner().or_else(|| cx.update(background::show)) else {
                        let _ = reply.send(REJECTED);
                        continue;
                    };
                    let mut submitted = false;
                    let result = cx.update(|cx| {
                        handle.update(cx, |ws, window, cx| {
                            raise_workspace(ws, window, token, cx);
                            submitted = true;
                        })
                    });
                    if result.is_ok() {
                        let _ = reply.send(HANDLED);
                    } else if !submitted {
                        // Only a lookup failure lets the launcher reuse the token.
                        let _ = reply.send(GONE);
                    }
                }
            }
        }
        if owner().is_none() {
            cx.update(background::unavailable);
        }
    })
    .detach();
    Ok(entry)
}

fn raise_workspace(ws: &Workspace, window: &mut Window, token: Option<String>, cx: &mut App) {
    // The desktop token can activate only one Wayland surface. Other raises are best-effort.
    ws.raise_presenters(cx);
    crate::workspace::raise_window(window, token, cx);
}

pub(crate) fn watch_presenter(window: &Window, workspace: gpui_kit::AnyWindowHandle, cx: &mut App) {
    if cx.try_global::<Windows>().is_some_and(|windows| windows.entries.contains_key(&workspace.window_id())) {
        cx.global_mut::<Windows>().add_source(window, workspace.window_id());
        focus_changed(window, cx);
    }
}

pub fn focus_changed(window: &Window, cx: &mut App) {
    if cx.try_global::<Windows>().is_some_and(|w| w.sources.contains_key(&window.window_handle().window_id())) {
        presenter_focus_changed(window, cx);
        return;
    }
    let id = window.window_handle().window_id();
    let Some(entry) = cx.try_global::<Windows>().and_then(|w| w.entries.get(&id)) else { return };
    let active = window.is_window_active();
    let received = clock_gettime(ClockId::Monotonic);
    if active && let Some(key) = &entry.key {
        let windows = cx.global::<Windows>();
        if let Some(reader) = &windows.reader {
            match reader.read(key) {
                Ok(events) => {
                    windows.record(received, &events);
                    return;
                }
                Err(_) => {
                    let windows = cx.global_mut::<Windows>();
                    windows.wayland_drain = None;
                    windows.reader = None;
                }
            }
        }
    }
    let mut pending = None;
    if active {
        let entry = &cx.global::<Windows>().entries[&id];
        match x11_has_focus(window) {
            Some(true) => entry.record_focus(received, None),
            Some(false) => {}
            None => {
                // Wayland exposes focus through events only. A stalled client can
                // receive focus-in and focus-out together in one display dispatch.
                pending = Some(cx.spawn(async move |cx| {
                    cx.update(|cx| {
                        if WindowHandle::<Workspace>::new(id).is_active(cx) == Some(true)
                            && let Some(entry) = cx.global::<Windows>().entries.get(&id)
                        {
                            entry.record_focus(received, None);
                        }
                    });
                }));
            }
        }
    }
    cx.global_mut::<Windows>().entries.get_mut(&id).unwrap().pending_focus = pending;
}

fn presenter_focus_changed(window: &Window, cx: &mut App) {
    let handle = window.window_handle();
    let id = handle.window_id();
    let Some(source) = cx.try_global::<Windows>().and_then(|w| w.sources.get(&id)) else { return };
    let workspace = source.workspace;
    let active = window.is_window_active();
    let received = clock_gettime(ClockId::Monotonic);
    if active && let Some(key) = &source.key {
        let windows = cx.global::<Windows>();
        if let Some(reader) = &windows.reader {
            match reader.read(key) {
                Ok(events) => {
                    windows.record(received, &events);
                    return;
                }
                Err(_) => {
                    let windows = cx.global_mut::<Windows>();
                    windows.wayland_drain = None;
                    windows.reader = None;
                }
            }
        }
    }
    let mut pending = None;
    if active {
        match x11_has_focus(window) {
            Some(true) => record_if_published(workspace, received, cx),
            Some(false) => {}
            None => {
                // Wayland exposes focus through events only. A stalled client can
                // receive focus-in and focus-out together in one display dispatch.
                pending = Some(cx.spawn(async move |cx| {
                    cx.update(|cx| {
                        if handle.update(cx, |_, window, _| window.is_window_active()).ok() == Some(true) {
                            record_if_published(workspace, received, cx);
                        }
                    });
                }));
            }
        }
    }
    cx.global_mut::<Windows>().sources.get_mut(&id).unwrap().pending = pending;
}

fn record_if_published(workspace: WindowId, received: rustix::time::Timespec, cx: &App) {
    if let Some(entry) = cx.global::<Windows>().entries.get(&workspace) {
        entry.record_focus(received, None);
    }
}

impl Advertisement {
    fn record_focus(&self, received: rustix::time::Timespec, order: Option<u32>) {
        if let Err(e) = set_rank(&self.path, received, order) {
            eprintln!("rex-gui: could not record workspace focus: {e:#}");
        }
    }
}

fn x11_has_focus(window: &Window) -> Option<bool> {
    use x11rb::{protocol::xproto::ConnectionExt as _, xcb_ffi::XCBConnection};

    let RawDisplayHandle::Xcb(display) = window.display_handle().ok()?.as_raw() else { return None };
    let current = || -> Option<bool> {
        let RawWindowHandle::Xcb(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw() else { return None };
        // SAFETY: GPUI owns the XCB connection and the window keeps it alive
        // through the query. The wrapper borrows it and only reads the reply.
        let connection = unsafe { XCBConnection::from_raw_xcb_connection(display.connection?.as_ptr(), false) }.ok()?;
        Some(connection.get_input_focus().ok()?.reply().ok()?.focus == handle.window.get())
    };
    // FocusIn has no time and may be queued behind a stalled client. Ask X11
    // before stamping instead of waiting until a new window might have focus.
    Some(current().unwrap_or(false))
}

#[cfg(test)]
mod tests;
