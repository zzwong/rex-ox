//! Hosts the user disconnected from Settings > Remote Hosts.
//!
//! A disconnect closes the client's connections to a host and keeps it listed,
//! unlike a pause: a paused host is remembered in the settings file and left
//! out of the sidebar until it is resumed, while a disconnected host is only
//! left alone for this run of the app. Reconnecting, or switching to the host,
//! connects again.

use std::{
    collections::HashSet,
    sync::{Mutex, OnceLock},
};

use rex_core::server::canonical_address;
use tokio::sync::watch;

fn hosts() -> &'static Mutex<HashSet<String>> {
    static HOSTS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    HOSTS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Bumped whenever the set changes, so every window can act on it.
fn generation() -> &'static watch::Sender<u64> {
    static GEN: OnceLock<watch::Sender<u64>> = OnceLock::new();
    GEN.get_or_init(|| watch::channel(0).0)
}

pub fn changes() -> watch::Receiver<u64> {
    generation().subscribe()
}

/// The current generation, for a window that checks for changes while drawing
/// rather than waiting on [`changes`].
pub fn generation_value() -> u64 {
    *generation().borrow()
}

/// Stops connecting to `address`. Returns whether that changed anything.
pub fn disconnect(address: &str) -> bool {
    let added = hosts().lock().unwrap().insert(canonical_address(address));
    if added {
        generation().send_modify(|g| *g += 1);
    }
    added
}

/// Connects to `address` again. Returns whether it was disconnected.
pub fn reconnect(address: &str) -> bool {
    let removed = hosts().lock().unwrap().remove(&canonical_address(address));
    if removed {
        generation().send_modify(|g| *g += 1);
    }
    removed
}

pub fn is_disconnected(address: &str) -> bool {
    hosts().lock().unwrap().contains(&canonical_address(address))
}

/// Every disconnected address, for the tests that must not leak state
/// between cases.
#[cfg(test)]
pub fn clear() {
    hosts().lock().unwrap().clear();
}

/// Serializes the tests that use this process-wide set.
#[cfg(test)]
pub(crate) fn serialize() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The set is global, so this is one test: two would race through it.
    #[test]
    fn disconnect_holds_until_reconnect_and_matches_equivalent_addresses() {
        let _guard = serialize();
        clear();
        assert!(!is_disconnected("https://studio.ts.net:8443"));
        assert!(disconnect("https://studio.ts.net:8443/"));
        assert!(is_disconnected("https://STUDIO.ts.net:8443"));
        // A second disconnect is not a change.
        assert!(!disconnect("https://studio.ts.net:8443"));
        assert!(reconnect("https://studio.ts.net:8443"));
        assert!(!is_disconnected("https://studio.ts.net:8443"));
        assert!(!reconnect("https://studio.ts.net:8443"));

        assert!(disconnect("unix:///var/tmp/lab/rex-run/server.sock"));
        assert!(is_disconnected("/var/tmp/lab/rex-run/server.sock"));
        clear();
    }
}
