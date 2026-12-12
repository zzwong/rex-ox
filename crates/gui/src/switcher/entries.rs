use std::collections::HashSet;

use rex_core::{control::ProbeError, session::SessionEntry};

use crate::{icons::IconName, popover::SEPARATOR_H};

use super::{HEADER_H, HostSessionCache, HostSessions, ROW_H};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostState<'a> {
    Loaded { sessions: &'a [SessionEntry], refreshing: bool },
    Loading,
    Paused,
    Disconnected(&'static str),
    Failed(ProbeError),
    OfflineWithSessions { error: ProbeError, sessions: &'a [SessionEntry] },
}

impl<'a> HostState<'a> {
    fn sessions_are_offline(&self) -> bool {
        matches!(self, Self::OfflineWithSessions { .. })
    }

    fn sessions(&self) -> Option<&'a [SessionEntry]> {
        match self {
            Self::Loaded { sessions, .. } | Self::OfflineWithSessions { sessions, .. } => Some(sessions),
            _ => None,
        }
    }
}

/// Where a host in the switcher's list comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    /// The host this window shows.
    Current,
    ThisComputer,
    /// One of Settings > Remote Hosts.
    Remote,
}

/// A distinct host. The host palette moves the window's own host to the
/// top after numbering duplicate names in settings order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedHost {
    pub canonical: String,
    pub address: String,
    pub name: String,
    pub icon: IconName,
    pub listed: Listed,
    /// Position in `hosts_in_settings_order`. Saved host IDs need not be unique.
    pub settings_index: usize,
    /// Its ID in Settings > Remote Hosts, when it's one of those.
    pub remote_id: Option<String>,
    pub paused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostSnapshot<'a> {
    pub canonical: String,
    pub address: String,
    pub name: String,
    pub icon: IconName,
    pub is_current: bool,
    pub is_local: bool,
    /// Explicitly disconnected, so nothing dials it until it is reconnected.
    pub disconnected: bool,
    pub settings_index: Option<usize>,
    pub current_session: Option<&'a str>,
    pub state: HostState<'a>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionKey {
    Session { host_canonical: String, id: String },
    RetryHost(String),
    ResumeHost(String),
    ReconnectHost(String),
    Create { host_canonical: String, query: String },
    HeaderNewSession(String),
    NewSession { host_canonical: String },
    AddRemoteHost,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    HostHeader {
        host_canonical: String,
        host_address: String,
        host_name: String,
        host_icon: IconName,
        is_current_host: bool,
        online: bool,
        /// A disconnected host's header reconnects it.
        reconnect: bool,
        status: Option<&'static str>,
    },
    Separator,
    Notice {
        text: String,
    },
    Session {
        host_canonical: String,
        host_address: String,
        host_name: String,
        is_current_host: bool,
        offline: bool,
        id: String,
        label: String,
        current: bool,
        label_matches: Vec<usize>,
    },
    RetryHost {
        host_canonical: String,
        host_address: String,
        host_name: String,
        reason: &'static str,
        show_host: bool,
    },
    ResumeHost {
        host_canonical: String,
        host_address: String,
        host_name: String,
    },
    Create {
        host_canonical: String,
        host_address: String,
        host_name: String,
        is_current_host: bool,
        query: String,
        multi_host: bool,
    },
    NewSession {
        host_canonical: String,
        host_address: String,
        host_name: String,
        is_current_host: bool,
        /// Set when the row is a no-match "New Session" that creates this name.
        query: Option<String>,
    },
    AddRemoteHost,
}

impl Entry {
    pub fn is_selectable(&self) -> bool {
        !matches!(
            self,
            Self::HostHeader { online: false, reconnect: false, .. } | Self::Separator | Self::Notice { .. }
        )
    }

    pub fn height(&self) -> f32 {
        match self {
            Self::HostHeader { .. } => HEADER_H,
            Self::Separator => SEPARATOR_H,
            _ => ROW_H,
        }
    }

    pub fn selection_key(&self) -> Option<SelectionKey> {
        Some(match self {
            Self::Session { host_canonical, id, .. } => {
                SelectionKey::Session { host_canonical: host_canonical.clone(), id: id.clone() }
            }
            Self::RetryHost { host_canonical, .. } => SelectionKey::RetryHost(host_canonical.clone()),
            Self::ResumeHost { host_canonical, .. } => SelectionKey::ResumeHost(host_canonical.clone()),
            Self::Create { host_canonical, query, .. }
            | Self::NewSession { host_canonical, query: Some(query), .. } => {
                SelectionKey::Create { host_canonical: host_canonical.clone(), query: query.clone() }
            }
            Self::HostHeader { host_canonical, reconnect: true, .. } => {
                SelectionKey::ReconnectHost(host_canonical.clone())
            }
            Self::HostHeader { host_canonical, online: true, .. } => {
                SelectionKey::HeaderNewSession(host_canonical.clone())
            }
            Self::NewSession { host_canonical, .. } => {
                SelectionKey::NewSession { host_canonical: host_canonical.clone() }
            }
            Self::AddRemoteHost => SelectionKey::AddRemoteHost,
            Self::HostHeader { online: false, reconnect: false, .. } | Self::Separator | Self::Notice { .. } => {
                return None;
            }
        })
    }
}

/// Where `query` first appears in `session_label`, ignoring case, as the
/// label's character positions. Host names never match: a host's sessions
/// are listed under it, so a match on its name would keep every one of them.
pub fn match_session(query: &str, session_label: &str) -> Option<Vec<usize>> {
    let q: Vec<char> = lowercase(query.trim()).map(|(c, _)| c).collect();
    if q.is_empty() {
        return Some(Vec::new());
    }
    let label: Vec<(char, usize)> = lowercase(session_label).collect();
    let start = label.windows(q.len()).position(|w| w.iter().map(|(c, _)| c).eq(&q))?;
    let mut positions: Vec<usize> = label[start..start + q.len()].iter().map(|&(_, i)| i).collect();
    positions.dedup();
    Some(positions)
}

/// Each character's lowercase form, which can be more than one character,
/// paired with the position of the character it came from, so a match
/// highlights the characters the user sees.
fn lowercase(s: &str) -> impl Iterator<Item = (char, usize)> + '_ {
    s.chars().enumerate().flat_map(|(i, c)| c.to_lowercase().map(move |l| (l, i)))
}

fn name_chars(s: &str) -> impl Iterator<Item = char> + '_ {
    lowercase(s).map(|(c, _)| c)
}

fn same_name(a: &str, b: &str) -> bool {
    name_chars(a).eq(name_chars(b))
}

fn display_label(s: &SessionEntry) -> String {
    if s.label.is_empty() { "untitled".to_owned() } else { s.label.clone() }
}

/// Disambiguates duplicate display names across distinct hosts without revealing
/// raw addresses.
pub fn disambiguate_host_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = std::collections::HashMap::<String, usize>::new();
    names
        .into_iter()
        .map(|name| {
            let count = seen.entry(name_chars(name).collect()).or_default();
            *count += 1;
            if *count > 1 { format!("{name} ({})", *count) } else { name.to_owned() }
        })
        .collect()
}

enum HostCreate {
    Ready(usize, String),
    Unavailable(usize),
    Ambiguous(String),
}

/// A configured name may match several hosts even if the picker has numbered
/// their display names. Only an unqualified query can fall back to local creation.
fn parse_host_create_query(q: &str, hosts: &[&HostSnapshot<'_>], names: &[String]) -> Option<HostCreate> {
    if hosts.len() <= 1 {
        return None;
    }
    let resolve = |host: &str, name: &str| {
        if host.is_empty() || name.is_empty() {
            return None;
        }
        let matches: Vec<_> = hosts
            .iter()
            .enumerate()
            .filter(|(i, h)| same_name(&h.name, host) || same_name(&names[*i], host))
            .map(|(i, _)| i)
            .collect();
        match matches.as_slice() {
            [] => None,
            &[i] if matches!(hosts[i].state, HostState::Loaded { .. }) => Some(HostCreate::Ready(i, name.to_owned())),
            &[i] => Some(HostCreate::Unavailable(i)),
            _ => {
                let labels = matches.iter().map(|&i| names[i].as_str()).collect::<Vec<_>>().join(", ");
                Some(HostCreate::Ambiguous(format!("Multiple hosts match: {labels}")))
            }
        }
    };
    for (idx, _) in q.char_indices().rev() {
        if let Some(tail) = q[idx..].get(..4)
            && tail.eq_ignore_ascii_case(" on ")
            && let Some(target) = resolve(q[idx + 4..].trim(), q[..idx].trim())
        {
            return Some(target);
        }
    }
    // Prefer the longest exact host prefix, including names containing a colon.
    q.rmatch_indices(':').find_map(|(idx, _)| resolve(&q[..idx], q[idx + 1..].trim()))
}

pub fn build_entries(hosts: &[HostSnapshot<'_>], query: &str) -> Vec<Entry> {
    let q = query.trim();
    let multi_host = hosts.len() > 1;
    let mut hosts: Vec<_> = hosts.iter().collect();
    hosts.sort_by_key(|h| (!h.is_local, h.settings_index.unwrap_or(usize::MAX)));
    let names = disambiguate_host_names(hosts.iter().map(|h| h.name.as_str()));
    let current_host = hosts.iter().enumerate().find(|(_, h)| h.is_current);
    let current_connected = current_host.is_some_and(|(_, h)| matches!(h.state, HostState::Loaded { .. }));
    let host_header = |i: usize| {
        let host = &hosts[i];
        (multi_host || host.disconnected).then(|| Entry::HostHeader {
            host_canonical: host.canonical.clone(),
            host_address: host.address.clone(),
            host_name: names[i].clone(),
            host_icon: host.icon,
            is_current_host: host.is_current,
            online: matches!(host.state, HostState::Loaded { .. }),
            reconnect: host.disconnected,
            status: match host.state {
                HostState::Loading => Some("Loading…"),
                HostState::Loaded { refreshing: true, .. } => Some("Refreshing…"),
                HostState::Paused => Some("Paused"),
                HostState::Failed(_) | HostState::OfflineWithSessions { .. } => Some("Offline"),
                HostState::Disconnected(msg) => Some(msg),
                HostState::Loaded { refreshing: false, .. } => None,
            },
        })
    };
    let session_row = |i: usize, s: &SessionEntry, label, label_matches| {
        let host = &hosts[i];
        Entry::Session {
            host_canonical: host.canonical.clone(),
            host_address: host.address.clone(),
            host_name: names[i].clone(),
            is_current_host: host.is_current,
            offline: host.state.sessions_are_offline(),
            id: s.id.clone(),
            label,
            current: host.current_session == Some(s.id.as_str()),
            label_matches,
        }
    };

    let mut out = Vec::new();
    if q.is_empty() {
        for (i, host) in hosts.iter().enumerate() {
            out.extend(host_header(i));
            if let Some(sessions) = host.state.sessions() {
                out.extend(sessions.iter().map(|s| session_row(i, s, display_label(s), vec![])));
            }
            match host.state {
                HostState::Loaded { .. } => {}
                HostState::Loading if !multi_host => {
                    out.push(Entry::Notice { text: "Loading sessions…".to_owned() });
                }
                HostState::Paused => {
                    out.push(Entry::ResumeHost {
                        host_canonical: host.canonical.clone(),
                        host_address: host.address.clone(),
                        host_name: names[i].clone(),
                    });
                }
                HostState::Disconnected(msg) if !multi_host => {
                    out.push(Entry::Notice { text: msg.to_owned() });
                }
                HostState::Loading | HostState::Disconnected(_) => {}
                HostState::Failed(err) | HostState::OfflineWithSessions { error: err, .. } => {
                    out.push(Entry::RetryHost {
                        host_canonical: host.canonical.clone(),
                        host_address: host.address.clone(),
                        host_name: names[i].clone(),
                        reason: err.label(),
                        show_host: !multi_host,
                    });
                }
            }
        }
        if current_connected && let Some((i, ch)) = current_host {
            if !out.is_empty() {
                out.push(Entry::Separator);
            }
            out.push(Entry::NewSession {
                host_canonical: ch.canonical.clone(),
                host_address: ch.address.clone(),
                host_name: names[i].clone(),
                is_current_host: true,
                query: None,
            });
        }
        if !out.is_empty() {
            out.push(Entry::Separator);
        }
        out.push(Entry::AddRemoteHost);
        return out;
    }

    // A qualifier controls creation, but session names still match the whole query.
    let target = parse_host_create_query(q, &hosts, &names);
    let mut offline_hits = HashSet::new();
    for (hi, host) in hosts.iter().enumerate() {
        let mut hits = Vec::new();
        for s in host.state.sessions().unwrap_or_default() {
            let label = display_label(s);
            if let Some(matched) = match_session(q, &label) {
                hits.push(session_row(hi, s, label, matched));
            }
        }
        if !hits.is_empty() && host.state.sessions_are_offline() {
            offline_hits.insert(hi);
        }
        if matches!(target, Some(HostCreate::Unavailable(i)) if i == hi) {
            out.push(Entry::Notice {
                text: format!("{}: {}", names[hi], crate::host_picker::state_label(&host.state)),
            });
        } else if !hits.is_empty() {
            out.extend(host_header(hi));
        }
        out.extend(hits);
    }

    let mut create_rows = Vec::new();
    let unqualified = target.is_none();
    let can_create = matches!(target, None | Some(HostCreate::Ready(..)));
    match target {
        Some(HostCreate::Ready(i, name)) => {
            let host = &hosts[i];
            let taken = host.state.sessions().unwrap_or_default().iter().any(|s| same_name(&display_label(s), &name));
            if taken {
                create_rows.push(Entry::Notice { text: format!("{} already has “{name}”", names[i]) });
            } else {
                create_rows.push(Entry::Create {
                    host_canonical: host.canonical.clone(),
                    host_address: host.address.clone(),
                    host_name: names[i].clone(),
                    is_current_host: host.is_current,
                    query: name,
                    multi_host,
                });
            }
            if !host.is_current {
                create_rows.push(Entry::NewSession {
                    host_canonical: host.canonical.clone(),
                    host_address: host.address.clone(),
                    host_name: names[i].clone(),
                    is_current_host: false,
                    query: None,
                });
            }
        }
        Some(HostCreate::Ambiguous(text)) => create_rows.push(Entry::Notice { text }),
        Some(HostCreate::Unavailable(_)) | None => {}
    }
    if current_connected
        && can_create
        && let Some((cur_idx, ch)) = current_host
    {
        // Cached hits can't be opened, so only live hits suppress a named New Session.
        let live_match = out.iter().any(|e| matches!(e, Entry::Session { offline: false, .. }));
        let no_matches = !live_match && unqualified;
        create_rows.push(Entry::NewSession {
            host_canonical: ch.canonical.clone(),
            host_address: ch.address.clone(),
            host_name: names[cur_idx].clone(),
            is_current_host: true,
            query: no_matches.then(|| q.to_owned()),
        });
    }

    if !create_rows.is_empty() {
        if !out.is_empty() {
            out.push(Entry::Separator);
        }
        out.extend(create_rows);
    }

    // Recovery goes below create actions so it cannot hijack Enter. Only a
    // host whose cached sessions matched offers it; a host's name never does.
    let status_rows: Vec<Entry> = hosts
        .iter()
        .enumerate()
        .filter(|(i, h)| offline_hits.contains(i) && !h.is_current)
        .filter_map(|(i, h)| match h.state {
            HostState::OfflineWithSessions { error, .. } => Some(Entry::RetryHost {
                host_canonical: h.canonical.clone(),
                host_address: h.address.clone(),
                host_name: names[i].clone(),
                reason: error.label(),
                show_host: true,
            }),
            _ => None,
        })
        .collect();
    if !status_rows.is_empty() {
        if !out.is_empty() {
            out.push(Entry::Separator);
        }
        out.extend(status_rows);
    } else if out.is_empty() {
        out.push(Entry::Notice { text: "No matching sessions".to_owned() });
    }

    out
}

pub(crate) fn first_selection(entries: &[Entry], query: &str) -> Option<usize> {
    if query.trim().is_empty() {
        // Adding a header action should not make Enter create a session instead of selecting one.
        if let Some(i) = entries
            .iter()
            .position(|e| matches!(e, Entry::Session { current: true, .. }))
            .or_else(|| entries.iter().position(|e| matches!(e, Entry::Session { .. })))
        {
            return Some(i);
        }
    } else if let Some(i) = entries.iter().position(|e| matches!(e, Entry::Session { offline: false, .. })) {
        return Some(i);
    } else if entries.iter().any(|e| matches!(e, Entry::Notice { .. }))
        && !entries.iter().any(|e| matches!(e, Entry::NewSession { .. }))
    {
        // Leave Enter idle until a live match or the requested create action is available.
        return None;
    }
    // Add Remote Host is always listed, so it is never the default: a picker opened
    // while its hosts are still loading would keep it selected once sessions arrive.
    // Typed text never defaults to an unnamed new session.
    let typed = !query.trim().is_empty();
    entries.iter().position(|e| {
        e.is_selectable()
            && !matches!(e, Entry::AddRemoteHost)
            && !(typed && matches!(e, Entry::NewSession { query: None, .. } | Entry::HostHeader { .. }))
    })
}

pub(super) fn seed_selection(entries: &[Entry], query: &str, selected_key: &mut Option<SelectionKey>) {
    // Only an initially empty result can choose a default. Don't retarget a row that went away.
    if selected_key.is_none() {
        *selected_key = first_selection(entries, query).and_then(|i| entries[i].selection_key());
    }
}

pub(super) fn step_selection(entries: &[Entry], selected: Option<usize>, by: isize, wrap: bool) -> Option<usize> {
    let selectable: Vec<usize> =
        entries.iter().enumerate().filter(|(_, e)| e.is_selectable()).map(|(i, _)| i).collect();
    let Some(cur) = selected.and_then(|selected| selectable.iter().position(|&i| i == selected)) else {
        return if by < 0 { selectable.last() } else { selectable.first() }.copied();
    };
    let len = selectable.len() as isize;
    let next = cur as isize + by;
    let next = if wrap { next.rem_euclid(len) } else { next.clamp(0, len - 1) };
    Some(selectable[next as usize])
}

/// Never retarget Enter to a different row when an async update removes the selection.
pub(super) fn resolve_selection(entries: &[Entry], key: &SelectionKey) -> Option<usize> {
    entries.iter().position(|e| e.selection_key().as_ref() == Some(key))
}

/// A retained list is useful even after its source stops refreshing. When
/// both sources have lists, prefer the one currently responsible for reads.
pub(super) fn picker_host_state<'a>(
    picker: HostState<'a>,
    sidebar: Option<HostState<'a>>,
    prefer_sidebar: bool,
) -> HostState<'a> {
    let Some(sidebar) = sidebar else { return picker };
    let (primary, other) = if prefer_sidebar { (sidebar, picker) } else { (picker, sidebar) };
    match (primary, other.sessions()) {
        (HostState::Failed(error), Some(sessions)) if !sessions.is_empty() => {
            HostState::OfflineWithSessions { error, sessions }
        }
        (HostState::Loading, Some(sessions)) if !sessions.is_empty() => {
            HostState::Loaded { sessions, refreshing: true }
        }
        (primary, _) => primary,
    }
}

pub(super) fn cached_host_state<'a>(cache: &'a HostSessionCache, canonical: &str) -> HostState<'a> {
    match cache.get(canonical) {
        None | Some(HostSessions::Loading) => HostState::Loading,
        Some(HostSessions::Loaded { sessions, refreshing, .. }) => {
            HostState::Loaded { sessions: sessions.as_slice(), refreshing: *refreshing }
        }
        Some(HostSessions::Failed { error, .. }) => HostState::Failed(*error),
    }
}
