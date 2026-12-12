use std::{collections::HashMap, time::Duration};

use futures::{FutureExt, Stream, StreamExt};
use zbus::{
    Connection, MatchRule, Message, MessageStream, Variant,
    fdo::{DBusProxy, NameOwnerChanged},
    message::{Sequence, Type},
    names::UniqueName,
    proxy::CacheProperties,
};

use super::REDUCED_MOTION;

const APPEARANCE: &str = "org.freedesktop.appearance";
const CONTRAST: &str = "contrast";
const TIMEOUT: Duration = Duration::from_secs(2);
const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.Settings";

type Settings<'a> = HashMap<&'a str, HashMap<&'a str, Variant<'a>>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Appearance {
    pub(super) reduced_motion: Option<bool>,
    pub(super) higher_contrast: Option<bool>,
}

impl Appearance {
    fn or(self, fallback: Self) -> Self {
        Self {
            reduced_motion: self.reduced_motion.or(fallback.reduced_motion),
            higher_contrast: self.higher_contrast.or(fallback.higher_contrast),
        }
    }

    fn complete(self) -> bool {
        self.reduced_motion.is_some() && self.higher_contrast.is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Update {
    pub(super) appearance: Appearance,
    // A contrast-only startup snapshot must not enable the GNOME motion fallback yet.
    pub(super) motion_ready: bool,
}

fn preference(value: &Variant<'_>) -> Option<bool> {
    value.downcast_ref::<u32>().ok().map(|n| n == 1)
}

async fn read(connection: &Connection, owner: &UniqueName<'_>) -> Option<Appearance> {
    // Use the verified unique name so a read cannot activate the portal during a handoff.
    let namespaces = [APPEARANCE].as_slice();
    let call = connection.call_method(Some(owner.as_str()), PATH, Some(INTERFACE), "ReadAll", &namespaces);
    let reply = tokio::time::timeout(TIMEOUT, call).await.ok()?.ok()?;
    if reply.header().sender() != Some(owner) {
        return None;
    }
    let body = reply.body();
    let settings = body.deserialize::<Settings<'_>>().ok()?;
    let appearance = settings.get(APPEARANCE)?;
    Some(Appearance {
        reduced_motion: appearance.get(REDUCED_MOTION).and_then(preference),
        higher_contrast: appearance.get(CONTRAST).and_then(preference),
    })
}

async fn before_handoff<T>(
    owners: &mut (impl Stream<Item = NameOwnerChanged> + Unpin),
    work: impl Future<Output = T>,
) -> Result<T, Option<NameOwnerChanged>> {
    let result = tokio::select! {
        biased;
        changed = owners.next() => return Err(changed),
        result = work => result,
    };
    // The socket reader can queue an ownership change between the two polls.
    match owners.next().now_or_never() {
        Some(changed) => Err(changed),
        None => Ok(result),
    }
}

async fn refresh(
    connection: &Connection,
    owner: &UniqueName<'_>,
    owners: &mut (impl Stream<Item = NameOwnerChanged> + Unpin),
    signal: Appearance,
    current: &mut Update,
    update: &impl Fn(Update),
) -> Result<(), Option<NameOwnerChanged>> {
    let fallback = signal.or(current.appearance);
    let first = before_handoff(owners, read(connection, owner)).await?.unwrap_or_default();
    current.appearance = first.or(fallback);
    current.motion_ready |= current.appearance.reduced_motion.is_some();
    update(*current);
    if !first.complete() {
        // Publish available fields before waiting for a backend to fill the gaps.
        let retry = before_handoff(owners, async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            read(connection, owner).await
        })
        .await?
        .unwrap_or_default();
        let resolved = Update { appearance: first.or(retry).or(fallback), motion_ready: true };
        if resolved != *current {
            *current = resolved;
            update(resolved);
        }
    }
    Ok(())
}

async fn initial_owner(bus: &DBusProxy<'_>) -> (Option<UniqueName<'static>>, Sequence) {
    let lookup = bus.inner().call_method("GetNameOwner", &DESTINATION);
    match tokio::time::timeout(TIMEOUT, lookup).await {
        Ok(Ok(reply)) => {
            (reply.body().deserialize::<UniqueName<'_>>().ok().map(|name| name.to_owned()), reply.recv_position())
        }
        Ok(Err(zbus::Error::FDO(error))) if matches!(*error, zbus::fdo::Error::NameHasNoOwner(_)) => {
            // Only startup may activate the portal. The subscribed owner stream verifies its arrival.
            let activate = bus.start_service_by_name(DESTINATION.try_into().unwrap(), 0);
            let _ = tokio::time::timeout(TIMEOUT, activate).await;
            (None, Sequence::default())
        }
        _ => (None, Sequence::default()),
    }
}

fn setting_change(message: &Message) -> Option<Appearance> {
    let body = message.body();
    let (APPEARANCE, key, value) = body.deserialize::<(&str, &str, Variant<'_>)>().ok()? else { return None };
    match key {
        REDUCED_MOTION => Some(Appearance { reduced_motion: preference(&value), ..Appearance::default() }),
        CONTRAST => Some(Appearance { higher_contrast: preference(&value), ..Appearance::default() }),
        _ => None,
    }
}

pub(super) async fn watch(update: impl Fn(Update)) {
    let Ok(Ok(connection)) = tokio::time::timeout(TIMEOUT, Connection::session()).await else {
        update(Update { motion_ready: true, ..Update::default() });
        return;
    };
    watch_connection(&connection, update).await;
}

async fn watch_connection(connection: &Connection, update: impl Fn(Update)) {
    let streams = tokio::time::timeout(TIMEOUT, async {
        let bus = DBusProxy::builder(connection).cache_properties(CacheProperties::No).build().await?;
        let owners = bus.receive_name_owner_changed_with_args(&[(0, DESTINATION)]).await?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(DESTINATION)
            .path(PATH)
            .interface(INTERFACE)
            .member("SettingChanged")
            .add_arg(APPEARANCE)
            .build()?;
        let changes = MessageStream::for_match_rule(rule, connection, None).await?.peekable();
        Ok::<_, zbus::Error>((bus, owners, changes))
    })
    .await;
    let Ok(Ok((bus, owners, changes))) = streams else {
        update(Update { motion_ready: true, ..Update::default() });
        return;
    };
    let (mut owner, initial_position) = initial_owner(&bus).await;
    let mut owners = owners.peekable();
    let mut since = Sequence::default();
    // The lookup reflects any handoff ahead of its reply. Keep signals from the
    // verified owner's tenure, including those queued before the reply arrived.
    while let Some(Some(changed)) = std::pin::Pin::new(&mut owners).peek().now_or_never() {
        let position = changed.message().recv_position();
        if position > initial_position {
            break;
        }
        since = position;
        let _ = owners.next().await;
    }
    let mut current = Update::default();
    let mut next_read = Some(Appearance::default());
    tokio::pin!(changes);
    loop {
        let changed = match (owner.as_ref(), next_read.take()) {
            (Some(name), Some(signal)) => {
                match refresh(connection, name, &mut owners, signal, &mut current, &update).await {
                    Ok(()) => continue,
                    Err(changed) => changed,
                }
            }
            (None, Some(_)) => {
                // An owner may have arrived while startup was waiting for activation.
                if let Some(changed) = owners.next().now_or_never() {
                    changed
                } else {
                    current.motion_ready = true;
                    update(current);
                    continue;
                }
            }
            (_, None) => match before_handoff(&mut owners, changes.as_mut().peek()).await {
                Err(changed) => changed,
                Ok(Some(Ok(change))) => {
                    // The same unique connection can own the name again after releasing it.
                    if owner.is_some() && change.header().sender() == owner.as_ref() && change.recv_position() > since {
                        next_read = setting_change(change);
                    }
                    let _ = changes.next().await;
                    continue;
                }
                Ok(Some(Err(_)) | None) => break,
            },
        };
        let Some(changed) = changed else { break };
        let Ok(args) = changed.args() else { continue };
        owner = args.new_owner().as_ref().map(UniqueName::to_owned);
        since = changed.message().recv_position();
        current = Update::default();
        if owner.is_some() {
            next_read = Some(Appearance::default());
        } else {
            current.motion_ready = true;
            update(current);
        }
    }
    update(Update { motion_ready: true, ..Update::default() });
}

#[cfg(test)]
mod tests;
