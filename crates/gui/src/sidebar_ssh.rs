//! Keep only SSH forwards which have served a workspace. A picker or Settings
//! probe can create a forward too, but isn't permission to observe the host.

use std::{
    collections::{HashMap, hash_map::Entry},
    path::PathBuf,
    sync::OnceLock,
};

use rex_core::{control::SshAttachment, server::canonical_address, ssh::older_forward};
use tokio::sync::watch;

use crate::settings::RemoteHost;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forward {
    pub address: String,
    pub socket: PathBuf,
    pub generation: u64,
}

impl Forward {
    pub fn same_endpoint(&self, other: &Self) -> bool {
        self.socket == other.socket && self.address == other.address
    }
}

#[derive(Clone)]
pub struct VisitedHost {
    current: Forward,
    slots: HashMap<String, SshAttachment>,
}

type Addresses = HashMap<String, VisitedHost>;

fn attached() -> &'static watch::Sender<Addresses> {
    static HOSTS: OnceLock<watch::Sender<Addresses>> = OnceLock::new();
    HOSTS.get_or_init(|| watch::channel(HashMap::new()).0)
}

pub fn note_attachment(address: &str, attachment: Option<SshAttachment>) {
    if let Some(attachment) = attachment
        && !crate::host_link::is_disconnected(address)
    {
        record_forward(attached(), address.trim(), attachment);
    }
}

fn record_forward(attached: &watch::Sender<Addresses>, address: &str, attachment: SshAttachment) {
    let key = canonical_address(address);
    let forward = |attachment: &SshAttachment| Forward {
        address: address.to_owned(),
        socket: attachment.socket.clone(),
        generation: attachment.generation,
    };
    attached.send_if_modified(|hosts| {
        match hosts.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(VisitedHost {
                    current: forward(&attachment),
                    slots: HashMap::from([(address.into(), attachment)]),
                });
            }
            Entry::Occupied(mut entry) => {
                let host = entry.get_mut();
                // A canonical host can have more than one SSH slot. Keep each
                // slot's ordering even when another slot becomes current.
                if host.slots.get(address).is_some_and(|old| {
                    if attachment.socket == old.socket {
                        attachment.generation <= old.generation
                    } else {
                        older_forward(&attachment.socket, &old.socket)
                    }
                }) {
                    return false;
                }
                let select = host.current.address == address || attachment.generation > host.current.generation;
                if select {
                    host.current = forward(&attachment);
                }
                host.slots.insert(address.into(), attachment);
                // Observers only see the selected forward, not slot history.
                return select;
            }
        }
        true
    });
}

pub fn changes() -> watch::Receiver<Addresses> {
    attached().subscribe()
}

pub fn attached_forward(address: &str) -> Option<Forward> {
    attached().borrow().get(&canonical_address(address)).map(|host| host.current.clone())
}

fn retain_configured(hosts: &mut Addresses, configured: &[RemoteHost], has_sidebar: bool, active: &[String]) -> bool {
    let before = hosts.len();
    // A disconnected host releases its forward like a paused one, and makes
    // a new one when a window connects to it again.
    hosts.retain(|key, host| {
        (has_sidebar || active.contains(&host.current.address))
            && configured.iter().any(|h| {
                !h.paused && !crate::host_link::is_disconnected(&h.address) && canonical_address(&h.address) == *key
            })
    });
    before != hosts.len()
}

/// Called when pruning transports, not when rendering a sidebar. Removing a
/// host also forgets its visit: re-adding the address doesn't log it back in.
pub fn keep_configured(configured: &[RemoteHost], has_sidebar: bool, active: &[String]) -> Vec<String> {
    attached().send_if_modified(|hosts| retain_configured(hosts, configured, has_sidebar, active));
    retained()
}

/// A one-shot Settings probe may run on a temporary runtime while the main
/// window is borrowed. Its cleanup must not close a workspace's transport.
pub fn retained() -> Vec<String> {
    let mut keep = crate::workspace::pending_ssh_tunnels();
    keep.extend(attached().borrow().values().map(|host| host.current.address.clone()));
    keep
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_visited_unpaused_addresses_with_the_forward_maps_spelling() {
        let configured = |address: &str, paused| RemoteHost {
            id: address.into(),
            name: "Build".into(),
            address: address.into(),
            icon: crate::settings::HostIcon::Globe,
            paused,
            home_key: None,
            allow_script_questions: false,
            script_questions_identity: None,
        };
        let (attached, _) = watch::channel(Addresses::new());
        for (address, socket) in
            [("ssh://BUILD", "socket-a"), ("ssh://paused", "socket-b"), ("ssh://removed", "socket-c")]
        {
            record_forward(&attached, address, SshAttachment { socket: socket.into(), generation: 1 });
        }
        let mut hosts = attached.borrow().clone();
        let configured =
            [configured("ssh://build", false), configured("ssh://paused", true), configured("ssh://new", false)];
        assert!(retain_configured(&mut hosts, &configured, true, &[]));
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts["ssh://build"].current.address, "ssh://BUILD");
        assert_eq!(hosts["ssh://build"].current.socket, PathBuf::from("socket-a"));
        assert!(!retain_configured(&mut hosts, &configured, true, &[]));

        // An attached window still needs its transport without a sidebar.
        assert!(!retain_configured(&mut hosts, &configured, false, &["ssh://BUILD".into()]));
        assert!(retain_configured(&mut hosts, &configured, false, &[]));
        assert!(hosts.is_empty());
        // Reopening the layout doesn't authorize a fresh SSH login or a probe's forward.
        assert!(!retain_configured(&mut hosts, &configured, true, &[]));
        attached.send_replace(hosts);
        record_forward(&attached, "ssh://BUILD", SshAttachment { socket: "socket-d".into(), generation: 2 });
        assert_eq!(attached.borrow()["ssh://build"].current.socket, PathBuf::from("socket-d"));
    }

    #[test]
    fn a_reconnect_notifies_once_even_when_the_forward_is_unchanged() {
        let address = "ssh://build";
        let (attached, mut changes) = watch::channel(Addresses::new());
        let note = |socket: u64, generation| {
            let socket = format!("{}-{socket:016x}.sock", std::process::id()).into();
            record_forward(&attached, address, SshAttachment { socket, generation });
        };
        let mut notified = || {
            assert!(changes.has_changed().unwrap());
            changes.borrow_and_update()[address].current.clone()
        };
        note(10, 1);
        let first = notified();
        note(10, 3);
        let reconnected = notified();
        assert!(first.same_endpoint(&reconnected));
        assert_eq!(reconnected.generation, 3);
        note(10, 3);
        assert!(!changes.has_changed().unwrap());
        note(10, 1);
        assert!(!changes.has_changed().unwrap());
        assert_eq!(changes.borrow()[address].current, reconnected);

        note(11, 2);
        assert!(changes.has_changed().unwrap());
        let replacement = changes.borrow_and_update()[address].current.clone();
        assert!(!replacement.same_endpoint(&reconnected));
        note(10, 4);
        assert!(!changes.has_changed().unwrap());
        assert_eq!(changes.borrow()[address].current, replacement);

        // Equivalent sidebar addresses can have separate live SSH slots.
        let alias = |generation| {
            let socket = format!("{}-{:016x}.sock", std::process::id(), 9).into();
            record_forward(&attached, "ssh://BUILD", SshAttachment { socket, generation });
        };
        alias(1);
        assert!(!changes.has_changed().unwrap());
        alias(5);
        assert!(changes.has_changed().unwrap());
        assert_eq!(changes.borrow_and_update()[address].current.address, "ssh://BUILD");
        note(10, 6);
        assert!(!changes.has_changed().unwrap());
        note(11, 7);
        assert!(changes.has_changed().unwrap());
        assert_eq!(changes.borrow_and_update()[address].current.address, address);
    }

    #[test]
    fn a_late_reconnect_does_not_reauthorize_a_disconnected_host() {
        let _guard = crate::host_link::serialize();
        let address = "ssh://observer-disconnect.invalid";
        assert!(crate::host_link::disconnect(address));
        note_attachment(address, Some(SshAttachment { socket: "live.sock".into(), generation: 1 }));
        assert!(crate::host_link::reconnect(address));
        assert!(attached_forward(address).is_none());
    }
}
