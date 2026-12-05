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
enum SizingPane<'v> {
    Active(SessionView<'v>),
    Presented(SessionView<'v>, Option<Block<'v>>),
}

impl<'v> SizingPane<'v> {
    fn view(self) -> SessionView<'v> {
        match self {
            Self::Active(view) | Self::Presented(view, _) => view,
        }
    }

    fn terminal(self, id: &str) -> Option<Block<'v>> {
        let matches = |b: &Block<'_>| b.id() == Some(id) && !id.is_empty() && is_terminal(b.raw());
        match self {
            Self::Active(view) => view.active_window()?.blocks().find(matches),
            Self::Presented(_, pane) => pane.filter(matches),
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
        self.observe(client, view, None);
    }

    /// Observe the view with the union of block IDs the client presents across all its windows.
    pub fn observe_presented(&mut self, client: Option<&str>, view: SessionView<'_>, presented: &HashSet<&str>) {
        self.observe(client, view, Some(presented));
    }

    fn observe(&mut self, client: Option<&str>, view: SessionView<'_>, presented: Option<&HashSet<&str>>) {
        let blocks: HashMap<_, _> = view.blocks().filter_map(|b| Some((b.id()?, b.owner()))).collect();
        let entering = self.first_takes.is_none();
        let first_takes = self.first_takes.get_or_insert_with(HashSet::new);
        first_takes.retain(|id| blocks.contains_key(id.as_str()));
        // A pane that arrives already presented can belong to the client that restored it.
        let sized = &self.sized;
        first_takes.extend(
            view.windows()
                .filter(|tab| entering || presented.is_some() || tab.id() != view.active_window_id())
                .flat_map(|tab| tab.blocks())
                .filter(|b| is_terminal(b.raw()))
                .filter_map(|b| b.id())
                .filter(|id| entering || !presented.is_some_and(|panes| panes.contains(*id)))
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

    /// Moving a pane between this client's windows is not a first encounter.
    /// A vacant pane can still be taken explicitly.
    pub fn keep_peer_on_first_size(&mut self, block: &str) {
        self.first_takes.get_or_insert_with(HashSet::new).remove(block);
    }

    /// A newly unowned pane can need another size request even if its grid hasn't changed.
    pub fn needs_claim(&self, client: Option<&str>, view: SessionView<'_>, block: &str) -> bool {
        client.is_some_and(|client| self.can_take(client, SizingPane::Active(view), block).is_some())
    }

    /// Check if a block can be taken. Pass the block resolved from the admitted
    /// view if presented, or `None` if it isn't presented.
    pub fn needs_claim_presented(
        &self,
        client: Option<&str>,
        view: SessionView<'_>,
        pane: Option<Block<'_>>,
        block: &str,
    ) -> bool {
        client.is_some_and(|client| self.can_take(client, SizingPane::Presented(view, pane), block).is_some())
    }

    fn can_take<'v>(&self, client: &str, pane: SizingPane<'v>, id: &str) -> Option<Block<'v>> {
        let block = pane.terminal(id)?;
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
        self.resize_in(ctl, connection, SizingPane::Active(view), session, block, args)
    }

    /// Send a pane's size as in [`Self::resize`]. Only consider taking ownership
    /// if the caller supplies the presented block from the admitted view.
    #[allow(clippy::too_many_arguments)]
    pub fn resize_presented(
        &mut self,
        ctl: &Control,
        connection: u64,
        view: SessionView<'_>,
        pane: Option<Block<'_>>,
        session: &str,
        block: &str,
        args: Value,
    ) -> Option<impl Future<Output = Option<Value>> + Send + use<>> {
        self.resize_in(ctl, connection, SizingPane::Presented(view, pane), session, block, args)
    }

    fn resize_in(
        &mut self,
        ctl: &Control,
        connection: u64,
        scope: SizingPane<'_>,
        session: &str,
        block: &str,
        args: Value,
    ) -> Option<impl Future<Output = Option<Value>> + Send + use<>> {
        let take = ctl.client_on_connection(connection).and_then(|client| {
            let pane = self.can_take(&client, scope, block).filter(|_| scope.view().supersedes(session, 0))?;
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
