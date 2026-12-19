//! The saved remote host rows, and the queries and edits on them.

use serde_json::Value;

use super::{EnumSetting, SCRIPT_QUESTIONS_ENDPOINT, SCRIPT_QUESTIONS_IDENTITY, Settings};

str_enum! {
    pub enum HostIcon {
        #[default]
        Globe => ("globe", "Globe"),
        Server => ("server", "Server"),
        Laptop => ("laptop", "Laptop"),
        Cloud => ("cloud", "Cloud"),
        Terminal => ("terminal", "Terminal"),
    }
}

impl HostIcon {
    pub const fn icon(self) -> crate::icons::IconName {
        use crate::icons::IconName;
        match self {
            Self::Globe => IconName::Globe,
            Self::Server => IconName::Server,
            Self::Laptop => IconName::Laptop,
            Self::Cloud => IconName::Cloud,
            Self::Terminal => IconName::Terminal,
        }
    }

    /// The solid drawing a host's tile in Settings shows. Everywhere else,
    /// such as the session switcher, a host keeps its Lucide outline.
    pub const fn glyph(self) -> crate::glyphs::Glyph {
        use crate::glyphs::Glyph;
        match self {
            Self::Globe => Glyph::Globe,
            Self::Server => Glyph::Server,
            Self::Laptop => Glyph::Laptop,
            Self::Cloud => Glyph::Cloud,
            Self::Terminal => Glyph::Terminal,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteHost {
    pub id: String,
    pub name: String,
    pub address: String,
    pub icon: HostIcon,
    pub paused: bool,
    pub home_key: Option<String>,
    pub allow_script_questions: bool,
    pub(crate) script_questions_identity: Option<String>,
}

impl RemoteHost {
    pub(super) fn from_json(value: &Value) -> Option<Self> {
        let address = value["address"].as_str()?;
        let allowed = value[SCRIPT_QUESTIONS_ENDPOINT]
            .as_str()
            .is_some_and(|saved| rex_core::server::permission_endpoint(address).as_deref() == Some(saved));
        Some(Self {
            id: value["id"].as_str()?.to_owned(),
            name: value["name"].as_str()?.to_owned(),
            address: address.to_owned(),
            icon: value["icon"].as_str().and_then(HostIcon::parse).unwrap_or_default(),
            paused: value["paused"].as_bool().unwrap_or(false),
            home_key: value["home_key"].as_str().map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned),
            allow_script_questions: allowed,
            script_questions_identity: value[SCRIPT_QUESTIONS_IDENTITY].as_str().map(str::to_owned),
        })
    }

    pub(crate) fn unique_question_host<'a>(rows: &'a [Self], raw_address: &str) -> Option<&'a Self> {
        use rex_core::server::permission_endpoint;
        let endpoint = permission_endpoint(raw_address)?;
        let mut matches = rows.iter().filter(|h| permission_endpoint(&h.address).as_ref() == Some(&endpoint));
        let host = matches.next()?;
        if matches.next().is_some()
            || host.id.trim().is_empty()
            || rows.iter().any(|h| !std::ptr::eq(h, host) && h.id == host.id)
        {
            return None;
        }
        Some(host)
    }
}

pub(crate) fn same_question_address(a: &str, b: &str) -> bool {
    use rex_core::server::permission_endpoint;
    a == b || permission_endpoint(a).is_some_and(|endpoint| permission_endpoint(b).as_ref() == Some(&endpoint))
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickTerminalHost {
    Local,
    Remote { id: String, origin: Option<String> },
    // Keep a malformed choice distinct from an intentional local selection.
    Invalid,
}

impl QuickTerminalHost {
    pub fn fingerprint(value: &str) -> String {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;
        let mut hex = String::with_capacity(64);
        for byte in Sha256::digest(value) {
            write!(hex, "{byte:02x}").unwrap();
        }
        hex
    }

    pub fn configured(host: &RemoteHost) -> Self {
        // Home servers assign IDs independently. Don't copy a home endpoint into the preference.
        let origin = host.home_key.as_deref().map(Self::fingerprint);
        Self::Remote { id: host.id.clone(), origin }
    }

    pub fn remote<'a>(&self, settings: &'a Settings) -> Option<&'a RemoteHost> {
        let Self::Remote { id, .. } = self else { return None };
        let index = settings.remote_host_index(id)?;
        let host = &settings.remote_hosts[index];
        if id.trim().is_empty()
            || settings.remote_hosts[index + 1..].iter().any(|h| h.id == *id)
            || *self != Self::configured(host)
        {
            return None;
        }
        Some(host)
    }
}

impl Settings {
    /// Returns a saved row only when a raw address and the row ID both identify one host.
    pub fn script_question_host(&self, raw_address: &str) -> Option<&RemoteHost> {
        RemoteHost::unique_question_host(&self.remote_hosts, raw_address)
    }

    /// What the window calls the server it shows: the matching remote host's
    /// display name (checked before local-socket detection so private sockets
    /// can act as configured hosts), None for an unlisted local socket, or a
    /// label from the address.
    pub fn host_name(&self, server: &str) -> Option<String> {
        use crate::host_picker::redacted_endpoint_label;

        if let Some(host) = self.remote_hosts.iter().find(|h| rex_core::server::same_server(&h.address, server)) {
            return Some(
                redacted_endpoint_label(server)
                    .or_else(|| redacted_endpoint_label(&host.address))
                    .unwrap_or_else(|| host.name.clone()),
            );
        }
        if rex_core::server::is_local(server) {
            return None;
        }
        if let Some(label) = redacted_endpoint_label(server) {
            return Some(label);
        }
        let mut name = server.trim();
        for scheme in ["https://", "http://", "wss://", "ws://"] {
            if let Some(rest) = name.strip_prefix(scheme) {
                name = rest;
                break;
            }
        }
        let authority = name.strip_suffix('/').unwrap_or(name);
        let host = authority.rsplit_once('@').map_or(authority, |(_, after)| after);
        Some(host.to_owned())
    }

    pub fn is_host_paused(&self, server: &str) -> bool {
        self.remote_hosts.iter().any(|h| h.paused && rex_core::server::same_server(&h.address, server))
    }

    pub fn set_host_paused(&mut self, server: &str, paused: bool) -> bool {
        let mut changed = false;
        for h in &mut self.remote_hosts {
            if rex_core::server::same_server(&h.address, server) && h.paused != paused {
                h.paused = paused;
                changed = true;
            }
        }
        changed
    }

    pub fn move_remote_host(&mut self, index: usize, delta: isize) -> Option<usize> {
        if index >= self.remote_hosts.len() {
            return None;
        }
        let target = index.checked_add_signed(delta)?;
        self.move_remote_host_to(index, target)
    }

    /// Moves the host at `index` to `target`, as a drag or the menu's moves
    /// ask. Returns where it landed, or `None` when it stays put.
    pub fn move_remote_host_to(&mut self, index: usize, target: usize) -> Option<usize> {
        if index >= self.remote_hosts.len() || target >= self.remote_hosts.len() || target == index {
            return None;
        }
        let host = self.remote_hosts.remove(index);
        self.remote_hosts.insert(target, host);
        Some(target)
    }

    /// Where the host `id` is in the list now. Background syncs add, remove
    /// and relink rows while a form or dialog is open, so a position taken
    /// earlier can name another host.
    pub fn remote_host_index(&self, id: &str) -> Option<usize> {
        self.remote_hosts.iter().position(|h| h.id == id)
    }

    /// Changes the host `id` into a host kept only on this device, if it's
    /// still in the list.
    pub fn edit_remote_host_locally(&mut self, id: &str, name: String, address: String, icon: HostIcon) -> bool {
        let Some(host) = self.remote_hosts.iter_mut().find(|h| h.id == id) else { return false };
        host.name = name;
        if !same_question_address(&host.address, &address) {
            host.allow_script_questions = false;
        }
        host.address = address;
        host.icon = icon;
        host.home_key = None;
        true
    }
}
