//! Local window assignments; the server's admitted view still owns the layout.

use std::collections::{BTreeMap, HashMap, HashSet};

use rex_core::{
    focus_direction::RecentPanes,
    server::canonical_address,
    view::{SessionView, first_leaf},
};
use serde_json::Value;

use super::displayed::Displayed;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Scope {
    Tab(String),
    Layer { tab: String, layer: String },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResolvedScope<'v> {
    Tab(&'v str),
    Layer { tab: &'v str, layer: &'v str, layout: &'v Value },
}

impl Scope {
    pub(crate) fn resolve_in<'v>(&self, view: SessionView<'v>) -> Option<ResolvedScope<'v>> {
        match self {
            Self::Tab(tab) => Some(ResolvedScope::Tab(view.window(tab)?.id()?)),
            Self::Layer { tab, layer } => {
                let window = view.window(tab)?;
                let layer = window.raw()["layers"].as_array()?.iter().find(|candidate| {
                    candidate["layer_id"] == *layer
                        && candidate["kind"] == "floating"
                        && candidate["state"] != "minimized"
                })?;
                let layout = &layer["layout"];
                first_leaf(layout)?;
                if window.fullscreen_zoomed_block_id().is_some_and(|block| layer_contains(layout, block))
                    || (layout["block_id"].is_string() && !layout["split"].is_null())
                {
                    return None;
                }
                Some(ResolvedScope::Layer { tab: window.id()?, layer: layer["layer_id"].as_str()?, layout })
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

    pub(super) fn matches_view(&self, view: SessionView<'_>) -> bool {
        view.session_id().is_none_or(|id| id == self.session)
            && matches!(view.raw().get("windows"), Some(Value::Array(_) | Value::Null))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Token(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Presenter {
    Main,
    Window(Token),
}

struct Assignment {
    scope: Scope,
    identity: Identity,
    recent: RecentPanes,
}

impl Assignment {
    fn note_focus(&mut self, view: SessionView<'_>) {
        let Some(scope) = self.scope.resolve_in(view) else { return };
        let (tab, layer) = match scope {
            ResolvedScope::Tab(tab) => (tab, None),
            ResolvedScope::Layer { tab, layout, .. } => (tab, Some(layout)),
        };
        if let Some(block) = view.window(tab).and_then(|window| window.focused_block_id())
            && layer.is_none_or(|layout| layer_contains(layout, block))
        {
            self.recent.note(block);
        }
    }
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
        let mut assignment = Assignment { scope, identity, recent: RecentPanes::default() };
        assignment.note_focus(view);
        self.assignments.insert(token, assignment);
        Some((token, window))
    }

    pub(super) fn recent_panes(&self, token: Token) -> Vec<&str> {
        self.assignments.get(&token).map_or_else(Vec::new, |a| a.recent.ids())
    }

    pub(super) fn is_active(&self) -> bool {
        self.availability == Availability::Active
    }

    pub(crate) fn scope(&self, token: Token) -> Option<&Scope> {
        self.assignments.get(&token).map(|assignment| &assignment.scope)
    }

    pub(crate) fn assigned(&self, identity: &Identity, scope: &Scope) -> Option<Token> {
        self.assignments.iter().find_map(|(&token, a)| (&a.identity == identity && &a.scope == scope).then_some(token))
    }

    pub(super) fn has_assignments(&self) -> bool {
        !self.assignments.is_empty()
    }

    pub(super) fn tab_window(&self, identity: &Identity) -> Option<Token> {
        self.assignments.iter().find_map(|(&token, assignment)| {
            (&assignment.identity == identity && matches!(assignment.scope, Scope::Tab(_))).then_some(token)
        })
    }

    pub(super) fn has_pane_windows(&self) -> bool {
        self.assignments.values().any(|a| matches!(a.scope, Scope::Layer { .. }))
    }

    pub(super) fn pane_windows<'v>(
        &self,
        identity: &Identity,
        view: SessionView<'v>,
    ) -> impl Iterator<Item = (Token, &'v str, &'v str, &'v Value)> {
        self.in_view(identity, view).filter_map(move |(token, scope)| match scope {
            ResolvedScope::Layer { tab, layer, layout } if identity.matches_view(view) => {
                Some((token, tab, layer, layout))
            }
            _ => None,
        })
    }

    pub(super) fn pane_window_for(&self, identity: &Identity, view: SessionView<'_>, block: &str) -> Option<Token> {
        self.pane_windows(identity, view)
            .find_map(|(token, _, _, layout)| layer_contains(layout, block).then_some(token))
    }

    pub(super) fn pane_loan(
        &self,
        identity: &Identity,
        view: SessionView<'_>,
        tab: &str,
        block: &str,
    ) -> Result<Scope, &'static str> {
        let window = view.window(tab).ok_or("This tab is no longer open.")?;
        if self.assigned(identity, &Scope::Tab(tab.into())).is_some() {
            return Err("Restore the tab first");
        }
        let layer = window.raw()["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|layer| layer["kind"] == "floating" && layer_contains(&layer["layout"], block))
            .ok_or("Float the pane first")?;
        if layer["state"] == "minimized" {
            return Err("Restore the float first");
        }
        let layer = layer["layer_id"].as_str().ok_or("This float is no longer open.")?;
        let scope = Scope::Layer { tab: tab.into(), layer: layer.into() };
        scope.resolve_in(view).ok_or("Unzoom the pane first")?;
        Ok(scope)
    }

    pub(super) fn keeps_main_tab(&self) -> bool {
        self.has_assignments()
    }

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
    pub(crate) fn lent_layers<'v>(&self, identity: &Identity, view: SessionView<'v>, tab: &str) -> HashSet<&'v str> {
        self.lent_layer_windows(identity, view, tab).map(|(layer, _, _)| layer).collect()
    }

    pub(super) fn lent_layer_windows<'v>(
        &self,
        identity: &Identity,
        view: SessionView<'v>,
        tab: &str,
    ) -> impl Iterator<Item = (&'v str, &'v Value, Token)> {
        self.pane_windows(identity, view)
            .filter_map(move |(token, owner, layer, layout)| (owner == tab).then_some((layer, layout, token)))
    }

    /// Ownership observation includes hidden panes in these scopes. Showing a
    /// peer's restored pane after a zoom or minimize is not a new attachment.
    pub(super) fn sizing_scope<'a>(
        &self,
        identity: &Identity,
        view: SessionView<'a>,
        main_tab: Option<&str>,
    ) -> HashSet<&'a str> {
        if !identity.matches_view(view) {
            return HashSet::new();
        }
        let mut tabs: HashSet<_> = main_tab.into_iter().collect();
        let mut blocks = HashSet::new();
        for (_, scope) in self.in_view(identity, view) {
            match scope {
                ResolvedScope::Tab(tab) => {
                    tabs.insert(tab);
                }
                ResolvedScope::Layer { layout, .. } => visit_leaves(layout, &mut |block| {
                    blocks.insert(block);
                }),
            }
        }
        blocks.extend(
            view.windows()
                .filter(|w| w.id().is_some_and(|id| tabs.contains(id)))
                .flat_map(|w| w.blocks().filter_map(|b| b.id())),
        );
        blocks
    }

    pub(crate) fn presented_blocks<'a>(
        &self,
        identity: &Identity,
        view: SessionView<'a>,
        main_tab: Option<&str>,
    ) -> HashMap<&'a str, Presenter> {
        self.blocks_by_surface(identity, view, main_tab, true)
    }

    pub(super) fn directional_blocks<'a>(
        &self,
        identity: &Identity,
        view: SessionView<'a>,
        main_tab: Option<&str>,
    ) -> HashMap<&'a str, Presenter> {
        self.blocks_by_surface(identity, view, main_tab, false)
    }

    fn blocks_by_surface<'a>(
        &self,
        identity: &Identity,
        view: SessionView<'a>,
        main_tab: Option<&str>,
        honor_zoom: bool,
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
                ResolvedScope::Tab(tab) => {
                    tabs.insert(tab, token);
                }
                ResolvedScope::Layer { layout, .. } => visit_leaves(layout, &mut |block| {
                    loans.insert(block, token);
                }),
            }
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
            if honor_zoom && let Some(block) = tab.fullscreen_zoomed_block_id() {
                present(block);
                continue;
            }
            for layer in tab.raw()["layers"].as_array().into_iter().flatten() {
                if layer["state"] == "minimized" {
                    continue;
                }
                if honor_zoom
                    && layer["kind"] == "tiled"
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
    pub(super) fn on_view_admitted(
        &mut self,
        identity: &Identity,
        displayed: &Displayed,
        mut before_retire: impl FnMut(Token),
    ) -> Vec<Token> {
        let view = displayed.snapshot();
        if self.availability == Availability::Suspended || !identity.matches_view(view) {
            return Vec::new();
        }
        let mut close = Vec::new();
        self.assignments.retain(|&token, a| {
            let valid = &a.identity == identity && a.scope.resolve_in(view).is_some();
            if !valid {
                before_retire(token);
                close.push(token);
            } else {
                a.note_focus(view);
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

pub(super) fn layer_contains(node: &Value, block: &str) -> bool {
    if let Some(leaf) = node["block_id"].as_str() {
        leaf == block
    } else {
        node.get("split")
            .is_some_and(|split| layer_contains(&split["before"], block) || layer_contains(&split["after"], block))
    }
}

pub(super) fn visit_leaves<'v>(node: &'v Value, visit: &mut impl FnMut(&'v str)) {
    if let Some(block) = node["block_id"].as_str() {
        visit(block);
    } else if let Some(split) = node.get("split") {
        visit_leaves(&split["before"], visit);
        visit_leaves(&split["after"], visit);
    }
}

#[cfg(test)]
mod tests;
