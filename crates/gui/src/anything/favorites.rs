//! Favorites decorate the picker's existing exact destinations. They never
//! open a session, resolve a name, or ask an observer to connect.

use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use rex_core::server;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Kind, Place};
use crate::{settings::Settings, workspace::Workspace};

const FILE_LIMIT: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Favorite {
    host: String,
    session: String,
    tab: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pin {
    Available,
    Pinned(Box<Favorite>),
    Missing(Box<Favorite>),
}

impl Pin {
    pub(crate) fn hint(&self) -> &'static str {
        match self {
            Self::Available => "Pin Tab",
            _ => "Unpin Tab",
        }
    }

    pub(crate) fn description(&self) -> &'static str {
        match self {
            Self::Available => "Tab not pinned. Press Ctrl+Enter to pin.",
            Self::Pinned(_) => "Pinned tab. Press Ctrl+Enter to unpin.",
            Self::Missing(_) => "Pinned tab unavailable. Press Ctrl+Enter to unpin.",
        }
    }

    pub(crate) fn pinned(&self) -> bool {
        !matches!(self, Self::Available)
    }
}

fn digest(value: impl AsRef<[u8]>) -> String {
    use std::fmt::Write;
    let mut key = String::with_capacity(64);
    for byte in Sha256::digest(value) {
        write!(key, "{byte:02x}").unwrap();
    }
    key
}

// Keep addresses out of the file. Replacing a configured host, or moving
// its entry to another endpoint, must not transfer its favorites.
fn host_key(address: &str, local: &str, settings: &Settings) -> Option<String> {
    let identity = if server::same_server(address, local) {
        ("local", "", "", local)
    } else {
        let mut matches = settings.remote_hosts.iter().filter(|host| server::same_server(&host.address, address));
        let host = matches.next()?;
        if host.id.is_empty() || matches.next().is_some() {
            return None;
        }
        ("remote", host.id.as_str(), host.home_key.as_deref().unwrap_or_default(), host.address.as_str())
    };
    let bytes =
        serde_json::to_vec(&(identity.0, identity.1, identity.2, server::permission_endpoint(identity.3)?)).ok()?;
    Some(digest(bytes))
}

fn path() -> io::Result<PathBuf> {
    crate::last_session::state_dir()
        .map(|dir| dir.join("favorite-tabs.json"))
        .ok_or_else(|| io::Error::other("no state directory"))
}

fn read(path: &Path) -> io::Result<Vec<Favorite>> {
    use rustix::fs::{Mode, OFlags};
    let file = match rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    ) {
        Ok(fd) => fs::File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("invalid favorites file"));
    }
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(io::Error::other("favorites file too large"));
    }
    let favorites: Vec<Favorite> = serde_json::from_slice(&bytes)?;
    let mut seen = std::collections::HashSet::new();
    if favorites
        .iter()
        .any(|f| f.host.len() != 64 || f.tab.is_empty() || f.session.is_empty() || !seen.insert((&f.host, &f.tab)))
    {
        return Err(io::Error::other("invalid favorites"));
    }
    Ok(favorites)
}

pub(crate) fn load() -> Vec<Favorite> {
    path().and_then(|p| read(&p)).unwrap_or_default()
}

fn update(path: &Path, target: &Favorite, pin: bool) -> io::Result<Vec<Favorite>> {
    let dir = path.parent().ok_or_else(|| io::Error::other("no state directory"))?;
    fs::create_dir_all(dir)?;
    let _lock = crate::settings::lock_sibling(path, "favorites file is busy")?;
    let mut rows = read(path)?;
    rows.retain(|f| f.host != target.host || f.tab != target.tab);
    if pin {
        rows.push(target.clone());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, &rows)?;
    if tmp.as_file().metadata()?.len() > FILE_LIMIT {
        return Err(io::Error::other("favorites file too large"));
    }
    tmp.persist(path)?;
    Ok(rows)
}

impl Workspace {
    pub(crate) fn toggle_favorite(&mut self, cx: &mut gpui_kit::Context<Self>) {
        let Some(place) = self.palette.as_ref().and_then(|p| p.chosen_item()).and_then(|i| i.place.as_deref()) else {
            return;
        };
        let Some(pin) = &place.pin else { return };
        let target = match pin {
            Pin::Available => {
                let Some(host) =
                    host_key(place.host.as_deref().unwrap_or(self.endpoint()), &self.local_server, &self.settings)
                else {
                    return;
                };
                let Some(tab) = place.tab.clone() else { return };
                Favorite { host, session: place.session.clone(), tab }
            }
            Pin::Pinned(f) | Pin::Missing(f) => f.as_ref().clone(),
        };
        match path().and_then(|p| update(&p, &target, !pin.pinned())) {
            Ok(rows) => {
                self.favorite_tabs = rows;
                self.invalidate_anything();
            }
            Err(_) => self.toast("Could not save pinned tabs.", true),
        }
        cx.notify();
    }
}

pub(super) fn decorate(ws: &Workspace, places: &mut Vec<Place>) {
    decorate_places(ws.endpoint(), &ws.local_server, &ws.settings, &ws.favorite_tabs, places);
}

fn decorate_places(endpoint: &str, local: &str, settings: &Settings, favorites: &[Favorite], places: &mut Vec<Place>) {
    use std::collections::HashMap;
    let mut hosts = HashMap::new();
    let mut matches: HashMap<(&str, &str), Option<usize>> = HashMap::new();
    for (i, place) in places.iter().enumerate().filter(|(_, p)| p.kind == Kind::Tab) {
        let Some(tab) = place.tab.as_deref().filter(|id| !id.is_empty() && !place.session.is_empty()) else { continue };
        let address = place.host.as_deref().unwrap_or(endpoint);
        if hosts.entry(address).or_insert_with(|| host_key(address, local, settings)).is_some() {
            matches.entry((address, tab)).and_modify(|hit| *hit = None).or_insert(Some(i));
        }
    }
    // A moved tab keeps its ID. While two sessions still list it, don't
    // guess which cached view is newer, or offer a second pin.
    let mut pins = vec![None; places.len()];
    let mut found = vec![false; favorites.len()];
    for ((address, tab), index) in matches {
        let Some(i) = index else { continue };
        let Some(host) = &hosts[address] else { continue };
        pins[i] = Some(match favorites.iter().enumerate().find(|(_, f)| f.host == *host && f.tab == tab) {
            Some((index, f)) => {
                found[index] = true;
                Pin::Pinned(Box::new(f.clone()))
            }
            None => Pin::Available,
        });
    }
    for (place, pin) in places.iter_mut().zip(pins) {
        place.pin = pin;
    }
    for (favorite, _) in favorites.iter().zip(found).filter(|(_, found)| !found) {
        // A generated title can contain private terminal text. Keep only IDs
        // on disk and use a short reference until the live title returns.
        let tag = digest(format!("{}:{}", favorite.host, favorite.tab));
        let title = format!("Pinned tab · {}", &tag[..8]);
        let mut row = super::observed_place("", "", &favorite.session, &title, String::new(), None);
        row.host = None;
        row.detail.clear();
        row.kind = Kind::Tab;
        row.within.clear();
        row.pin = Some(Pin::Missing(Box::new(favorite.clone())));
        places.push(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        anything::Aim,
        palette::Action,
        settings::{HostIcon, RemoteHost},
    };

    const LOCAL: &str = "unix:///lab.sock";
    const REMOTE: &str = "unix:///other.sock";

    fn settings() -> Settings {
        Settings {
            remote_hosts: vec![RemoteHost {
                id: "id".into(),
                name: "Lab".into(),
                address: REMOTE.into(),
                icon: HostIcon::Globe,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            }],
            ..Settings::default()
        }
    }

    fn favorite() -> Favorite {
        Favorite { host: host_key(LOCAL, LOCAL, &settings()).unwrap(), session: "s".into(), tab: "t".into() }
    }

    fn tab(address: &str, session: &str, id: &str, title: &str) -> Place {
        let mut p = super::super::observed_place(address, "Lab", session, title, String::new(), None);
        if address == LOCAL {
            p.host = None;
        }
        p.kind = Kind::Tab;
        p.tab = Some(id.into());
        p
    }

    #[test]
    fn pins_match_only_one_tab_on_the_same_host_and_follow_moves_and_renames() {
        let remote = tab(REMOTE, "s", "t", "Edit");
        let renamed = tab(LOCAL, "moved", "t", "Test");
        let reused = tab(LOCAL, "s", "other", "Edit");
        let mut places = vec![remote.clone(), reused.clone(), renamed.clone()];
        decorate_places(LOCAL, LOCAL, &settings(), &[favorite()], &mut places);
        assert_eq!(places.len(), 3);
        assert_eq!(places[0].pin, Some(Pin::Available));
        assert_eq!(places[1].pin, Some(Pin::Available));
        assert_eq!(places[2].pin, Some(Pin::Pinned(Box::new(favorite()))));
        assert_eq!(places[2].title, "Test");
        assert_eq!(places[2].action(), Action::Go("moved".into(), Aim::Tab("t".into())));
        for mut stale in [vec![remote, reused], vec![renamed, tab(LOCAL, "s", "t", "Edit")]] {
            decorate_places(LOCAL, LOCAL, &settings(), &[favorite()], &mut stale);
            assert_eq!(stale[2].action(), Action::UnavailableFavorite(Box::new(favorite())));
            assert!(stale[..2].iter().all(|p| !matches!(p.pin, Some(Pin::Pinned(_)))));
        }
    }

    #[test]
    fn replacing_a_host_or_its_endpoint_does_not_transfer_a_pin() {
        let mut s = settings();
        let key = host_key(REMOTE, LOCAL, &s).unwrap();
        s.remote_hosts[0].name = "New name".into();
        assert_eq!(host_key(REMOTE, LOCAL, &s).unwrap(), key);
        s.remote_hosts[0].id = "replacement".into();
        assert_ne!(host_key(REMOTE, LOCAL, &s).unwrap(), key);
        s.remote_hosts[0].address = "unix:///elsewhere.sock".into();
        assert_eq!(host_key(REMOTE, LOCAL, &s), None);
    }

    #[test]
    fn reloading_and_removing_pins_preserve_other_writers_and_reject_invalid_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("favorites.json");
        let first = favorite();
        let second = Favorite { tab: "another".into(), ..favorite() };
        assert!(read(&path).unwrap().is_empty());
        update(&path, &first, true).unwrap();
        update(&path, &second, true).unwrap();
        update(&path, &first, false).unwrap();
        assert_eq!(read(&path).unwrap(), vec![second]);
        assert!(!fs::read_to_string(&path).unwrap().contains("lab.sock"));
        fs::write(&path, b"broken").unwrap();
        assert!(update(&path, &first, true).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"broken");
    }
}
