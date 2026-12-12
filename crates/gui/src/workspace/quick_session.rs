//! Quick Terminal identity belongs to the profile, not the ordinary launch history.

use std::{
    collections::BTreeMap,
    fmt::Write,
    fs::{self, File},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use rex_core::{server, session::SessionEntry};
use serde::{Deserialize, Deserializer, Serialize, de};
use sha2::{Digest, Sha256};

use super::InitialSession;

const LABEL: &str = "quick-terminal";
pub(super) const UNCERTAIN: &str =
    "Rex may have created the session. Reopen Quick Terminal when exactly one session is named quick-terminal.";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Record {
    // Retain the generation even after destruction so old retries cannot become current again.
    Vacant {},
    Pending { session_id: Option<String> },
    Attached { session_id: String, tab_id: Option<String> },
}

impl Default for Record {
    fn default() -> Self {
        Self::Vacant {}
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    generation: u64,
    #[serde(deserialize_with = "object")]
    record: Record,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    #[serde(deserialize_with = "unique_hosts")]
    hosts: BTreeMap<String, Entry>,
}

// Serde accepts positional arrays for both structs and tagged enums. Pass the
// map through directly so the derived decoders still see duplicate fields.
fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> std::result::Result<T, D::Error> {
    struct Object<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a Quick Terminal endpoint record")
        }

        fn visit_map<M: de::MapAccess<'de>>(self, map: M) -> std::result::Result<T, M::Error> {
            T::deserialize(de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(Object(std::marker::PhantomData))
}

fn unique_hosts<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<BTreeMap<String, Entry>, D::Error> {
    struct ObjectEntry;
    impl<'de> de::DeserializeSeed<'de> for ObjectEntry {
        type Value = Entry;

        fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<Entry, D::Error> {
            object(d)
        }
    }

    struct Hosts;
    impl<'de> de::Visitor<'de> for Hosts {
        type Value = BTreeMap<String, Entry>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unique Quick Terminal endpoints")
        }

        fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> std::result::Result<Self::Value, M::Error> {
            let mut hosts = BTreeMap::new();
            while let Some(key) = map.next_key()? {
                let entry = map.next_value_seed(ObjectEntry)?;
                if hosts.insert(key, entry).is_some() {
                    return Err(de::Error::custom("duplicate Quick Terminal endpoint"));
                }
            }
            Ok(hosts)
        }
    }
    deserializer.deserialize_map(Hosts)
}

fn path() -> Result<PathBuf> {
    Ok(crate::last_session::state_dir().context("missing state directory")?.join("quick-terminal.json"))
}

fn key(endpoint: &str) -> Result<String> {
    // Keep even SSH destinations and socket paths out of the file.
    ensure!(server::permission_endpoint(endpoint).is_some(), "unstable endpoint");
    let mut key = String::with_capacity(64);
    for byte in Sha256::digest(server::canonical_address(endpoint)) {
        write!(key, "{byte:02x}")?;
    }
    Ok(key)
}

fn read(path: &Path) -> Result<State> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        metadata => ensure!(metadata?.is_file(), "invalid Quick Terminal file"),
    }
    let bytes = fs::read(path)?;
    // Serde also accepts positional arrays for structs. An array is not an empty profile.
    ensure!(bytes.trim_ascii_start().starts_with(b"{"));
    let state: State = serde_json::from_slice(&bytes)?;
    for (host, entry) in &state.hosts {
        ensure!(host.len() == 64 && host.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')));
        ensure!(entry.generation != 0);
        match &entry.record {
            Record::Attached { session_id, tab_id } => {
                ensure!(!session_id.trim().is_empty() && tab_id.as_ref().is_none_or(|id| !id.trim().is_empty()));
            }
            Record::Pending { session_id: Some(id) } => ensure!(!id.trim().is_empty()),
            _ => {}
        }
    }
    Ok(state)
}

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_SYNC_DIRECTORY: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

fn sync(file: &File) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_SYNC_DIRECTORY.get() == Some(file.metadata()?.is_dir()) {
        return Err(std::io::Error::other("fixture sync failure"));
    }
    file.sync_all()
}

fn update(path: &Path, host: &str, change: impl FnOnce(&Entry) -> Result<Record>) -> Result<u64> {
    let dir = path.parent().context("missing state directory")?;
    fs::create_dir_all(dir)?;
    let _lock = crate::settings::lock_sibling(path, "Quick Terminal state is busy")?;
    let mut state = read(path)?;
    let current = state.hosts.entry(host.to_owned()).or_default();
    let next = change(current)?;
    if current.record == next {
        return Ok(current.generation);
    }
    let generation = current.generation.checked_add(1).context("Quick Terminal generation exhausted")?;
    *current = Entry { generation, record: next };
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, &state)?;
    sync(tmp.as_file())?;
    tmp.persist(path)?;
    // A create must not leave the client until the rename itself is durable.
    sync(&File::open(dir)?)?;
    Ok(generation)
}

pub(super) struct Target {
    path: PathBuf,
    host: String,
    identity: Record,
    // Creating a replacement can change identity before the view arrives.
    pub(super) input_destination: Option<(String, Option<String>)>,
    generation: u64,
    // Serialize from before inventory through accepted attachment. A second
    // window must not act on an inventory that predates the first create.
    _opening: File,
}

pub(super) fn load_target(endpoint: &str) -> Result<Target> {
    let path = path()?;
    let host = key(endpoint)?;
    fs::create_dir_all(path.parent().unwrap())?;
    let opening =
        File::options().write(true).create(true).truncate(false).open(path.with_extension(format!("{host}.lock")))?;
    opening.try_lock()?;
    let Entry { generation, record: identity } = read(&path)?.hosts.remove(&host).unwrap_or_default();
    let input_destination = match &identity {
        Record::Attached { session_id, tab_id } => Some((session_id.clone(), tab_id.clone())),
        Record::Pending { session_id: Some(id) } => Some((id.clone(), None)),
        _ => None,
    };
    Ok(Target { path, host, identity, input_destination, generation, _opening: opening })
}

#[derive(Debug)]
pub(super) struct SelectionError(pub(super) &'static str);

impl std::fmt::Display for SelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for SelectionError {}

impl Target {
    pub(super) fn unresolved(&self) -> bool {
        matches!(self.identity, Record::Pending { session_id: None })
    }

    pub(super) fn pending_id(&self) -> Option<&str> {
        match &self.identity {
            Record::Pending { session_id } => session_id.as_deref(),
            _ => None,
        }
    }

    pub(super) fn attached(&self) -> Option<(&str, Option<&str>)> {
        match &self.identity {
            Record::Attached { session_id, tab_id } => Some((session_id, tab_id.as_deref())),
            _ => None,
        }
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn accepts_retry(&self, generation: u64) -> bool {
        // The opening lock excludes another opener, but a live window can
        // still forget its destroyed session while inventory is in flight.
        self.generation == generation
            && read(&self.path)
                .is_ok_and(|state| state.hosts.get(&self.host).map_or(0, |entry| entry.generation) == generation)
    }

    pub(super) fn choose_target<'a>(&'a self, sessions: &'a [SessionEntry]) -> Result<InitialSession<'a>> {
        if let Some(id) = self.pending_id() {
            return Ok(InitialSession::Attach(id));
        }
        if let Record::Attached { session_id, .. } = &self.identity
            && let Some(row) = sessions.iter().find(|row| row.id == *session_id)
        {
            return Ok(InitialSession::Attach(&row.id));
        }
        let mut matches = sessions.iter().filter(|row| row.label == LABEL);
        match (matches.next(), matches.next()) {
            (Some(row), None) => Ok(InitialSession::Attach(&row.id)),
            _ if self.unresolved() => Err(SelectionError(UNCERTAIN).into()),
            (None, _) => Ok(InitialSession::Create(Some(LABEL))),
            _ => {
                Err(SelectionError("More than one session is named quick-terminal. Rename the others and retry.")
                    .into())
            }
        }
    }

    fn replace(&mut self, next: Record) -> Result<()> {
        self.generation = update(&self.path, &self.host, |current| {
            ensure!(current.generation == self.generation, "Quick Terminal operation superseded");
            Ok(next)
        })?;
        Ok(())
    }

    pub(super) fn begin_create(&mut self) -> Result<()> {
        ensure!(!matches!(self.identity, Record::Pending { .. }));
        self.replace(Record::Pending { session_id: None })
    }

    pub(super) fn accepts_save(&self, generation: u64, id: &str) -> bool {
        // A directory sync can fail after the confirmed ID has replaced the marker.
        (self.unresolved() && self.generation == generation)
            || (self.pending_id() == Some(id) && Some(self.generation) == generation.checked_add(1))
    }

    pub(super) fn created(&mut self, id: &str) -> Result<(), SelectionError> {
        let save = if self.pending_id() == Some(id) {
            File::open(self.path.parent().unwrap()).and_then(|dir| sync(&dir)).map_err(Into::into)
        } else {
            let confirmed = Record::Pending { session_id: Some(id.to_owned()) };
            self.replace(confirmed.clone()).map(|()| self.identity = confirmed)
        };
        save.map_err(|_| SelectionError("Rex created the session, but the app could not save its ID. Retry to save the ID and open that session."))
    }

    pub(super) fn retire_pending(&mut self) -> Result<()> {
        ensure!(self.pending_id().is_some());
        self.replace(Record::Vacant {})
    }

    pub(super) fn refused(&mut self) -> Result<()> {
        self.replace(self.identity.clone())
    }

    pub(super) fn matches(&self, endpoint: &str) -> bool {
        key(endpoint).is_ok_and(|host| host == self.host)
    }

    pub(super) fn saved_tab(&self, id: &str) -> Option<String> {
        self.attached().filter(|(session, _)| *session == id)?.1.map(str::to_owned)
    }

    pub(super) fn remember_attached(mut self, id: &str, tab: Option<&str>) -> Result<u64> {
        ensure!(!id.trim().is_empty());
        let tab_id = self.saved_tab(id).or_else(|| tab.filter(|id| !id.trim().is_empty()).map(str::to_owned));
        self.replace(Record::Attached { session_id: id.into(), tab_id })?;
        Ok(self.generation)
    }
}

pub(super) fn replace_tab(endpoint: &str, id: &str, generation: u64, tab: Option<&str>) -> Result<u64> {
    // A late view must not overwrite a newer opening or its pending create.
    update(&path()?, &key(endpoint)?, |current| {
        ensure!(
            current.generation == generation
                && matches!(&current.record, Record::Attached { session_id, .. } if session_id == id)
        );
        ensure!(tab.is_none_or(|id| !id.trim().is_empty()));
        Ok(Record::Attached { session_id: id.into(), tab_id: tab.map(str::to_owned) })
    })
}

pub(super) fn forget_if_current(endpoint: &str, id: &str) -> Result<()> {
    update(&path()?, &key(endpoint)?, |current| match &current.record {
        Record::Attached { session_id, .. } if session_id == id => Ok(Record::Vacant {}),
        record => Ok(record.clone()),
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::test_workspace_child;
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const ALPHA: &str = "ssh://lab@alpha.invalid:2222";
    const BETA: &str = "ssh://lab@alpha.invalid:2223";

    fn row(id: &str, label: &str) -> SessionEntry {
        SessionEntry { id: id.into(), label: label.into() }
    }

    #[test]
    fn quick_identity_round_trip_preserves_only_the_same_sessions_tab() {
        if !test_workspace_child(
            module_path!(),
            "quick_identity_round_trip_preserves_only_the_same_sessions_tab",
            |_, _| {},
        ) {
            return;
        }
        let alpha = load_target(ALPHA).unwrap();
        assert!(load_target("ssh://lab@ALPHA.invalid:2222").is_err());
        let beta = load_target(BETA).unwrap();
        alpha.remember_attached("one", Some("original")).unwrap();
        beta.remember_attached("two", None).unwrap();
        load_target(ALPHA).unwrap().remember_attached("one", Some("peer")).unwrap();
        let saved = path().unwrap();
        assert_eq!(fs::metadata(&saved).unwrap().permissions().mode() & 0o077, 0);
        assert!(!fs::read_to_string(&saved).unwrap().contains("lab@"));
        let alias = load_target("ssh://lab@ALPHA.invalid:2222").unwrap();
        assert_eq!(alias.identity, Record::Attached { session_id: "one".into(), tab_id: Some("original".into()) });
        alias.remember_attached("new", None).unwrap();
        forget_if_current(ALPHA, "one").unwrap();
        assert_eq!(load_target(ALPHA).unwrap().identity, Record::Attached { session_id: "new".into(), tab_id: None });
        forget_if_current(ALPHA, "new").unwrap();
        assert_eq!(load_target(ALPHA).unwrap().identity, Record::Vacant {});
        assert_eq!(load_target(BETA).unwrap().identity, Record::Attached { session_id: "two".into(), tab_id: None });
    }

    #[test]
    fn quick_selection_prefers_renamed_id_then_one_exact_label_never_the_first_row() {
        if !test_workspace_child(
            module_path!(),
            "quick_selection_prefers_renamed_id_then_one_exact_label_never_the_first_row",
            |_, _| {},
        ) {
            return;
        }
        use InitialSession::{Attach, Create};
        load_target(ALPHA).unwrap().remember_attached("one", None).unwrap();
        let mut target = load_target(ALPHA).unwrap();
        let rows = [row("other", "Quick-Terminal"), row("a", LABEL), row("b", LABEL), row("one", "renamed")];
        assert_eq!(target.choose_target(&rows).unwrap(), Attach("one"));
        assert!(target.choose_target(&rows[..3]).unwrap_err().to_string().contains("Rename"));
        assert_eq!(target.choose_target(&rows[..2]).unwrap(), Attach("a"));
        assert_eq!(target.choose_target(&rows[..1]).unwrap(), Create(Some(LABEL)));
        target.begin_create().unwrap();
        forget_if_current(ALPHA, "one").unwrap();
        drop(target);
        let unresolved = load_target(ALPHA).unwrap();
        assert!(unresolved.choose_target(&rows[..3]).is_err());
        assert!(unresolved.choose_target(&[]).is_err());
        assert_eq!(unresolved.choose_target(&rows[..2]).unwrap(), Attach("a"));
    }

    #[test]
    fn quick_late_commit_cannot_restore_a_forgotten_generation() {
        if !test_workspace_child(module_path!(), "quick_late_commit_cannot_restore_a_forgotten_generation", |_, _| {}) {
            return;
        }
        load_target(ALPHA).unwrap().remember_attached("one", Some("original")).unwrap();
        let stale = load_target(ALPHA).unwrap();
        let generation = stale.generation();
        forget_if_current(ALPHA, "one").unwrap();
        assert!(replace_tab(ALPHA, "one", generation, Some("late")).is_err());
        assert!(stale.remember_attached("one", Some("late")).is_err());
        assert_eq!(load_target(ALPHA).unwrap().identity, Record::Vacant {});
    }

    #[test]
    fn quick_invalid_state_never_authorizes_creation_on_another_host() {
        if !test_workspace_child(
            module_path!(),
            "quick_invalid_state_never_authorizes_creation_on_another_host",
            |_, _| {},
        ) {
            return;
        }
        let mut target = load_target(ALPHA).unwrap();
        let saved = path().unwrap();
        for bad in ["{", "{}", r#"{"hosts":{"bad":"creating"}}"#] {
            fs::write(&saved, bad).unwrap();
            assert!(load_target(BETA).is_err());
            assert!(target.begin_create().is_err());
            assert_eq!(fs::read_to_string(&saved).unwrap(), bad);
        }
        fs::remove_file(&saved).unwrap();
        std::os::unix::fs::symlink("missing", &saved).unwrap();
        assert!(load_target(BETA).is_err());
        assert!(load_target("./relative.sock").is_err());
    }
}
