use std::{collections::HashMap, time::Duration};

use futures::StreamExt;
use zbus::{Connection, Proxy, Variant, fdo::DBusProxy, names::UniqueName, proxy::CacheProperties};

use super::REDUCED_MOTION;

const APPEARANCE: &str = "org.freedesktop.appearance";
const TIMEOUT: Duration = Duration::from_secs(2);
const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.Settings";

type Settings<'a> = HashMap<&'a str, HashMap<&'a str, Variant<'a>>>;

async fn read(proxy: &Proxy<'_>) -> Option<bool> {
    // ReadAll works on both versions and preserves the distinction between
    // a missing key and a desktop that explicitly has no preference.
    let namespaces = [APPEARANCE].as_slice();
    let reply = tokio::time::timeout(TIMEOUT, proxy.call_method("ReadAll", &namespaces)).await.ok()?.ok()?;
    let body = reply.body();
    let settings = body.deserialize::<Settings<'_>>().ok()?;
    settings.get(APPEARANCE)?.get(REDUCED_MOTION)?.downcast_ref::<u32>().ok().map(|n| n == 1)
}

async fn refresh(proxy: &Proxy<'_>, fallback: Option<bool>) -> Option<bool> {
    let first = read(proxy).await;
    if first.is_some() {
        return first;
    }
    // A portal can return a partial snapshot while a backend is unavailable.
    tokio::time::sleep(Duration::from_millis(100)).await;
    read(proxy).await.or(fallback)
}

async fn proxy(connection: &Connection) -> zbus::Result<Proxy<'static>> {
    zbus::proxy::Builder::new(connection)
        .destination(DESTINATION)
        .path(PATH)
        .interface(INTERFACE)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

async fn owner(proxy: &Proxy<'_>) -> Option<UniqueName<'static>> {
    let lookup = async {
        let bus = DBusProxy::new(proxy.connection()).await.ok()?;
        bus.get_name_owner(proxy.destination().clone()).await.ok().map(Into::into)
    };
    tokio::time::timeout(TIMEOUT, lookup).await.ok().flatten()
}

pub(super) async fn watch(update: impl Fn(Option<bool>)) {
    let Ok(Ok(proxy)) = tokio::time::timeout(TIMEOUT, async { proxy(&Connection::session().await?).await }).await
    else {
        update(None);
        return;
    };
    watch_proxy(proxy, update).await;
}

async fn watch_proxy(proxy: Proxy<'_>, update: impl Fn(Option<bool>)) {
    if let Ok(Ok((mut owners, mut changes))) = tokio::time::timeout(TIMEOUT, async {
        let owners = proxy.receive_owner_changed().await?;
        let changes = proxy.receive_signal_with_args("SettingChanged", &[(0, APPEARANCE)]).await?;
        Ok::<_, zbus::Error>((owners, changes))
    })
    .await
    {
        let mut current_owner = owner(&proxy).await;
        let mut current = refresh(&proxy, None).await;
        update(current);
        loop {
            tokio::select! {
                change = changes.next() => {
                    let Some(change) = change else { break };
                    let body = change.body();
                    if let Ok((_, REDUCED_MOTION, value)) = body.deserialize::<(&str, &str, Variant<'_>)>() {
                        // The streams can deliver a queued signal after a handoff.
                        let live_owner = owner(&proxy).await;
                        if live_owner.is_none() || change.header().sender() != live_owner.as_ref() {
                            continue;
                        }
                        if live_owner != current_owner {
                            current_owner = live_owner;
                            current = None;
                        }
                        // Prefer a fresh snapshot over a queued signal, but don't
                        // lose a valid signal if the backend cannot answer ReadAll.
                        let signaled = value.downcast_ref::<u32>().ok().map(|n| n == 1);
                        current = refresh(&proxy, signaled.or(current)).await;
                        update(current);
                    }
                }
                changed = owners.next() => {
                    if changed.is_none() {
                        break;
                    }
                    let live_owner = owner(&proxy).await;
                    if live_owner != current_owner {
                        current_owner = live_owner;
                        current = if current_owner.is_some() { refresh(&proxy, None).await } else { None };
                        update(current);
                    }
                }
            }
        }
        update(None);
    } else {
        update(refresh(&proxy, None).await);
    }
}

#[cfg(test)]
mod tests;
