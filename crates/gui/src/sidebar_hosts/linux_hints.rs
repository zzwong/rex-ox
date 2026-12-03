//! Best-effort Linux path signals. Neither source resolves or probes hosts.

use std::{
    collections::HashMap,
    fs, io,
    mem::MaybeUninit,
    os::unix::{ffi::OsStrExt, fs::FileTypeExt},
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};

use rex_core::server::{self, Transport};
use rustix::{
    fd::OwnedFd,
    fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags},
    io::Errno,
    net::{self, AddressFamily, RecvFlags, SocketFlags, SocketType, netlink},
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::watch,
    task::JoinHandle,
};

use super::recovery_hint::{self, Hint, Signal};

const MAX_DIRECTORIES: usize = 128;
// Linux UAPI multicast group bits (rtnetlink.h).
const ROUTE_GROUPS: u32 = 0x10 | 0x40 | 0x100 | 0x400;

static ROUTES: Mutex<Weak<RouteSource>> = Mutex::new(Weak::new());
static FILES: Mutex<Weak<UnixSource>> = Mutex::new(Weak::new());

pub(super) struct PathHints {
    signal: Signal,
    _routes: Option<Arc<RouteSource>>,
    socket: Option<SocketWatch>,
}

impl PathHints {
    pub(super) fn for_address(address: &str) -> Option<Self> {
        let address = address.trim();
        match server::transport(address)? {
            Transport::Http | Transport::Https => {
                let mut shared = ROUTES.lock().unwrap();
                let routes = shared.upgrade().unwrap_or_else(|| {
                    let source = Arc::new(RouteSource::new());
                    *shared = Arc::downgrade(&source);
                    source
                });
                Some(Self { signal: routes.signal.clone(), _routes: Some(routes), socket: None })
            }
            Transport::Unix => {
                let path = PathBuf::from(address.strip_prefix("unix://").unwrap_or(address));
                path.file_name()?;
                let files = {
                    let mut shared = FILES.lock().unwrap();
                    shared.upgrade().unwrap_or_else(|| {
                        let source = Arc::new(UnixSource::new());
                        *shared = Arc::downgrade(&source);
                        source
                    })
                };
                let (tx, signal) = watch::channel(None);
                let endpoint = Arc::new(Endpoint { path, tx });
                let mut hints = Self { signal, _routes: None, socket: Some(SocketWatch { files, endpoint, wd: None }) };
                hints.arm();
                Some(hints)
            }
            Transport::Ssh => None,
        }
    }

    pub(super) fn signal(&mut self) -> &mut Signal {
        &mut self.signal
    }

    pub(super) fn arm(&mut self) {
        if let Some(socket) = &mut self.socket {
            socket.arm();
        }
    }
}

fn register(fd: OwnedFd) -> io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: The registration owns this nonblocking FD. It stays open and
    // refers to the same kernel object until AsyncFd deregisters it.
    Ok(unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }?)
}

struct RouteSource {
    signal: Signal,
    task: Option<JoinHandle<()>>,
}

impl RouteSource {
    fn new() -> Self {
        let (tx, signal) = watch::channel(None);
        let task = route_fd().ok().map(|fd| tokio::spawn(read_routes(fd, tx)));
        Self { signal, task }
    }
}

impl Drop for RouteSource {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

fn route_fd() -> io::Result<AsyncFd<OwnedFd>> {
    let fd =
        net::socket_with(AddressFamily::NETLINK, SocketType::RAW, SocketFlags::CLOEXEC | SocketFlags::NONBLOCK, None)?;
    net::bind(&fd, &netlink::SocketAddrNetlink::new(0, ROUTE_GROUPS))?;
    register(fd)
}

async fn read_routes(fd: AsyncFd<OwnedFd>, tx: watch::Sender<Option<Hint>>) {
    let mut bytes = [0; 8192];
    while let Ok(relevant) = fd
        .async_io(Interest::READABLE, |fd| {
            let (_, len, sender) = net::recvfrom(fd, &mut bytes[..], RecvFlags::TRUNC)?;
            let from_kernel = sender
                .and_then(|s| netlink::SocketAddrNetlink::try_from(s).ok())
                .is_some_and(|s| s.pid() == 0 && s.groups() & ROUTE_GROUPS != 0);
            Ok(from_kernel && bytes.get(..len).is_some_and(route_changed))
        })
        .await
    {
        if relevant {
            recovery_hint::publish(&tx);
        }
        tokio::task::yield_now().await;
    }
    tx.send_replace(None);
}

fn route_changed(mut packet: &[u8]) -> bool {
    let mut relevant = false;
    while !packet.is_empty() {
        let Some(header) = packet.get(..16) else { return false };
        let len = u32::from_ne_bytes(header[..4].try_into().unwrap()) as usize;
        let kind = u16::from_ne_bytes(header[4..6].try_into().unwrap());
        let Some(message) = packet.get(..len).filter(|m| m.len() >= 16) else { return false };
        // rtmsg is 12 bytes, ifaddrmsg is 8. Ignore all attributes.
        let min_payload = match kind {
            24 | 25 => 12, // RTM_NEWROUTE / RTM_DELROUTE
            20 | 21 => 8,  // RTM_NEWADDR / RTM_DELADDR
            _ => 0,
        };
        if min_payload > 0 {
            if len < 16 + min_payload {
                return false;
            }
            relevant |= matches!(message[16], 2 | 10); // AF_INET / AF_INET6
        }
        if len == packet.len() {
            break;
        }
        let Some(rest) = packet.get(len + (4 - len % 4) % 4..) else { return false };
        packet = rest;
    }
    relevant
}

type Directories = Mutex<HashMap<i32, Vec<Arc<Endpoint>>>>;

struct UnixSource {
    fd: Weak<AsyncFd<OwnedFd>>,
    directories: Arc<Directories>,
    task: Option<JoinHandle<()>>,
}

impl UnixSource {
    fn new() -> Self {
        let directories = Arc::new(Directories::default());
        let Some(fd) = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)
            .ok()
            .and_then(|fd| register(fd).ok())
            .map(Arc::new)
        else {
            return Self { fd: Weak::new(), directories, task: None };
        };
        let task = tokio::spawn(read_sockets(fd.clone(), directories.clone()));
        Self { fd: Arc::downgrade(&fd), directories, task: Some(task) }
    }
}

impl Drop for UnixSource {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

struct Endpoint {
    path: PathBuf,
    tx: watch::Sender<Option<Hint>>,
}

struct SocketWatch {
    files: Arc<UnixSource>,
    endpoint: Arc<Endpoint>,
    wd: Option<i32>,
}

impl SocketWatch {
    fn arm(&mut self) {
        let Some(fd) = self.files.fd.upgrade() else { return };
        let mut directories = self.files.directories.lock().unwrap();
        if self
            .wd
            .and_then(|wd| directories.get(&wd))
            .is_some_and(|endpoints| endpoints.iter().any(|entry| Arc::ptr_eq(entry, &self.endpoint)))
            || directories.len() >= MAX_DIRECTORIES
        {
            return;
        }
        let Some(parent) = self.endpoint.path.parent() else { return };
        let mask = WatchFlags::CREATE
            | WatchFlags::MOVED_TO
            | WatchFlags::DELETE_SELF
            | WatchFlags::MOVE_SELF
            | WatchFlags::ONLYDIR;
        let parent = if parent.as_os_str().is_empty() { std::path::Path::new(".") } else { parent };
        if let Ok(wd) = inotify::add_watch(fd.get_ref(), parent, mask) {
            directories.entry(wd).or_default().push(self.endpoint.clone());
            self.wd = Some(wd);
        }
    }
}

impl Drop for SocketWatch {
    fn drop(&mut self) {
        let Some(wd) = self.wd else { return };
        let mut directories = self.files.directories.lock().unwrap();
        if let Some(endpoints) = directories.get_mut(&wd) {
            endpoints.retain(|entry| !Arc::ptr_eq(entry, &self.endpoint));
            if endpoints.is_empty() {
                directories.remove(&wd);
                if let Some(fd) = self.files.fd.upgrade() {
                    let _ = inotify::remove_watch(fd.get_ref(), wd);
                }
            }
        }
    }
}

async fn read_sockets(fd: Arc<AsyncFd<OwnedFd>>, directories: Arc<Directories>) {
    let mut bytes = [MaybeUninit::uninit(); 4096];
    while fd.async_io(Interest::READABLE, |fd| read_socket_batch(fd, &directories, &mut bytes)).await.is_ok() {
        tokio::task::yield_now().await;
    }
    for endpoint in directories.lock().unwrap().drain().flat_map(|(_, endpoints)| endpoints) {
        endpoint.tx.send_replace(None);
    }
}

fn read_socket_batch(fd: &OwnedFd, directories: &Directories, bytes: &mut [MaybeUninit<u8>]) -> io::Result<()> {
    let mut directories = directories.lock().unwrap();
    let mut reader = inotify::Reader::new(fd, bytes);
    loop {
        let event = reader.next()?;
        let flags = event.events();
        let wd = event.wd();
        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            // A lost invalidation makes the watch descriptors unreliable.
            return Err(Errno::NOSPC.into());
        }
        if flags.intersects(ReadFlags::IGNORED | ReadFlags::MOVE_SELF | ReadFlags::DELETE_SELF | ReadFlags::UNMOUNT) {
            if directories.remove(&wd).is_some() && flags.contains(ReadFlags::MOVE_SELF) {
                let _ = inotify::remove_watch(fd, wd);
            }
        } else if flags.intersects(ReadFlags::CREATE | ReadFlags::MOVED_TO)
            && let Some(name) = event.file_name()
            && let Some(endpoints) = directories.get(&wd)
        {
            for endpoint in endpoints {
                if endpoint.path.file_name().is_some_and(|part| part.as_bytes() == name.to_bytes())
                    && fs::metadata(&endpoint.path).is_ok_and(|meta| meta.file_type().is_socket())
                {
                    recovery_hint::publish(&endpoint.tx);
                }
            }
        }
        if reader.is_buffer_empty() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{os::unix::net::UnixListener, time::Duration};

    use tokio::time;

    use super::*;

    fn message(kind: u16, family: u8, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        bytes[..4].copy_from_slice(&(len as u32).to_ne_bytes());
        bytes[4..6].copy_from_slice(&kind.to_ne_bytes());
        bytes[16] = family;
        bytes
    }

    #[test]
    fn validates_entire_datagram_and_ignores_other_families_and_events() {
        let mut packet = message(16, 2, 32); // RTM_NEWLINK
        assert!(!route_changed(&packet));
        packet.extend(message(21, 10, 24));
        assert!(route_changed(&packet));
        packet.extend([0; 3]);
        assert!(!route_changed(&packet));
        assert!(!route_changed(&message(24, 2, 26)));
        assert!(!route_changed(&message(25, 7, 28)));
        assert!(route_changed(&message(24, 2, 28)));
    }

    #[tokio::test]
    async fn unix_source_matches_socket_name_and_rearms_after_parent_moves() {
        let dir = crate::test_socket::socket_dir(&["parent/endpoint", "parent/neighbor", "parent/replacement"]);
        let parent = dir.path().join("parent");
        fs::create_dir(&parent).unwrap();
        let path = parent.join("endpoint");
        let (tx, mut rx) = watch::channel(None);
        let endpoint = Arc::new(Endpoint { path: path.clone(), tx });
        let mut watch = SocketWatch { files: Arc::new(UnixSource::new()), endpoint, wd: None };
        watch.arm();

        let _other = UnixListener::bind(parent.join("neighbor")).unwrap();
        fs::write(&path, "").unwrap();
        assert!(time::timeout(Duration::from_millis(80), rx.changed()).await.is_err());

        let replacement = parent.join("replacement");
        let _listener = UnixListener::bind(&replacement).unwrap();
        fs::rename(&replacement, &path).unwrap();
        time::timeout(Duration::from_secs(2), rx.changed()).await.unwrap().unwrap();
        assert!(rx.borrow_and_update().is_some());

        fs::rename(&parent, dir.path().join("retired")).unwrap();
        let old_wd = watch.wd.unwrap();
        time::timeout(Duration::from_secs(2), async {
            while watch.files.directories.lock().unwrap().contains_key(&old_wd) {
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        fs::create_dir(&parent).unwrap();
        watch.arm();
        let _new = UnixListener::bind(&path).unwrap();
        time::timeout(Duration::from_secs(2), rx.changed()).await.unwrap().unwrap();
        assert!(rx.borrow_and_update().is_some());
    }
}
