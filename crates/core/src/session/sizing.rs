use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    sync::{Arc, Mutex},
};

use serde_json::{Value, json};

use crate::{
    control::{self, Control},
    view::{Block, SessionView},
};

use super::is_terminal;

type TakesByClient = HashMap<String, HashMap<String, Arc<()>>>;

#[derive(Clone, Copy)]
struct SizingView<'v, 'p> {
    view: SessionView<'v>,
    // None uses the active tab directly so single-window callers don't build a set per pane.
    presented: Option<&'p HashSet<&'p str>>,
}

impl<'v> SizingView<'v, '_> {
    fn active(view: SessionView<'v>) -> Self {
        Self { view, presented: None }
    }

    fn terminal(self, id: &str) -> Option<Block<'v>> {
        let matches = |b: &Block<'_>| b.id() == Some(id) && !id.is_empty() && is_terminal(b.raw());
        match self.presented {
            Some(panes) if panes.contains(id) => self.view.blocks().find(matches),
            Some(_) => None,
            None => self.view.active_window()?.blocks().find(matches),
        }
    }
}

/// Ownership follows actual size requests, not the view returned by attach.
#[derive(Default)]
pub struct PaneSizing {
    // Only panes present on entry or seen hidden can take over from a peer on first size.
    first_takes: Option<HashSet<String>>,
    // For sized panes, remember whether we tried to take them while unowned.
    sized: HashMap<String, bool>,
    // Only the client that sent an unanswered take must not replay it.
    unconfirmed: Arc<Mutex<TakesByClient>>,
}

impl PaneSizing {
    pub fn new_attachment(&mut self) {
        self.first_takes = None;
        self.sized.clear();
    }

    pub fn observe_view(&mut self, client: Option<&str>, view: SessionView<'_>) {
        self.observe(client, SizingView::active(view));
    }

    /// Observe the view with the union of block IDs the client presents across all its windows.
    pub fn observe_presented(&mut self, client: Option<&str>, view: SessionView<'_>, presented: &HashSet<&str>) {
        self.observe(client, SizingView { view, presented: Some(presented) });
    }

    fn observe(&mut self, client: Option<&str>, scope: SizingView<'_, '_>) {
        let view = scope.view;
        let blocks: HashMap<_, _> = view.blocks().filter_map(|b| Some((b.id()?, b.owner()))).collect();
        let entering = self.first_takes.is_none();
        let first_takes = self.first_takes.get_or_insert_with(HashSet::new);
        first_takes.retain(|id| blocks.contains_key(id.as_str()));
        // A pane that arrives already presented can belong to the client that restored it.
        let sized = &self.sized;
        first_takes.extend(
            view.windows()
                .filter(|tab| entering || scope.presented.is_some() || tab.id() != view.active_window_id())
                .flat_map(|tab| tab.blocks())
                .filter(|b| is_terminal(b.raw()))
                .filter_map(|b| b.id())
                .filter(|id| entering || !scope.presented.is_some_and(|panes| panes.contains(*id)))
                .filter(|id| !sized.contains_key(*id))
                .map(str::to_owned),
        );
        if let Some(client) = client {
            self.unconfirmed.lock().unwrap().retain(|id, panes| {
                if id == client {
                    panes.retain(|pane, _| blocks.get(pane.as_str()) != Some(&Some(client)));
                }
                !panes.is_empty()
            });
        }
        // Undo Close restores the same ID and can restore a peer's ownership.
        // A previously sized pane is not a first size just because it was closed.
        for (id, tried_unowned) in &mut self.sized {
            if blocks.get(id.as_str()).is_none_or(|owner| owner.is_some()) {
                *tried_unowned = false;
            }
        }
    }

    /// A newly unowned pane can need another size request even if its grid hasn't changed.
    pub fn needs_claim(&self, client: Option<&str>, view: SessionView<'_>, block: &str) -> bool {
        client.is_some_and(|client| self.can_take(client, SizingView::active(view), block).is_some())
    }

    /// Check if a block can be taken, using the presented block IDs for this view.
    pub fn needs_claim_presented(
        &self,
        client: Option<&str>,
        view: SessionView<'_>,
        presented: &HashSet<&str>,
        block: &str,
    ) -> bool {
        let scope = SizingView { view, presented: Some(presented) };
        client.is_some_and(|client| self.can_take(client, scope, block).is_some())
    }

    fn can_take<'v>(&self, client: &str, scope: SizingView<'v, '_>, id: &str) -> Option<Block<'v>> {
        let block = scope.terminal(id)?;
        let eligible = if block.raw()["owner"].is_null() {
            self.sized.get(id).is_none_or(|tried| !tried)
        } else {
            !self.sized.contains_key(id) && self.first_takes.as_ref().is_none_or(|panes| panes.contains(id))
        };
        (block.owner() != Some(client)
            && eligible
            && !self.unconfirmed.lock().unwrap().get(client).is_some_and(|panes| panes.contains_key(id)))
        .then_some(block)
    }

    /// Send just this pane's take and size on the same connection. Rex stores
    /// sizes by client even if the resize reaches it before the take applies.
    /// If the take is not confirmed, return a fresh view when available.
    pub fn resize(
        &mut self,
        ctl: &Control,
        connection: u64,
        view: SessionView<'_>,
        session: &str,
        block: &str,
        args: Value,
    ) -> Option<impl Future<Output = Option<Value>> + Send + use<>> {
        self.resize_in(ctl, connection, SizingView::active(view), session, block, args)
    }

    /// Send a pane's size as in [`Self::resize`], only taking ownership if the
    /// block is among the presented IDs for this view. The caller chooses which sizes to send.
    #[allow(clippy::too_many_arguments)]
    pub fn resize_presented(
        &mut self,
        ctl: &Control,
        connection: u64,
        view: SessionView<'_>,
        presented: &HashSet<&str>,
        session: &str,
        block: &str,
        args: Value,
    ) -> Option<impl Future<Output = Option<Value>> + Send + use<>> {
        self.resize_in(ctl, connection, SizingView { view, presented: Some(presented) }, session, block, args)
    }

    fn resize_in(
        &mut self,
        ctl: &Control,
        connection: u64,
        scope: SizingView<'_, '_>,
        session: &str,
        block: &str,
        args: Value,
    ) -> Option<impl Future<Output = Option<Value>> + Send + use<>> {
        let take = ctl.client_on_connection(connection).and_then(|client| {
            let pane = self.can_take(&client, scope, block).filter(|_| scope.view.supersedes(session, 0))?;
            Some((client, pane))
        });
        let tried_unowned = self.sized.entry(block.to_owned()).or_default();
        let reply = take.map(|(client, pane)| {
            *tried_unowned |= pane.raw()["owner"].is_null();
            let marker = Arc::new(());
            self.unconfirmed
                .lock()
                .unwrap()
                .entry(client.clone())
                .or_default()
                .insert(block.to_owned(), marker.clone());
            let reply = ctl.request_on_connection(
                connection,
                "session.own_block",
                json!({"session_id": session, "block_ids": [block], "mode": "take"}),
            );
            (client, marker, reply)
        });
        ctl.send_on_connection(
            connection,
            "block.method",
            json!({"session_id": session, "block_id": block, "method": "resize", "args": args}),
        );
        reply.map(|(client, marker, reply)| {
            let (ctl, session, block) = (ctl.clone(), session.to_owned(), block.to_owned());
            let unconfirmed = self.unconfirmed.clone();
            async move {
                let result = reply.await;
                if !result.as_ref().is_err_and(control::is_outcome_unknown)
                    && let Entry::Occupied(mut entry) = unconfirmed.lock().unwrap().entry(client)
                {
                    let panes = entry.get_mut();
                    // A view may have settled this take and allowed a newer one.
                    if panes.get(&block).is_some_and(|pending| Arc::ptr_eq(pending, &marker)) {
                        panes.remove(&block);
                    }
                    if panes.is_empty() {
                        entry.remove();
                    }
                }
                if result.is_err() {
                    return ctl
                        .call_on_connection(connection, "session.view", json!({"session_id": session}))
                        .await
                        .ok();
                }
                None
            }
        })
    }
}
