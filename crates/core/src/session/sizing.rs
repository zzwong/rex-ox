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

/// Ownership follows actual size requests, not the view returned by attach.
#[derive(Default)]
pub struct PaneSizing {
    // Only panes present on entry or seen in a hidden tab can take over from a peer on first size.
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
        let blocks: HashMap<_, _> = view.blocks().filter_map(|b| Some((b.id()?, b.owner()))).collect();
        let entering = self.first_takes.is_none();
        let first_takes = self.first_takes.get_or_insert_with(HashSet::new);
        first_takes.retain(|id| blocks.contains_key(id.as_str()));
        // A pane arriving in the shown tab can already belong to the client that restored it.
        let sized = &self.sized;
        first_takes.extend(
            view.windows()
                .filter(|tab| entering || tab.id() != view.active_window_id())
                .flat_map(|tab| tab.blocks())
                .filter(|b| is_terminal(b.raw()))
                .filter_map(|b| b.id())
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
        client.is_some_and(|client| self.can_take(client, view, block).is_some())
    }

    fn can_take<'v>(&self, client: &str, view: SessionView<'v>, id: &str) -> Option<Block<'v>> {
        let block =
            view.active_window()?.blocks().find(|b| b.id() == Some(id) && !id.is_empty() && is_terminal(b.raw()))?;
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
        let take = ctl.client_on_connection(connection).and_then(|client| {
            let pane = self.can_take(&client, view, block).filter(|_| view.supersedes(session, 0))?;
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
