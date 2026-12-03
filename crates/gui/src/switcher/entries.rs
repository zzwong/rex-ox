use std::{cmp::Reverse, collections::HashSet};

use rex_core::{control::ProbeError, session::SessionEntry};

use crate::{fuzzy, icons::IconName, popover::SEPARATOR_H};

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

/// A configured host, in the host palette's order: the window's own, This
/// Computer, then each remote host, each once, with names told apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedHost {
    pub canonical: String,
    pub address: String,
    pub name: String,
    pub icon: IconName,
    pub listed: Listed,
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
        score: i32,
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
        show_host: bool,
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

/// Scores `query` against `session_label` and `host_name` (direct label, host
/// name, `"{host} {label}"`, and `"{label} {host}"`). Returns `(score, label_positions)`.
pub fn match_session(query: &str, session_label: &str, host_name: &str) -> Option<(i32, Vec<usize>)> {
    let q = query.trim();
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let mut best: Option<(i32, Vec<usize>)> = None;
    let mut consider = |score, label_positions| {
        if best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, label_positions));
        }
    };

    if let Some(m) = fuzzy::score(q, session_label) {
        // Direct session-title matches win over host-only or cross-boundary hits.
        consider(m.score + 20, m.positions);
    }
    if !host_name.is_empty() {
        if let Some(m) = fuzzy::score(q, host_name) {
            consider(m.score, Vec::new());
        }
        let host_first = format!("{host_name} {session_label}");
        if let Some(m) = fuzzy::score(q, &host_first) {
            let s_offset = host_name.chars().count() + 1;
            consider(m.score + 10, m.positions.into_iter().filter_map(|p| p.checked_sub(s_offset)).collect());
        }
        let session_first = format!("{session_label} {host_name}");
        if let Some(m) = fuzzy::score(q, &session_first) {
            let s_chars = session_label.chars().count();
            consider(m.score + 10, m.positions.into_iter().filter(|&p| p < s_chars).collect());
        }
    }
    best
}

fn display_label(s: &SessionEntry) -> String {
    if s.label.is_empty() { "untitled".to_owned() } else { s.label.clone() }
}

/// Disambiguates duplicate display names across distinct hosts without revealing
/// raw addresses.
pub fn disambiguate_host_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let raw: Vec<&str> = names.into_iter().collect();
    let mut totals = std::collections::HashMap::<String, usize>::new();
    for name in &raw {
        *totals.entry(name.to_ascii_lowercase()).or_default() += 1;
    }
    let mut seen = std::collections::HashMap::<String, usize>::new();
    raw.into_iter()
        .map(|name| {
            let key = name.to_ascii_lowercase();
            let count = seen.entry(key.clone()).or_default();
            *count += 1;
            if totals.get(&key).copied().unwrap_or(0) > 1 && *count > 1 {
                format!("{name} ({})", *count)
            } else {
                name.to_owned()
            }
        })
        .collect()
}

fn strip_host_prefix<'a>(q: &'a str, host_name: &str) -> Option<&'a str> {
    let h_chars: Vec<char> = host_name.chars().collect();
    if h_chars.is_empty() {
        return None;
    }
    let mut iter = q.char_indices();
    for hc in h_chars {
        let (_, qc) = iter.next()?;
        if qc.to_lowercase().ne(hc.to_lowercase()) {
            return None;
        }
    }
    let rest_start = iter.next().map_or(q.len(), |(idx, _)| idx);
    let rest = &q[rest_start..];
    let after_sep = rest
        .strip_prefix(": ")
        .or_else(|| rest.strip_prefix(':'))
        .or_else(|| rest.strip_prefix('/'))
        .or_else(|| rest.strip_prefix(' '))?;
    let name = after_sep.trim();
    (!name.is_empty()).then_some(name)
}

/// Parses explicit cross-host create syntax (`"<name> on <host>"` or
/// `"<host> <name>"`, `"<host>: <name>"`, `"<host>/<name>"`) against
/// loaded hosts. Returns `(host_index, session_name)`.
pub fn parse_host_create_query(query: &str, hosts: &[HostSnapshot<'_>]) -> Option<(usize, String)> {
    let q = query.trim();
    if q.is_empty() || hosts.len() <= 1 {
        return None;
    }
    let loaded: Vec<(usize, &HostSnapshot<'_>)> =
        hosts.iter().enumerate().filter(|(_, h)| matches!(h.state, HostState::Loaded { .. })).collect();

    for (idx, _) in q.char_indices().rev() {
        if let Some(tail) = q[idx..].get(..4)
            && tail.eq_ignore_ascii_case(" on ")
        {
            let name = q[..idx].trim();
            let host_part = q[idx + 4..].trim();
            if !name.is_empty() && !host_part.is_empty() {
                let want = host_part.to_lowercase();
                let mut matched = loaded.iter().filter(|(_, h)| h.name.to_lowercase() == want);
                if let (Some(&(hi, _)), None) = (matched.next(), matched.next()) {
                    return Some((hi, name.to_owned()));
                }
            }
        }
    }

    let mut by_len = loaded;
    by_len.sort_by(|a, b| b.1.name.len().cmp(&a.1.name.len()).then(a.0.cmp(&b.0)));
    for (hi, h) in by_len {
        if let Some(name) = strip_host_prefix(q, &h.name) {
            return Some((hi, name.to_owned()));
        }
    }
    None
}

pub fn build_entries(hosts: &[HostSnapshot<'_>], query: &str) -> Vec<Entry> {
    let q = query.trim();
    let multi_host = hosts.len() > 1;
    let current_host = hosts.iter().enumerate().find(|(_, h)| h.is_current);
    let current_connected = current_host.is_some_and(|(_, h)| matches!(h.state, HostState::Loaded { .. }));

    let mut grouped: Vec<_> = hosts.iter().enumerate().collect();
    grouped.sort_by_key(|(_, h)| (!h.is_local, h.settings_index.unwrap_or(usize::MAX)));
    let host_header = |host: &HostSnapshot<'_>| {
        (multi_host || host.disconnected).then(|| Entry::HostHeader {
            host_canonical: host.canonical.clone(),
            host_address: host.address.clone(),
            host_name: host.name.clone(),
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
    let session_row = |host: &HostSnapshot<'_>, s: &SessionEntry, label, (score, label_matches)| Entry::Session {
        host_canonical: host.canonical.clone(),
        host_address: host.address.clone(),
        host_name: host.name.clone(),
        is_current_host: host.is_current,
        offline: host.state.sessions_are_offline(),
        id: s.id.clone(),
        label,
        current: host.current_session == Some(s.id.as_str()),
        score,
        label_matches,
    };

    let mut out = Vec::new();
    if q.is_empty() {
        for (_, host) in grouped {
            out.extend(host_header(host));
            if let Some(sessions) = host.state.sessions() {
                out.extend(sessions.iter().map(|s| session_row(host, s, display_label(s), (0, vec![]))));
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
                        host_name: host.name.clone(),
                        show_host: false,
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
                        host_name: host.name.clone(),
                        reason: err.label(),
                        show_host: !multi_host,
                    });
                }
            }
        }
        if current_connected && let Some((_, ch)) = current_host {
            if !out.is_empty() {
                out.push(Entry::Separator);
            }
            out.push(Entry::NewSession {
                host_canonical: ch.canonical.clone(),
                host_address: ch.address.clone(),
                host_name: ch.name.clone(),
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

    let host_create = parse_host_create_query(q, hosts);
    let mut offline_hits = HashSet::new();
    for (hi, host) in grouped {
        let Some(sessions) = host.state.sessions() else { continue };
        let mut hits = Vec::new();
        for s in sessions {
            let label = display_label(s);
            let matched = match_session(q, &label, if multi_host { &host.name } else { "" }).or_else(|| {
                let (target_idx, parsed_name) = host_create.as_ref()?;
                if hi == *target_idx {
                    fuzzy::score(parsed_name, &label).map(|m| (m.score + 20, m.positions))
                } else {
                    None
                }
            });
            if let Some(matched) = matched {
                hits.push((matched.0, session_row(host, s, label, matched)));
            }
        }
        if !hits.is_empty() {
            if host.state.sessions_are_offline() {
                offline_hits.insert(hi);
            }
            hits.sort_by_key(|(score, _)| Reverse(*score));
            out.extend(host_header(host));
            out.extend(hits.into_iter().map(|(_, entry)| entry));
        }
    }

    // Explicit create / new-session actions per targeted or current host.
    let mut create_rows: Vec<Entry> = Vec::new();
    let mut emitted_new_hosts: HashSet<String> = HashSet::new();
    let host_has_session = |host: &HostSnapshot<'_>, name: &str| match host.state {
        HostState::Loaded { sessions, .. } => sessions.iter().any(|s| display_label(s).eq_ignore_ascii_case(name)),
        _ => false,
    };

    if let Some((target_idx, ref parsed_name)) = host_create
        && !hosts[target_idx].is_current
    {
        let h = &hosts[target_idx];
        if !host_has_session(h, parsed_name) {
            create_rows.push(Entry::Create {
                host_canonical: h.canonical.clone(),
                host_address: h.address.clone(),
                host_name: h.name.clone(),
                is_current_host: false,
                query: parsed_name.clone(),
                multi_host: true,
            });
        }
        create_rows.push(Entry::NewSession {
            host_canonical: h.canonical.clone(),
            host_address: h.address.clone(),
            host_name: h.name.clone(),
            is_current_host: false,
            query: None,
        });
        emitted_new_hosts.insert(h.canonical.clone());
    }

    for h in hosts.iter().filter(|h| !h.is_current && matches!(h.state, HostState::Loaded { .. })) {
        if fuzzy::score(q, &h.name).is_some() && emitted_new_hosts.insert(h.canonical.clone()) {
            create_rows.push(Entry::NewSession {
                host_canonical: h.canonical.clone(),
                host_address: h.address.clone(),
                host_name: h.name.clone(),
                is_current_host: false,
                query: None,
            });
        }
    }

    if current_connected && let Some((cur_idx, ch)) = current_host {
        // Cached hits can't be opened, so only live hits suppress a named New Session.
        let live_match = out.iter().any(|e| matches!(e, Entry::Session { offline: false, .. }));
        let no_matches = !live_match && host_create.is_none() && create_rows.is_empty();
        if let Some((idx, name)) = &host_create
            && *idx == cur_idx
            && !host_has_session(ch, name)
        {
            create_rows.push(Entry::Create {
                host_canonical: ch.canonical.clone(),
                host_address: ch.address.clone(),
                host_name: ch.name.clone(),
                is_current_host: true,
                query: name.clone(),
                multi_host,
            });
        }
        create_rows.push(Entry::NewSession {
            host_canonical: ch.canonical.clone(),
            host_address: ch.address.clone(),
            host_name: ch.name.clone(),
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

    // Recovery goes below create actions so it cannot hijack Enter.
    let status_rows: Vec<Entry> = hosts
        .iter()
        .enumerate()
        .filter(|(i, h)| offline_hits.contains(i) || fuzzy::score(q, &h.name).is_some())
        .filter_map(|(_, h)| match h.state {
            HostState::Loading => Some(Entry::Notice { text: format!("{}: Loading sessions…", h.name) }),
            HostState::Paused => Some(Entry::ResumeHost {
                host_canonical: h.canonical.clone(),
                host_address: h.address.clone(),
                host_name: h.name.clone(),
                show_host: true,
            }),
            HostState::Failed(err) | HostState::OfflineWithSessions { error: err, .. } if !h.is_current => {
                Some(Entry::RetryHost {
                    host_canonical: h.canonical.clone(),
                    host_address: h.address.clone(),
                    host_name: h.name.clone(),
                    reason: err.label(),
                    show_host: true,
                })
            }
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
    } else if let Some((i, _, _)) = entries
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| match entry {
            Entry::Session { offline, score, .. } => Some((i, *offline, *score)),
            _ => None,
        })
        .max_by_key(|&(i, offline, score)| (!offline, score, Reverse(i)))
    {
        return Some(i);
    }
    // Add Remote Host is always listed, so it is never the default: a picker opened
    // while its hosts are still loading would keep it selected once sessions arrive.
    entries.iter().position(|e| e.is_selectable() && !matches!(e, Entry::AddRemoteHost))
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
