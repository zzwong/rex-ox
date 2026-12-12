//! The Mac app's host actions: Switch Host, New Session on Host…, Connect,
//! Disconnect and Remove. Each lists the hosts it can act on in the palette,
//! from the session switcher's list of hosts, or takes one by name.

use std::collections::HashSet;

use rex_core::server;

use crate::{
    palette::{Action, Glyph, Item},
    switcher::{HostState, Listed, ListedHost},
    workspace::{Command, attach_failure},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostVerb {
    Switch,
    NewSession,
    Connect,
    Disconnect,
    Remove,
}

impl HostVerb {
    /// Whether the verb can act on `host`.
    fn takes(self, host: &ListedHost) -> bool {
        let remote = host.remote_id.is_some();
        match self {
            Self::Switch => host.listed == Listed::Current || !host.paused,
            Self::NewSession => !host.paused,
            Self::Connect => remote && host.paused,
            Self::Disconnect => remote && !host.paused,
            Self::Remove => remote,
        }
    }

    /// The name the step's chip shows.
    pub fn chip(self) -> &'static str {
        match self {
            Self::Switch | Self::NewSession => "Host",
            Self::Connect => "Connect Host",
            Self::Disconnect => "Disconnect Host",
            Self::Remove => "Remove Host",
        }
    }

    /// The field's placeholder: the list filters as the Mac's does.
    pub fn placeholder(self) -> &'static str {
        "Filter hosts…"
    }

    /// What the toast says when no host fits.
    pub fn nothing(self) -> &'static str {
        match self {
            Self::Switch => "No other host to switch to",
            Self::NewSession => "No connected host",
            Self::Connect => "Every remote host is connected",
            Self::Disconnect => "No connected remote host",
            Self::Remove => "No remote hosts",
        }
    }
}

/// Whether the palette leaves this verb's row out of its list: Disconnect
/// and Remove have nothing to name without a remote host, so the Mac hides
/// them until there is one.
pub fn hidden(verb: HostVerb, hosts: &[ListedHost]) -> bool {
    matches!(verb, HostVerb::Disconnect | HostVerb::Remove) && !hosts.iter().any(|h| verb.takes(h))
}

/// The palette's rows for `verb`, in the order `hosts` is given. `tail` says
/// what a host's row shows at its end, from the state the window already
/// has; drawing a list never dials a host.
pub fn rows(verb: HostVerb, hosts: &[ListedHost], tail: &dyn Fn(&ListedHost) -> Option<String>) -> Vec<Item> {
    let mut out: Vec<Item> = match verb {
        HostVerb::Switch => switch_rows(hosts, tail),
        _ => hosts.iter().filter(|h| verb.takes(h)).map(|h| row(verb, h, tail)).collect(),
    };
    let mut reserved: HashSet<_> = out.iter().map(|row| row.title.to_ascii_lowercase()).collect();
    if verb == HostVerb::Switch {
        reserved.insert("add remote host…".into());
    }
    let mut seen = HashSet::new();
    if verb == HostVerb::Switch {
        seen.insert("add remote host…".into());
    }
    for row in &mut out {
        if seen.insert(row.title.to_ascii_lowercase()) {
            continue;
        }
        for n in 2..=reserved.len() + hosts.len() + 1 {
            let title = format!("{} ({n})", row.title);
            let key = title.to_ascii_lowercase();
            if !reserved.contains(&key) && seen.insert(key) {
                row.title = title;
                break;
            }
        }
    }
    if verb == HostVerb::Switch {
        out.push(Item::new("Add Remote Host…", Action::Run(Command::AddRemoteHost)));
    }
    out
}

/// This Computer first, as the Mac lists it, then the other hosts, each with
/// the tick on the one the window shows.
fn switch_rows(hosts: &[ListedHost], tail: &dyn Fn(&ListedHost) -> Option<String>) -> Vec<Item> {
    let this_computer = hosts
        .iter()
        .find(|h| h.listed == Listed::ThisComputer)
        .or_else(|| hosts.iter().find(|h| h.listed == Listed::Current));
    let mut out: Vec<Item> = this_computer
        .filter(|h| HostVerb::Switch.takes(h))
        .map(|h| row(HostVerb::Switch, h, tail))
        .into_iter()
        .collect();
    out.extend(
        hosts
            .iter()
            .filter(|h| this_computer.is_none_or(|this| this.canonical != h.canonical))
            .filter(|h| HostVerb::Switch.takes(h))
            .map(|h| row(HostVerb::Switch, h, tail)),
    );
    out
}

pub(crate) fn redacted_endpoint_label(address: &str) -> Option<String> {
    if address.contains('%') && server::address_refusal(address) == Some(server::AddressRefusal::PercentEncoding) {
        return Some("Invalid address".to_owned());
    }
    (attach_failure::endpoint_without_query_or_fragment(address) != address)
        .then(|| endpoint_label(address).unwrap_or_else(|| "Current Server".to_owned()))
}

fn endpoint_label(address: &str) -> Option<String> {
    let endpoint = attach_failure::endpoint_without_query_or_fragment(address);
    if server::is_local(address) {
        return Some(endpoint.to_owned());
    }
    attach_failure::endpoint_host_label(endpoint).map(|host| match attach_failure::display_scheme(endpoint.trim()).0 {
        Some(scheme) => format!("{scheme}://{host}"),
        None => host,
    })
}

fn row(verb: HostVerb, host: &ListedHost, tail: &dyn Fn(&ListedHost) -> Option<String>) -> Item {
    let address = &host.address;
    let sub = endpoint_label(address);
    let title = if attach_failure::endpoint_without_query_or_fragment(address) == address
        && (server::is_local(address) || (sub.is_some() && attach_failure::safe_host_name(&host.name)))
    {
        &host.name
    } else {
        sub.as_deref().unwrap_or("Current Server")
    };
    let item = Item::new(title, Action::Run(Command::Host(verb, Some(host.address.clone()))));
    Item { sub, tail: tail(host), glyph: Glyph::Icon(host.icon), current: host.listed == Listed::Current, ..item }
}

/// What a host's row says at its end: how many sessions it has, or why it
/// has none.
pub fn state_label(state: &HostState<'_>) -> String {
    match state {
        HostState::Loaded { sessions, .. } => sessions_label(sessions.len()),
        HostState::Loading => "Loading…".to_owned(),
        HostState::Paused => "Paused".to_owned(),
        HostState::Disconnected(message) => (*message).to_owned(),
        HostState::Failed(_) | HostState::OfflineWithSessions { .. } => "Offline".to_owned(),
    }
}

fn sessions_label(count: usize) -> String {
    match count {
        0 => "No sessions".to_owned(),
        1 => "1 session".to_owned(),
        n => format!("{n} sessions"),
    }
}

/// The host `asked` names: its address, then its name in any case, then
/// its ID in Settings.
pub fn find<'a>(hosts: &'a [ListedHost], asked: &str) -> Option<&'a ListedHost> {
    let asked = asked.trim();
    hosts
        .iter()
        .find(|h| server::same_server(&h.address, asked))
        .or_else(|| hosts.iter().find(|h| h.name.eq_ignore_ascii_case(asked)))
        .or_else(|| hosts.iter().find(|h| h.remote_id.as_deref() == Some(asked)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::IconName;

    fn host(name: &str, address: &str, listed: Listed, remote: bool, paused: bool) -> ListedHost {
        ListedHost {
            canonical: server::canonical_address(address),
            address: address.to_owned(),
            name: name.to_owned(),
            icon: IconName::Server,
            listed,
            settings_index: 0,
            remote_id: remote.then(|| name.to_ascii_lowercase()),
            paused,
        }
    }

    fn hosts() -> Vec<ListedHost> {
        vec![
            host("Studio", "https://studio.ts.net", Listed::Current, true, false),
            host("This Computer", "/run/user/1000/rex/server.sock", Listed::ThisComputer, false, false),
            host("Lab", "https://lab.ts.net", Listed::Remote, true, true),
            host("Spare", "ssh://spare", Listed::Remote, true, false),
        ]
    }

    fn titles(verb: HostVerb, hosts: &[ListedHost]) -> Vec<String> {
        self::rows(verb, hosts, &|_| None).into_iter().map(|i| i.title).collect()
    }

    #[::core::prelude::v1::test]
    fn each_verb_lists_the_hosts_it_can_act_on() {
        assert_eq!(titles(HostVerb::Switch, &hosts()), ["This Computer", "Studio", "Spare", "Add Remote Host…"]);
        assert_eq!(titles(HostVerb::NewSession, &hosts()), ["Studio", "This Computer", "Spare"]);
        assert_eq!(titles(HostVerb::Connect, &hosts()), ["Lab"]);
        assert_eq!(titles(HostVerb::Disconnect, &hosts()), ["Studio", "Spare"]);
        assert_eq!(titles(HostVerb::Remove, &hosts()), ["Studio", "Lab", "Spare"]);
    }

    #[::core::prelude::v1::test]
    fn a_row_acts_on_its_host_by_address() {
        let rows = self::rows(HostVerb::Disconnect, &hosts(), &|_| None);
        assert_eq!(rows[1].action, Action::Run(Command::Host(HostVerb::Disconnect, Some("ssh://spare".to_owned()))));
        assert!(rows[0].current);
        assert_eq!(rows[1].sub.as_deref(), Some("ssh://spare"));
    }

    #[::core::prelude::v1::test]
    fn the_switcher_hides_credentials_but_keeps_the_endpoint_as_the_target() {
        for (address, name, safe) in [
            ("https://user:password@lab.invalid:8443/?token=private", "Lab", "https://lab.invalid:8443"),
            ("https://lab.invalid:8443/path-token", "lab.invalid:8443/path-token", "https://lab.invalid:8443"),
        ] {
            let hosts = [host(name, address, Listed::Current, false, false)];
            let rows = self::rows(HostVerb::Switch, &hosts, &|_| None);
            assert_eq!(rows[0].title, safe);
            assert_eq!(rows[0].sub.as_deref(), Some(safe));
            assert_eq!(rows[0].action, Action::Run(Command::Host(HostVerb::Switch, Some(address.to_owned()))));
        }
    }

    #[::core::prelude::v1::test]
    fn safe_names_do_not_change_between_windows_at_two_sockets_on_one_host() {
        for current in [0, 1] {
            let mut hosts = [
                host("studio", "ssh://studio/first", Listed::Remote, true, false),
                host("studio (2)", "ssh://studio/second", Listed::Remote, true, false),
            ];
            hosts[current].listed = Listed::Current;
            let rows = rows(HostVerb::Switch, &hosts, &|_| None);
            for host in &hosts {
                let action = Action::Run(Command::Host(HostVerb::Switch, Some(host.address.clone())));
                assert_eq!(rows.iter().find(|row| row.action == action).unwrap().title, host.name);
            }
        }
    }

    #[::core::prelude::v1::test]
    fn redacted_host_names_still_distinguish_two_endpoints() {
        let hosts = [
            host("lab.invalid/first", "ssh://lab.invalid/first", Listed::Current, true, false),
            host("lab.invalid/second", "ssh://lab.invalid/second", Listed::Remote, true, false),
            host("ssh://lab.invalid (2)", "/local.sock", Listed::Remote, true, false),
        ];
        assert_eq!(
            titles(HostVerb::Switch, &hosts),
            ["ssh://lab.invalid", "ssh://lab.invalid (3)", "ssh://lab.invalid (2)", "Add Remote Host…"]
        );
    }

    /// Switching with no remote host still lists This Computer, ticked, and
    /// the way to add one; Disconnect and Remove have nothing to name.
    #[::core::prelude::v1::test]
    fn switch_lists_this_computer_first_and_ends_with_add() {
        let local = [host("This Computer", "/run/user/1000/rex/server.sock", Listed::Current, false, false)];
        let rows = self::rows(HostVerb::Switch, &local, &|_| None);
        assert_eq!(rows.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["This Computer", "Add Remote Host…"]);
        assert!(rows[0].current);
        assert_eq!(rows[1].action, Action::Run(Command::AddRemoteHost));
        assert!(hidden(HostVerb::Disconnect, &local));
        assert!(hidden(HostVerb::Remove, &local));
        assert!(!hidden(HostVerb::Switch, &local), "Switch Host stays");

        // One remote host, offline.
        let mut one = local.to_vec();
        one.push(host("Lab", "https://lab.ts.net", Listed::Remote, true, false));
        let tails = |h: &ListedHost| match h.listed {
            Listed::Remote => Some("Offline".to_owned()),
            _ => None,
        };
        let rows = self::rows(HostVerb::Switch, &one, &tails);
        assert_eq!(
            rows.iter().map(|i| (i.title.as_str(), i.sub.as_deref(), i.tail.as_deref())).collect::<Vec<_>>(),
            [
                ("This Computer", Some("/run/user/1000/rex/server.sock"), None),
                ("Lab", Some("https://lab.ts.net"), Some("Offline")),
                ("Add Remote Host…", None, None),
            ]
        );
        assert!(!hidden(HostVerb::Remove, &one));

        // Two hosts: the one in use keeps its tick where the Mac lists it.
        let two = hosts();
        let rows = self::rows(HostVerb::Switch, &two, &|h| Some(h.name.clone()));
        assert_eq!(
            rows.iter().map(|i| (i.title.as_str(), i.current)).collect::<Vec<_>>(),
            [("This Computer", false), ("Studio", true), ("Spare", false), ("Add Remote Host…", false),]
        );
    }

    #[::core::prelude::v1::test]
    fn a_state_reads_as_sessions_or_as_why_it_has_none() {
        use rex_core::session::SessionEntry;
        let sessions = [SessionEntry { id: "a".into(), label: "a".into() }];
        assert_eq!(state_label(&HostState::Loaded { sessions: &sessions, refreshing: false }), "1 session");
        assert_eq!(state_label(&HostState::Loaded { sessions: &[], refreshing: true }), "No sessions");
        assert_eq!(state_label(&HostState::Loading), "Loading…");
        assert_eq!(state_label(&HostState::Paused), "Paused");
        assert_eq!(state_label(&HostState::Disconnected("Reconnecting…")), "Reconnecting…");
        assert_eq!(state_label(&HostState::Failed(rex_core::control::ProbeError::ConnectionRefused)), "Offline");
    }

    #[::core::prelude::v1::test]
    fn a_host_is_found_by_address_name_or_id() {
        let hosts = hosts();
        let name = |asked: &str| find(&hosts, asked).map(|h| h.name.as_str());
        assert_eq!(name("https://lab.ts.net/"), Some("Lab"));
        assert_eq!(name("unix:///run/user/1000/rex/server.sock"), Some("This Computer"));
        assert_eq!(name("this computer"), Some("This Computer"));
        assert_eq!(name(" spare "), Some("Spare"));
        assert_eq!(name("nowhere"), None);
    }
}
