//! Grants live in the local settings file, never in the shared host inventory.

use std::{collections::HashSet, io, path::Path};

use rex_core::server::{is_local, permission_endpoint};
use serde_json::{Map, Value, json};

use super::{
    persistence::{
        lock_settings, read_existing_root_checked, read_root_checked, settings_missing, unreadable_hosts, write_root,
    },
    *,
};

#[cfg(test)]
mod tests;

const VERSION: &str = "remote_control_grants_version";
const LOCAL: &str = "local_remote_control_endpoint";
const GRANT: &str = "remote_control_grant";

pub(crate) const MIGRATION_NOTICE: &str =
    "Remote Control is now limited to This Computer. To restore automation on another host, allow it in Remote Hosts.";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum HostIdentity {
    Local(String),
    Saved { endpoint: String, id: String, home: Option<String>, generation: Option<String> },
}

impl HostIdentity {
    fn saved(host: &RemoteHost) -> Option<Self> {
        // Host edits already rotate this row token on replacement for script questions.
        Some(Self::Saved {
            endpoint: permission_endpoint(&host.address)?,
            id: host.id.clone(),
            home: host.home_key.clone(),
            generation: host.script_questions_identity.clone(),
        })
    }

    fn saved_grant(&self) -> Value {
        let Self::Saved { endpoint, id, home, generation } = self else { unreachable!() };
        json!({"endpoint": endpoint, "id": id, "home_key": home, "generation": generation})
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Grants {
    local: Option<String>,
    saved: HashSet<HostIdentity>,
}

impl Grants {
    pub(super) fn parse(root: &Value) -> Self {
        if root[VERSION].as_u64() != Some(1) {
            return Self::default();
        }
        let saved = root["remote_hosts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let host = HostIdentity::saved(&RemoteHost::from_json(row)?)?;
                (row[GRANT] == host.saved_grant()).then_some(host)
            })
            .collect();
        Self { local: root[LOCAL].as_str().map(str::to_owned), saved }
    }
}

pub(super) fn mark_new_profile(root: &mut Map<String, Value>) {
    root.entry(VERSION).or_insert(json!(1));
}

/// Clear a grant on replacement, promotion to a different identity, or ambiguity.
/// A later edit that brings the old address or ID back must not revive it.
pub(super) fn prune_hosts(raw: &mut [Value], hosts: &[RemoteHost]) {
    for (row, host) in raw.iter_mut().zip(hosts) {
        if row.get(GRANT).is_some()
            && (HostIdentity::saved(host).is_none_or(|id| row[GRANT] != id.saved_grant())
                || row[SCRIPT_QUESTIONS_IDENTITY].as_str() != host.script_questions_identity.as_deref()
                || RemoteHost::unique_question_host(hosts, &host.address).is_none())
        {
            row.as_object_mut().unwrap().remove(GRANT);
        }
    }
}

/// Only an existing unversioned profile that had turned the global switch on
/// inherits the grant. Claim the notice under the same lock as the migration.
pub(crate) fn migrate(path: &Path, local: &str) -> io::Result<bool> {
    if settings_missing(path) {
        return Ok(false);
    }
    let _lock = lock_settings(path)?;
    let Some(mut root) = read_existing_root_checked(path)? else { return Ok(false) };
    if root.contains_key(VERSION) {
        return Ok(false);
    }
    let local = (root.get("remote_control").and_then(Value::as_bool) == Some(true) && is_local(local))
        .then(|| permission_endpoint(local))
        .flatten();
    root.remove(LOCAL);
    if let Some(rows) = root.get_mut("remote_hosts").and_then(Value::as_array_mut) {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            row.remove(GRANT);
        }
    }
    if let Some(local) = &local {
        root.insert(LOCAL.into(), json!(local));
    }
    mark_new_profile(&mut root);
    write_root(path, &mut root)?;
    Ok(local.is_some())
}

impl Settings {
    pub(crate) fn remote_control_source(&self, local: &str, address: &str) -> Option<HostIdentity> {
        let endpoint = permission_endpoint(address)?;
        if is_local(local) && permission_endpoint(local).as_ref() == Some(&endpoint) {
            return Some(HostIdentity::Local(endpoint));
        }
        HostIdentity::saved(self.script_question_host(address)?)
    }

    pub(crate) fn remote_control_granted(&self, host: &HostIdentity) -> bool {
        match host {
            HostIdentity::Local(endpoint) => self.remote_control_grants.local.as_ref() == Some(endpoint),
            HostIdentity::Saved { .. } => self.remote_control_grants.saved.contains(host),
        }
    }

    pub(crate) fn remote_control_host(&self, local: &str, host: Option<&RemoteHost>) -> Option<HostIdentity> {
        match host {
            None if is_local(local) => Some(HostIdentity::Local(permission_endpoint(local)?)),
            Some(host) => {
                let current = self.script_question_host(&host.address)?;
                let id = HostIdentity::saved(host)?;
                (HostIdentity::saved(current)? == id
                    && !(is_local(local) && permission_endpoint(local) == permission_endpoint(&host.address)))
                .then_some(id)
            }
            None => None,
        }
    }

    pub(crate) fn set_remote_control_grant(path: &Path, host: &HostIdentity, allowed: bool) -> Result<Self, String> {
        let _lock = lock_settings(path).map_err(|err| format!("Could not save settings: {err}"))?;
        let mut root = read_root_checked(path).map_err(|err| format!("Could not read settings: {err}"))?;
        let changed = || "That host changed in another window. Open Remote Hosts to try again.".to_owned();
        // Don't interpret an unsupported version or bypass a migration that could not write.
        if root.get(VERSION).and_then(Value::as_u64) != Some(1) && path.exists() {
            return Err("Could not read Remote Control grants. Restart Rex Ox to try again.".into());
        }
        match host {
            HostIdentity::Local(endpoint) => {
                if allowed {
                    root.insert(LOCAL.into(), json!(endpoint));
                } else if root.get(LOCAL).and_then(Value::as_str) == Some(endpoint) {
                    root.remove(LOCAL);
                }
            }
            HostIdentity::Saved { endpoint, id, .. } => {
                if let Some(err) = unreadable_hosts(&root) {
                    return Err(format!("Could not read settings: {err}"));
                }
                let current = Self::parse_json(&Value::Object(root.clone()));
                let found = current.script_question_host(endpoint).ok_or_else(changed)?;
                if HostIdentity::saved(found).as_ref() != Some(host) {
                    return Err(changed());
                }
                let rows = root.get_mut("remote_hosts").and_then(Value::as_array_mut).ok_or_else(changed)?;
                let row = rows.iter_mut().find(|row| row["id"].as_str() == Some(id)).ok_or_else(changed)?;
                let row = row.as_object_mut().unwrap();
                if allowed {
                    row.insert(GRANT.into(), host.saved_grant());
                } else {
                    row.remove(GRANT);
                }
            }
        }
        write_root(path, &mut root).map_err(|err| format!("Could not save settings: {err}"))?;
        Ok(Self::parse_json(&Value::Object(root)))
    }
}
