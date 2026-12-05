//! Local window assignments; the server's admitted view still owns the layout.

#![cfg_attr(
    not(any(test, feature = "terminal-bench")),
    expect(dead_code, reason = "Presenter ownership has no normal-build consumers yet.")
)]

use std::collections::{BTreeMap, HashMap, HashSet};

use rex_core::{server::canonical_address, view::SessionView};
use serde_json::Value;

use super::displayed::Displayed;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Scope {
    Tab(String),
    #[cfg_attr(
        all(not(test), feature = "terminal-bench"),
        expect(dead_code, reason = "The lab shell opens whole tabs only.")
    )]
    Layer {
        tab: String,
        layer: String,
        block: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResolvedScope<'v> {
    Tab(&'v str),
    Layer { tab: &'v str, layer: &'v str, block: &'v str },
}

impl Scope {
    pub(crate) fn resolve_in<'v>(&self, view: SessionView<'v>) -> Option<ResolvedScope<'v>> {
        match self {
            Self::Tab(tab) => Some(ResolvedScope::Tab(view.window(tab)?.id()?)),
            Self::Layer { tab, layer, block } => {
                let window = view.window(tab)?;
                if window.fullscreen_zoomed_block_id() == Some(block) {
                    return None;
                }
                let layer = window.raw()["layers"].as_array()?.iter().find(|candidate| {
                    candidate["layer_id"] == *layer
                        && candidate["kind"] == "floating"
                        && candidate["state"] != "minimized"
                })?;
                let layout = &layer["layout"];
                let leaf = layout["block_id"].as_str()?;
                (leaf == block && layout["split"].is_null()).then_some(ResolvedScope::Layer {
                    tab: window.id()?,
                    layer: layer["layer_id"].as_str()?,
                    block: leaf,
                })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Identity {
    incarnation: u64,
    endpoint: String,
    session: String,
}

impl Identity {
    pub(crate) fn new(incarnation: u64, endpoint: &str, shown: &str) -> Self {
        Self { incarnation, endpoint: canonical_address(endpoint), session: shown.to_owned() }
    }

    fn matches_view(&self, view: SessionView<'_>) -> bool {
        view.session_id().is_none_or(|id| id == self.session)
            && matches!(view.raw().get("windows"), Some(Value::Array(_) | Value::Null))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Token(u64);

#[cfg_attr(
    all(not(test), feature = "terminal-bench"),
    expect(dead_code, reason = "The lab shell has no pane content.")
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Presenter {
    Main,
    Window(Token),
}

struct Assignment {
    scope: Scope,
    identity: Identity,
}

#[derive(Default, PartialEq, Eq)]
enum Availability {
    #[default]
    Active,
    Suspended,
    AwaitingResumeView,
}

#[derive(Default)]
pub(super) struct Presenters {
    last_token: u64,
    assignments: BTreeMap<Token, Assignment>,
    availability: Availability,
}

impl Presenters {
    /// Record a successfully opened window using the current Displayed snapshot and identity.
    #[cfg(test)]
    pub(crate) fn assign(&mut self, scope: Scope, identity: Identity, view: SessionView<'_>) -> Option<Token> {
        self.assign_after_open(scope, identity, view, Some).map(|(token, _)| token)
    }

    pub(super) fn assign_after_open<W>(
        &mut self,
        scope: Scope,
        identity: Identity,
        view: SessionView<'_>,
        open: impl FnOnce(Token) -> Option<W>,
    ) -> Option<(Token, W)> {
        if !self.is_active()
            || !identity.matches_view(view)
            || scope.resolve_in(view).is_none()
            || self.assigned(&identity, &scope).is_some()
        {
            return None;
        }
        let token = Token(self.last_token.checked_add(1).expect("presenter token exhausted"));
        let window = open(token)?;
        self.last_token = token.0;
        self.assignments.insert(token, Assignment { scope, identity });
        Some((token, window))
    }

    pub(super) fn is_active(&self) -> bool {
        self.availability == Availability::Active
    }

    #[cfg_attr(
        all(not(test), feature = "terminal-bench"),
        expect(dead_code, reason = "The lab shell has no pane content.")
    )]
    pub(crate) fn scope(&self, token: Token) -> Option<&Scope> {
        self.assignments.get(&token).map(|assignment| &assignment.scope)
    }

    pub(crate) fn assigned(&self, identity: &Identity, scope: &Scope) -> Option<Token> {
        self.assignments.iter().find_map(|(&token, a)| (&a.identity == identity && &a.scope == scope).then_some(token))
    }

    #[cfg_attr(
        all(not(test), feature = "terminal-bench"),
        expect(dead_code, reason = "The lab shell has no pane content.")
    )]
    fn in_view<'v>(
        &self,
        identity: &Identity,
        view: SessionView<'v>,
    ) -> impl Iterator<Item = (Token, ResolvedScope<'v>)> {
        self.assignments
            .iter()
            .filter(move |(_, a)| &a.identity == identity)
            .filter_map(move |(&token, a)| Some((token, a.scope.resolve_in(view)?)))
    }

    /// A suspended window holds its loan until recovery or retirement, even though it presents nothing.
    #[cfg_attr(
        all(not(test), feature = "terminal-bench"),
        expect(dead_code, reason = "The lab shell has no pane content.")
    )]
    pub(crate) fn lent_layers<'v>(&self, identity: &Identity, view: SessionView<'v>, tab: &str) -> HashSet<&'v str> {
        if !identity.matches_view(view) {
            return HashSet::new();
        }
        self.in_view(identity, view)
            .filter_map(|(_, scope)| match scope {
                ResolvedScope::Layer { tab: owner, layer, .. } if owner == tab => Some(layer),
                _ => None,
            })
            .collect()
    }

    #[cfg_attr(
        all(not(test), feature = "terminal-bench"),
        expect(dead_code, reason = "The lab shell has no pane content.")
    )]
    pub(crate) fn presented_blocks<'a>(
        &self,
        identity: &Identity,
        view: SessionView<'a>,
        main_tab: Option<&str>,
    ) -> HashMap<&'a str, Presenter> {
        let mut blocks = HashMap::new();
        if !identity.matches_view(view) {
            return blocks;
        }
        let active = self.availability == Availability::Active;
        let mut tabs = HashMap::new();
        let mut loans = HashMap::new();
        for (token, scope) in self.in_view(identity, view) {
            match scope {
                ResolvedScope::Tab(tab) => tabs.insert(tab, token),
                ResolvedScope::Layer { block, .. } => loans.insert(block, token),
            };
        }
        for tab in view.windows() {
            let Some(id) = tab.id() else { continue };
            let presenter = match tabs.get(id) {
                Some(&token) if active => Presenter::Window(token),
                None if main_tab == Some(id) => Presenter::Main,
                _ => continue,
            };
            let mut present = |block: &'a str| {
                // The layer's window, not either whole-tab surface, owns a lent block.
                if !loans.contains_key(block) {
                    blocks.insert(block, presenter);
                }
            };
            if let Some(block) = tab.fullscreen_zoomed_block_id() {
                present(block);
                continue;
            }
            for layer in tab.raw()["layers"].as_array().into_iter().flatten() {
                if layer["state"] == "minimized" {
                    continue;
                }
                if layer["kind"] == "tiled"
                    && let Some(block) = tab.tiled_zoomed_block_id()
                {
                    present(block);
                } else {
                    visit_leaves(&layer["layout"], &mut present);
                }
            }
        }
        if active {
            blocks.extend(loans.into_iter().map(|(block, token)| (block, Presenter::Window(token))));
        }
        blocks
    }

    /// Use the same ownership map as sizing so input cannot disagree with the presented set.
    #[cfg_attr(
        all(not(test), feature = "terminal-bench"),
        expect(dead_code, reason = "The lab shell has no pane content.")
    )]
    pub(crate) fn presents(
        &self,
        identity: &Identity,
        view: SessionView<'_>,
        main_tab: Option<&str>,
        window: Presenter,
        block: &str,
    ) -> bool {
        self.presented_blocks(identity, view, main_tab).get(block) == Some(&window)
    }

    /// Consume only the installed snapshot, not a failed or rejected reply.
    pub(super) fn on_view_admitted(&mut self, identity: &Identity, displayed: &Displayed) -> Vec<Token> {
        let view = displayed.snapshot();
        if self.availability == Availability::Suspended || !identity.matches_view(view) {
            return Vec::new();
        }
        let mut close = Vec::new();
        self.assignments.retain(|&token, a| {
            let valid = &a.identity == identity && a.scope.resolve_in(view).is_some();
            if !valid {
                close.push(token);
            }
            valid
        });
        self.availability = Availability::Active;
        close
    }

    pub(super) fn on_shown_session_changed(&mut self) -> Vec<Token> {
        std::mem::take(&mut self.assignments).into_keys().collect()
    }

    pub(super) fn on_fresh_client_accepted(&mut self) -> Vec<Token> {
        self.availability = Availability::Active;
        self.on_shown_session_changed()
    }

    pub(super) fn on_connection_lost(&mut self) -> Vec<Token> {
        self.availability = Availability::Suspended;
        Vec::new()
    }

    pub(super) fn on_same_client_resumed(&mut self) -> Vec<Token> {
        self.availability = Availability::AwaitingResumeView;
        Vec::new()
    }

    pub(super) fn on_window_closed_or_restored(&mut self, token: Token) -> Vec<Token> {
        self.assignments.remove(&token).map(|_| token).into_iter().collect()
    }
}

#[cfg_attr(
    all(not(test), feature = "terminal-bench"),
    expect(dead_code, reason = "The lab shell has no pane content.")
)]
fn visit_leaves<'v>(node: &'v Value, visit: &mut impl FnMut(&'v str)) {
    if let Some(block) = node["block_id"].as_str() {
        visit(block);
    } else if let Some(split) = node.get("split") {
        visit_leaves(&split["before"], visit);
        visit_leaves(&split["after"], visit);
    }
}

#[cfg(test)]
mod tests;
