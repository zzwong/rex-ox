//! A profile shares the disk record; only this process knows which windows
//! are still waiting for its write.

use std::collections::{HashMap, hash_map::Entry};

use gpui_kit::{App, AsyncApp, Context, EntityId, Global, WindowHandle};

use super::Workspace;
use crate::settings::Settings;

#[derive(Default)]
pub(super) struct PlainHttpNotices(HashMap<String, Notice>);

impl Global for PlainHttpNotices {}

struct Waiter {
    window: WindowHandle<Workspace>,
    root: EntityId,
    message: String,
}

enum Notice {
    Waiting(Vec<Waiter>),
    Done,
    // The profile still holds our own entry because releasing it failed.
    Undelivered,
}

impl PlainHttpNotices {
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn request(ws: &mut Workspace, key: String, message: String, cx: &mut Context<Workspace>) {
        let Some(window) = ws.surface.window_handle.downcast::<Workspace>() else { return };
        let root = cx.entity_id();
        match cx.default_global::<Self>().0.entry(key.clone()) {
            Entry::Occupied(mut entry) => match entry.get_mut() {
                Notice::Waiting(waiters) => {
                    if !waiters.iter().any(|waiting| waiting.root == root) {
                        waiters.push(Waiter { window, root, message });
                    }
                }
                Notice::Done => {}
                Notice::Undelivered => {
                    entry.insert(Notice::Done);
                    ws.present_plain_http_notice(message);
                    cx.notify();
                }
            },
            Entry::Vacant(entry) => {
                entry.insert(Notice::Waiting(vec![Waiter { window, root, message }]));
                cx.spawn(async move |_, cx| Self::record_and_deliver(key, cx).await).detach();
            }
        }
    }

    async fn record_and_deliver(key: String, cx: &mut AsyncApp) {
        loop {
            let address = key.clone();
            let result = cx.background_executor().spawn(async move { record(address) }).await;
            let release = cx.update(|cx| {
                let Some(Notice::Waiting(waiters)) = cx.global_mut::<Self>().0.remove(&key) else { return false };
                // A peer's entry may still be provisional. Only cache our own delivery.
                if matches!(result, Ok(false)) {
                    return false;
                }
                if deliver(waiters, cx) {
                    cx.global_mut::<Self>().0.insert(key.clone(), Notice::Done);
                    return false;
                }
                // Only a successful insertion belongs to us. Never erase an entry
                // found under the lock or one written after our failed attempt.
                if result.is_err() {
                    return false;
                }
                cx.global_mut::<Self>().0.insert(key.clone(), Notice::Waiting(Vec::new()));
                true
            });
            if !release {
                return;
            }

            let address = key.clone();
            let released = cx
                .background_executor()
                .spawn(async move {
                    Settings::update_committed(|s| s.plain_http_notices.retain(|entry| entry != &address))
                        .inspect_err(|err| eprintln!("rex-gui: could not release a plain HTTP notice: {err}"))
                        .is_ok()
                })
                .await;
            // Attachments during cleanup must participate in the next locked
            // decision, even if they loaded the provisional record from disk.
            let retry = cx.update(|cx| {
                let Some(Notice::Waiting(waiters)) = cx.global_mut::<Self>().0.remove(&key) else { return false };
                if !released {
                    let state = if deliver(waiters, cx) { Notice::Done } else { Notice::Undelivered };
                    cx.global_mut::<Self>().0.insert(key.clone(), state);
                    return false;
                }
                if waiters.is_empty() {
                    return false;
                }
                cx.global_mut::<Self>().0.insert(key.clone(), Notice::Waiting(waiters));
                true
            });
            if !retry {
                return;
            }
        }
    }
}

fn record(key: String) -> std::io::Result<bool> {
    let mut inserted = false;
    Settings::update_committed(|settings| {
        if !settings.plain_http_notices.contains(&key) {
            settings.plain_http_notices.push(key);
            inserted = true;
        }
    })
    .inspect_err(|err| eprintln!("rex-gui: could not record a plain HTTP notice: {err}"))?;
    Ok(inserted)
}

fn deliver(waiters: Vec<Waiter>, cx: &mut App) -> bool {
    waiters.into_iter().any(|waiter| {
        waiter
            .window
            .update(cx, |ws, _, cx| {
                // A successful host switch replaces the root without closing its window.
                if cx.entity_id() != waiter.root {
                    return false;
                }
                ws.present_plain_http_notice(waiter.message);
                cx.notify();
                true
            })
            .unwrap_or(false)
    })
}
