use std::{collections::HashMap, pin::Pin, time::Duration};

use futures::{FutureExt, StreamExt, stream::Peekable};
use zbus::{
    Connection, MatchRule, Message, MessageStream, Variant,
    fdo::{DBusProxy, NameOwnerChanged, NameOwnerChangedStream},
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

async fn read(connection: &Connection, owner: Option<&UniqueName<'_>>) -> Option<Appearance> {
    // Only the startup read without subscriptions uses the well-known name.
    // Live reads stay pinned to the verified owner, even during a handoff.
    let destination = owner.map_or(DESTINATION, UniqueName::as_str);
    let namespaces = [APPEARANCE].as_slice();
    let call = connection.call_method(Some(destination), PATH, Some(INTERFACE), "ReadAll", &namespaces);
    let reply = tokio::time::timeout(TIMEOUT, call).await.ok()?.ok()?;
    if owner.is_some() && reply.header().sender() != owner {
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

struct Signals {
    owners: Peekable<NameOwnerChangedStream>,
    changes: Peekable<MessageStream>,
}

impl Signals {
    async fn next_change(&mut self) -> Result<Message, Option<NameOwnerChanged>> {
        // Leave the setting queued if the owner stream invalidates our current tenure.
        tokio::select! {
            biased;
            changed = self.owners.next() => return Err(changed),
            _ = Pin::new(&mut self.changes).peek() => {},
        }
        // The socket reader can queue an ownership change between the two polls.
        if let Some(changed) = self.owners.next().now_or_never() {
            return Err(changed);
        }
        self.changes.next().await.and_then(Result::ok).ok_or(None)
    }
}

async fn refresh(
    connection: &Connection,
    owner: &UniqueName<'_>,
    since: Sequence,
    signals: &mut Signals,
    signal: Appearance,
    current: &mut Update,
    update: &impl Fn(Update),
) -> Result<bool, Option<NameOwnerChanged>> {
    let fallback = signal.or(current.appearance);
    let mut rescan = false;
    let mut newer = Appearance::default();
    let mut first = Appearance::default();
    for retry in [false, true] {
        let work = async {
            if retry {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            read(connection, Some(owner)).await.unwrap_or_default()
        };
        tokio::pin!(work);
        let mut apply_signal = |change: Message| {
            if let Some(signal) = setting_change(&change, owner, since) {
                if signal == Appearance::default() {
                    // The signal names a setting but cannot tell us its new value.
                    rescan = true;
                    return;
                }
                // Even a repeat of the visible value protects this field from an older reply.
                newer = signal.or(newer);
                let appearance = signal.or(current.appearance);
                let motion_ready = current.motion_ready || appearance.reduced_motion.is_some();
                let resolved = Update { appearance, motion_ready };
                if resolved != *current {
                    *current = resolved;
                    update(resolved);
                }
            }
        };
        let snapshot = loop {
            tokio::select! {
                biased;
                snapshot = &mut work => break snapshot,
                change = signals.next_change() => apply_signal(change?),
            }
        };
        // The socket reader can queue ownership and setting changes before waking the reply.
        while let Some(change) = signals.next_change().now_or_never() {
            apply_signal(change?);
        }

        // A retry fills gaps in the first snapshot. Neither read supersedes a signal
        // received while this refresh was pending, including during the first read.
        let appearance = newer.or(first).or(snapshot).or(fallback);
        let motion_ready = current.motion_ready || appearance.reduced_motion.is_some() || retry;
        let resolved = Update { appearance, motion_ready };
        if resolved != *current || (!retry && newer == Appearance::default()) {
            *current = resolved;
            update(resolved);
        }
        if retry || snapshot.complete() {
            break;
        }
        first = snapshot;
    }
    Ok(rescan)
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

fn setting_change(message: &Message, owner: &UniqueName<'_>, since: Sequence) -> Option<Appearance> {
    // The same unique connection can own the name again after releasing it.
    if message.header().sender() != Some(owner) || message.recv_position() <= since {
        return None;
    }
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
        let appearance = read(connection, None).await.unwrap_or_default();
        update(Update { appearance, motion_ready: true });
        return;
    };
    let (mut owner, initial_position) = initial_owner(&bus).await;
    let mut signals = Signals { owners: owners.peekable(), changes };
    let mut since = Sequence::default();
    // The lookup reflects any handoff ahead of its reply. Keep signals from the
    // verified owner's tenure, including those queued before the reply arrived.
    while let Some(Some(changed)) = Pin::new(&mut signals.owners).peek().now_or_never() {
        let position = changed.message().recv_position();
        if position > initial_position {
            break;
        }
        since = position;
        let _ = signals.owners.next().await;
    }
    let mut current = Update::default();
    let mut next_read = Some(Appearance::default());
    loop {
        let changed = match (owner.as_ref(), next_read.take()) {
            (Some(name), Some(signal)) => {
                match refresh(connection, name, since, &mut signals, signal, &mut current, &update).await {
                    Ok(rescan) => {
                        next_read = rescan.then(Appearance::default);
                        continue;
                    }
                    Err(changed) => changed,
                }
            }
            (None, Some(_)) => {
                // An owner may have arrived while startup was waiting for activation.
                if let Some(changed) = signals.owners.next().now_or_never() {
                    changed
                } else {
                    current.motion_ready = true;
                    update(current);
                    continue;
                }
            }
            (_, None) => match signals.next_change().await {
                Err(changed) => changed,
                Ok(change) => {
                    next_read = owner.as_ref().and_then(|name| setting_change(&change, name, since));
                    continue;
                }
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
