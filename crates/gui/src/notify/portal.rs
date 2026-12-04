//! Notification portal delivery and live actions.

use std::collections::{HashMap, VecDeque};

use futures::StreamExt;
use zbus::{Connection, Message, Proxy, Variant, fdo, names::UniqueName, proxy::SignalStream};

use super::{
    DBUS_TIMEOUT, MAX_PENDING_ACTIONS, NotificationActivation, NotificationRequest, NotificationTarget, Urgency,
};

pub(super) const DEST: &str = "org.freedesktop.portal.Desktop";
pub(super) const PATH: &str = "/org/freedesktop/portal/desktop";
pub(super) const IFACE: &str = "org.freedesktop.portal.Notification";
const FOCUS: &str = "focus";

pub(super) struct Portal {
    proxy: Proxy<'static>,
    signals: Option<SignalStream<'static>>,
    register_sent_to: Option<UniqueName<'static>>,
    pending: VecDeque<(String, UniqueName<'static>, NotificationTarget)>,
}

impl Portal {
    pub(super) async fn new(connection: &Connection) -> zbus::Result<Self> {
        let proxy = zbus::proxy::Builder::new(connection)
            .destination(DEST)
            .path(PATH)
            .interface(IFACE)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await?;
        Ok(Self { proxy, signals: None, register_sent_to: None, pending: VecDeque::new() })
    }

    pub(super) fn listening(&self) -> bool {
        self.signals.is_some()
    }

    pub(super) async fn next_signal(&mut self) -> Option<Message> {
        self.signals.as_mut()?.next().await
    }

    async fn owner(&self) -> Option<UniqueName<'static>> {
        let owner = async {
            let bus = fdo::DBusProxy::new(self.proxy.connection()).await.ok()?;
            bus.get_name_owner(DEST.try_into().ok()?).await.ok().map(Into::into)
        };
        tokio::time::timeout(DBUS_TIMEOUT, owner).await.ok()?
    }

    async fn register_host(&mut self) {
        if self.register_sent_to.is_some() && self.owner().await == self.register_sent_to {
            return;
        }
        // The portal uses the caller's desktop identity. A native app launched
        // outside a desktop app scope has to register before using the portal.
        let args = (crate::DESKTOP_APP_ID, HashMap::<&str, Variant<'_>>::new());
        let conn = self.proxy.connection();
        let call = conn.call_method(Some(DEST), PATH, Some("org.freedesktop.host.portal.Registry"), "Register", &args);
        let _ = tokio::time::timeout(DBUS_TIMEOUT, call).await;
        // A portal that refuses Register, because it predates the Registry interface or has
        // already identified this process, refuses it again on every later call. Ask each
        // portal instance once, and again only after another process takes over the name.
        self.register_sent_to = self.owner().await;
    }

    /// Returns false only when a stuck write may have left the connection unusable.
    pub(super) async fn send(&mut self, req: NotificationRequest, sandboxed: bool) -> bool {
        if !sandboxed {
            self.register_host().await;
        }
        let Ok(Ok(version @ 1..)) = tokio::time::timeout(DBUS_TIMEOUT, self.proxy.get_property::<u32>("version")).await
        else {
            return true;
        };
        if req.target.is_some() && self.signals.is_none() {
            self.signals = tokio::time::timeout(DBUS_TIMEOUT, self.proxy.receive_signal("ActionInvoked"))
                .await
                .ok()
                .and_then(Result::ok);
        }
        let Some(id) = rex_core::upload::new_uuid().ok() else { return true };
        let mut payload = HashMap::from([
            ("title", Variant::from(req.summary.as_str())),
            ("body", Variant::from(req.body.as_str())),
            (
                "priority",
                Variant::from(match req.urgency {
                    Urgency::Low => "low",
                    Urgency::Normal => "normal",
                }),
            ),
        ]);
        if version >= 2 {
            payload.insert("sound", Variant::from("silent"));
        }
        let target = req.target.filter(|_| self.signals.is_some());
        if target.is_some() {
            // A non-app action reports a click to the running client. It does
            // not require a D-Bus-activatable app or encode a workspace address.
            payload.insert("default-action", Variant::from(FOCUS));
        }
        let args = (&id, payload);
        match tokio::time::timeout(DBUS_TIMEOUT * 2, self.proxy.call_method("AddNotification", &args)).await {
            Ok(Ok(reply)) => {
                if let (Some(target), Some(owner)) = (target, reply.header().sender()) {
                    if self.pending.len() == MAX_PENDING_ACTIONS {
                        self.pending.pop_front();
                    }
                    self.pending.push_back((id, owner.to_owned(), target));
                }
            }
            // Neither an error nor a missing reply permits another delivery attempt.
            Ok(Err(_)) => {}
            Err(_) => return false,
        }
        true
    }

    pub(super) fn activate(&mut self, signal: Message) -> Option<NotificationActivation> {
        let header = signal.header();
        let sender = header.sender()?;
        let body = signal.body();
        let (id, key, params) = body.deserialize::<(&str, &str, Vec<Variant<'_>>)>().ok()?;
        if key != FOCUS {
            return None;
        }
        let index = self.pending.iter().position(|(pending_id, owner, _)| pending_id == id && owner == sender)?;
        let (_, _, target) = self.pending.remove(index)?;
        // There is no action target, so v2 platform data, if provided, comes first.
        let token = params
            .into_iter()
            .next()
            .and_then(|v| HashMap::<String, Variant<'_>>::try_from(v).ok())
            .and_then(|mut data| data.remove("activation-token"))
            .and_then(|token| String::try_from(token).ok())
            .filter(|token| !token.is_empty());
        Some(NotificationActivation { target, token })
    }
}
