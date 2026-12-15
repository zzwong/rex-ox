// Modified by the rex-ox project; see patches/README.md.

//! Provides a [calloop] event source from [XDG Desktop Portal] events
//!
//! This module uses the [ashpd] crate

use std::pin::pin;

use ashpd::desktop::settings::{ColorScheme, Settings};
use ashpd::zbus::{Connection, Proxy, fdo, zvariant::OwnedValue};
use calloop::channel::{Channel, Sender};
use calloop::{EventSource, Poll, PostAction, Readiness, Token, TokenFactory};
use futures::future::{self, BoxFuture, Either};
use smol::stream::StreamExt;

use gpui::{BackgroundExecutor, MAX_BUTTONS_PER_SIDE, Task, WindowAppearance, WindowButtonLayout};

pub enum Event {
    WindowAppearance(WindowAppearance),
    #[cfg_attr(feature = "x11", allow(dead_code))]
    CursorTheme(String),
    #[cfg_attr(feature = "x11", allow(dead_code))]
    CursorSize(u32),
    ButtonLayout(Option<WindowButtonLayout>),
    #[cfg_attr(feature = "x11", allow(dead_code))]
    TextScaleFactor(f32),
}

/// Forwards desktop settings from the portal to the event loop.
///
/// Owns the task that listens to the portal, so removing the source from the loop cancels it and
/// releases its D-Bus subscriptions.
pub struct XDPEventSource {
    channel: Channel<Event>,
    _listener: Task<()>,
}

impl XDPEventSource {
    pub fn new(executor: &BackgroundExecutor) -> Self {
        let (sender, channel) = calloop::channel::channel();
        let listener = executor.spawn(async move {
            if let Err(error) = listen(sender).await {
                log::debug!("stopped listening to desktop portal settings: {error:#}");
            }
        });
        Self {
            channel,
            _listener: listener,
        }
    }
}

async fn listen(sender: Sender<Event>) -> anyhow::Result<()> {
    let connection = Connection::session().await?;
    let (settings, layout) =
        future::join(listen_settings(&connection, sender.clone()), listen_button_layout(&connection, sender)).await;
    settings.and(layout)
}

async fn listen_settings(connection: &Connection, sender: Sender<Event>) -> anyhow::Result<()> {
    let settings = Settings::with_connection(connection.clone()).await?;

    if let Ok(initial_appearance) = settings.color_scheme().await {
        sender.send(Event::WindowAppearance(
            window_appearance_from_color_scheme(initial_appearance),
        ))?;
    }
    if let Ok(initial_theme) = settings
        .read::<String>("org.gnome.desktop.interface", "cursor-theme")
        .await
    {
        sender.send(Event::CursorTheme(initial_theme))?;
    }

    // If u32 is used here, it throws invalid type error
    if let Ok(initial_size) = settings
        .read::<i32>("org.gnome.desktop.interface", "cursor-size")
        .await
    {
        sender.send(Event::CursorSize(initial_size as u32))?;
    }

    if let Ok(initial_scale) = settings
        .read::<f64>("org.gnome.desktop.interface", "text-scaling-factor")
        .await
    {
        if let Some(scale) = text_scale_factor(initial_scale) {
            sender.send(Event::TextScaleFactor(scale))?;
        }
    }

    // Each listener runs until its stream or the channel closes. They're joined rather than
    // spawned, so that cancelling this future cancels them all.
    let mut listeners: Vec<BoxFuture<'_, anyhow::Result<()>>> = Vec::new();

    if let Ok(mut cursor_theme_changed) = settings
        .receive_setting_changed_with_args("org.gnome.desktop.interface", "cursor-theme")
        .await
    {
        let sender = sender.clone();
        listeners.push(Box::pin(async move {
            while let Some(theme) = cursor_theme_changed.next().await {
                sender.send(Event::CursorTheme(theme?))?;
            }
            anyhow::Ok(())
        }));
    }

    if let Ok(mut cursor_size_changed) = settings
        .receive_setting_changed_with_args::<i32>("org.gnome.desktop.interface", "cursor-size")
        .await
    {
        let sender = sender.clone();
        listeners.push(Box::pin(async move {
            while let Some(size) = cursor_size_changed.next().await {
                sender.send(Event::CursorSize(size? as u32))?;
            }
            anyhow::Ok(())
        }));
    }

    if let Ok(mut text_scale_changed) = settings
        .receive_setting_changed_with_args::<f64>(
            "org.gnome.desktop.interface",
            "text-scaling-factor",
        )
        .await
    {
        let sender = sender.clone();
        listeners.push(Box::pin(async move {
            while let Some(scale) = text_scale_changed.next().await {
                if let Some(scale) = text_scale_factor(scale?) {
                    sender.send(Event::TextScaleFactor(scale))?;
                }
            }
            anyhow::Ok(())
        }));
    }

    let mut appearance_changed = settings.receive_color_scheme_changed().await?;
    listeners.push(Box::pin(async move {
        while let Some(scheme) = appearance_changed.next().await {
            sender.send(Event::WindowAppearance(
                window_appearance_from_color_scheme(scheme),
            ))?;
        }
        anyhow::Ok(())
    }));

    for result in futures::future::join_all(listeners).await {
        result?;
    }
    Ok(())
}

const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS_INTERFACE: &str = "org.freedesktop.portal.Settings";

async fn listen_button_layout(connection: &Connection, sender: Sender<Event>) -> anyhow::Result<()> {
    let portal = Proxy::new(connection, "org.freedesktop.portal.Desktop", PORTAL_PATH, SETTINGS_INTERFACE).await?;
    let dbus = fdo::DBusProxy::new(connection).await?;
    let mut owners = portal.receive_owner_changed().await?;
    loop {
        // Subscribe before resolving the first owner. Resolve again after each
        // notification; the owner in a queued signal may already have left.
        let owner = match dbus.get_name_owner(portal.destination().clone()).await {
            Ok(owner) => Some(owner),
            // A restart can leave the name unowned. Keep the current layout
            // until the next owner can report whether it has a preference.
            Err(fdo::Error::NameHasNoOwner(_)) => None,
            Err(error) => return Err(error.into()),
        };
        let follow = async {
            if let Some(owner) = owner {
                follow_button_layout(&dbus, &portal, owner.as_str(), &sender).await?;
            }
            anyhow::Ok(())
        };
        // A new owner must not wait for a stalled Read on the old connection.
        match future::select(owners.next(), pin!(follow)).await {
            Either::Left((Some(_), _)) => continue,
            Either::Left((None, _)) => break,
            Either::Right((result, next)) => {
                result?;
                if next.await.is_none() {
                    break;
                }
            }
        }
    }
    Ok(())
}

async fn follow_button_layout(
    dbus: &fdo::DBusProxy<'_>,
    portal: &Proxy<'_>,
    owner: &str,
    sender: &Sender<Event>,
) -> anyhow::Result<()> {
    const NS: &str = "org.gnome.desktop.wm.preferences";
    const KEY: &str = "button-layout";
    let settings = Proxy::new(portal.connection(), owner, PORTAL_PATH, SETTINGS_INTERFACE).await?;
    // Queue changes from this owner during Read, then apply them after its snapshot.
    let mut changes = settings.receive_signal_with_args("SettingChanged", &[(0, NS), (1, KEY)]).await?;
    let snapshot = settings.call::<_, _, OwnedValue>("Read", &(NS, KEY)).await;
    let is_current = || async {
        dbus.get_name_owner(portal.destination().clone()).await.is_ok_and(|current| current.as_str() == owner)
    };
    // The old service can still reply after releasing its well-known name.
    if !is_current().await {
        return Ok(());
    }
    let layout = snapshot.ok().and_then(|value| value.downcast_ref::<&str>().ok().map(button_layout));
    sender.send(Event::ButtonLayout(layout))?;
    while let Some(change) = changes.next().await {
        if let Ok((_, _, value)) = change.body().deserialize::<(String, String, OwnedValue)>()
            && let Ok(raw) = value.downcast_ref::<&str>()
        {
            if !is_current().await {
                break;
            }
            sender.send(Event::ButtonLayout(Some(button_layout(raw))))?;
        }
    }
    Ok(())
}

impl EventSource for XDPEventSource {
    type Event = Event;
    type Metadata = ();
    type Ret = ();
    type Error = anyhow::Error;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        self.channel.process_events(readiness, token, |evt, _| {
            if let calloop::channel::Event::Msg(msg) = evt {
                (callback)(msg, &mut ())
            }
        })?;

        Ok(PostAction::Continue)
    }

    fn register(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.channel.register(poll, token_factory)?;

        Ok(())
    }

    fn reregister(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.channel.reregister(poll, token_factory)?;

        Ok(())
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.channel.unregister(poll)?;

        Ok(())
    }
}

const MIN_TEXT_SCALE_FACTOR: f32 = 0.5;
const MAX_TEXT_SCALE_FACTOR: f32 = 3.;

fn text_scale_factor(value: f64) -> Option<f32> {
    if !value.is_finite() || value <= 0. {
        return None;
    }
    Some((value as f32).clamp(MIN_TEXT_SCALE_FACTOR, MAX_TEXT_SCALE_FACTOR))
}

fn button_layout(raw: &str) -> WindowButtonLayout {
    // A supplied layout can contain only unsupported buttons, such as menu or spacer.
    let empty = [None; MAX_BUTTONS_PER_SIDE];
    let mut layout = WindowButtonLayout::parse(raw).unwrap_or(WindowButtonLayout { left: empty, right: empty });
    // GNOME interprets a single field as the leading group, unlike GPUI's shorthand.
    if !raw.contains(':') {
        std::mem::swap(&mut layout.left, &mut layout.right);
    }
    layout
}

fn window_appearance_from_color_scheme(cs: ColorScheme) -> WindowAppearance {
    match cs {
        ColorScheme::PreferDark => WindowAppearance::Dark,
        ColorScheme::PreferLight => WindowAppearance::Light,
        ColorScheme::NoPreference => WindowAppearance::Light,
    }
}

#[cfg(test)]
mod tests {
    use super::text_scale_factor;

    #[test]
    fn text_scale_factor_is_clamped_to_a_usable_range() {
        assert_eq!(text_scale_factor(1.0), Some(1.0));
        assert_eq!(text_scale_factor(1.25), Some(1.25));
        assert_eq!(text_scale_factor(2.0), Some(2.0));
        assert_eq!(text_scale_factor(0.1), Some(0.5), "clamped up");
        assert_eq!(text_scale_factor(10.0), Some(3.0), "clamped down");
        assert_eq!(text_scale_factor(0.0), None, "not a factor");
        assert_eq!(text_scale_factor(-1.0), None);
        assert_eq!(text_scale_factor(f64::NAN), None);
        assert_eq!(text_scale_factor(f64::INFINITY), None);
    }
}
