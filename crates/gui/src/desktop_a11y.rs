//! Live desktop motion preferences, independent of the app's settings.

mod portal;

use gpui_kit::App;
use tokio::{runtime::Handle, sync::watch};

use crate::{
    gsettings,
    motion::{Style, SystemMotion},
};

const GNOME_A11Y: &str = "org.gnome.desktop.a11y.interface";
const REDUCED_MOTION: &str = "reduced-motion";

#[derive(Clone, Copy, Default)]
struct Sources {
    // The outer option distinguishes startup from a portal with no usable key.
    portal: Option<Option<bool>>,
    gnome_reduced_motion: Option<bool>,
    animations_enabled: Option<bool>,
}

impl Sources {
    fn motion(self) -> Style {
        // Don't animate until the desktop has had a chance to opt out.
        let (Some(portal), Some(true)) = (self.portal, self.animations_enabled) else {
            return Style::Off;
        };
        match portal.or(self.gnome_reduced_motion) {
            Some(false) => Style::Natural,
            _ => Style::Off,
        }
    }
}

pub(crate) fn install(runtime: &Handle, cx: &mut App) {
    let (send, mut changes) = watch::channel(Sources::default());
    runtime.spawn(portal::watch({
        let send = send.clone();
        move |value| send.send_modify(|sources| sources.portal = Some(value))
    }));
    runtime.spawn(gsettings::watch(GNOME_A11Y, REDUCED_MOTION, {
        let send = send.clone();
        move |value| send.send_modify(|sources| sources.gnome_reduced_motion = Some(value == Some("'reduce'")))
    }));
    runtime.spawn(gsettings::watch(gsettings::INTERFACE, "enable-animations", move |value| {
        send.send_modify(|sources| sources.animations_enabled = Some(value != Some("false")));
    }));

    cx.set_global(SystemMotion(Style::Off));
    cx.spawn(async move |cx| {
        while changes.changed().await.is_ok() {
            let next = *changes.borrow_and_update();
            cx.update(|cx| {
                let motion = next.motion();
                if motion != cx.global::<SystemMotion>().0 {
                    cx.set_global(SystemMotion(motion));
                }
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_motion_wins_when_present_and_gnome_fills_the_gap() {
        for gnome in [false, true] {
            for value in [None, Some(false), Some(true)] {
                let sources =
                    Sources { portal: Some(value), gnome_reduced_motion: Some(gnome), animations_enabled: Some(true) };
                assert_eq!(sources.motion(), if value.unwrap_or(gnome) { Style::Off } else { Style::Natural });
                assert_eq!(Sources { animations_enabled: Some(false), ..sources }.motion(), Style::Off);
            }
        }
    }

    #[test]
    fn motion_stays_off_until_its_sources_resolve() {
        let mut sources = Sources::default();
        assert_eq!(sources.motion(), Style::Off);
        sources.animations_enabled = Some(true);
        sources.gnome_reduced_motion = Some(false);
        assert_eq!(sources.motion(), Style::Off);
        sources.portal = Some(None);
        assert_eq!(sources.motion(), Style::Natural);
    }
}
