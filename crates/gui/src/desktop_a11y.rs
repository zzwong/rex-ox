//! Live desktop accessibility preferences, independent of the app's settings.

mod portal;

use gpui_kit::{App, Global};
use tokio::{runtime::Handle, sync::watch};

use crate::{
    gsettings,
    motion::{MotionUnknown, Style, SystemMotion},
};

const GNOME_A11Y: &str = "org.gnome.desktop.a11y.interface";
const REDUCED_MOTION: &str = "reduced-motion";

pub(crate) struct SystemContrast(pub bool);

impl Global for SystemContrast {}

impl SystemContrast {
    pub(crate) fn enabled(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|contrast| contrast.0)
    }

    pub(crate) fn publish(enabled: bool, cx: &mut App) {
        if enabled != Self::enabled(cx) {
            cx.set_global(Self(enabled));
            crate::workspace::refresh_component_theme(cx);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Sources {
    portal: portal::Update,
    gnome_reduced_motion: Option<bool>,
    animations_enabled: Option<bool>,
}

impl Sources {
    fn reduced_motion(self) -> Option<bool> {
        self.portal.appearance.reduced_motion.or(self.gnome_reduced_motion)
    }

    fn answered(self) -> bool {
        self.animations_enabled == Some(false)
            || self.portal.motion_ready && self.animations_enabled.is_some() && self.reduced_motion().is_some()
    }

    fn motion(self) -> Style {
        // Don't animate until the desktop has had a chance to opt out.
        if !self.portal.motion_ready || self.animations_enabled != Some(true) {
            return Style::Off;
        }
        match self.reduced_motion() {
            Some(false) => Style::Natural,
            _ => Style::Off,
        }
    }

    fn apply(self, cx: &mut App) {
        let motion = self.motion();
        if motion != cx.global::<SystemMotion>().0 {
            cx.set_global(SystemMotion(motion));
        }
        if self.answered() && cx.has_global::<MotionUnknown>() {
            cx.remove_global::<MotionUnknown>();
        }
        SystemContrast::publish(self.portal.appearance.higher_contrast.unwrap_or(false), cx);
    }
}

/// Holds motion off until the desktop has answered.
pub(crate) fn expect_answer(cx: &mut App) {
    cx.set_global(SystemMotion(Style::Off));
    cx.set_global(MotionUnknown);
}

pub(crate) fn install(runtime: &Handle, cx: &mut App) {
    let (send, mut changes) = watch::channel(Sources::default());
    runtime.spawn(portal::watch({
        let send = send.clone();
        move |value| send.send_modify(|sources| sources.portal = value)
    }));
    runtime.spawn(gsettings::watch(GNOME_A11Y, REDUCED_MOTION, {
        let send = send.clone();
        move |value| send.send_modify(|sources| sources.gnome_reduced_motion = Some(value == Some("'reduce'")))
    }));
    runtime.spawn(gsettings::watch(gsettings::INTERFACE, "enable-animations", move |value| {
        send.send_modify(|sources| sources.animations_enabled = Some(value != Some("false")));
    }));

    expect_answer(cx);
    cx.set_global(SystemContrast(false));
    cx.spawn(async move |cx| {
        while changes.changed().await.is_ok() {
            let next = *changes.borrow_and_update();
            cx.update(|cx| next.apply(cx));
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
                let sources = Sources {
                    portal: portal::Update {
                        appearance: portal::Appearance { reduced_motion: value, higher_contrast: None },
                        motion_ready: true,
                    },
                    gnome_reduced_motion: Some(gnome),
                    animations_enabled: Some(true),
                };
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
        sources.portal.appearance.higher_contrast = Some(true);
        assert_eq!(sources.motion(), Style::Off);
        sources.portal.motion_ready = true;
        assert_eq!(sources.motion(), Style::Natural);
    }

    #[test]
    fn motion_is_unknown_until_every_source_that_could_stop_it_has_answered() {
        let app = gpui_kit::TestAppContext::single();
        app.update(|cx| {
            expect_answer(cx);
            let mut sources = Sources { animations_enabled: Some(true), ..Default::default() };
            let mut unknown_after = |sources: Sources| {
                sources.apply(cx);
                cx.has_global::<MotionUnknown>()
            };
            assert!(unknown_after(sources));
            sources.portal.motion_ready = true;
            assert!(unknown_after(sources), "GNOME may still ask for less");
            sources.gnome_reduced_motion = Some(true);
            assert!(!unknown_after(sources));
        });
        let gnome_first =
            Sources { gnome_reduced_motion: Some(false), animations_enabled: Some(true), ..Default::default() };
        assert!(!gnome_first.answered(), "the portal may still ask for less");
        assert!(Sources { animations_enabled: Some(false), ..Default::default() }.answered());
    }

    #[test]
    fn contrast_updates_independently_of_motion_and_animations() {
        let app = gpui_kit::TestAppContext::single();
        app.update(|cx| {
            assert!(!SystemContrast::enabled(cx));
            cx.set_global(SystemMotion(Style::Off));
            let mut sources = Sources {
                portal: portal::Update {
                    appearance: portal::Appearance { reduced_motion: None, higher_contrast: Some(true) },
                    motion_ready: false,
                },
                gnome_reduced_motion: Some(false),
                animations_enabled: Some(true),
            };
            sources.apply(cx);
            assert!(SystemContrast::enabled(cx));
            assert_eq!(cx.global::<SystemMotion>().0, Style::Off);

            sources.portal.motion_ready = true;
            sources.apply(cx);
            assert!(SystemContrast::enabled(cx));
            assert_eq!(cx.global::<SystemMotion>().0, Style::Natural);

            sources.portal.appearance.reduced_motion = Some(true);
            sources.apply(cx);
            assert!(SystemContrast::enabled(cx));
            assert_eq!(cx.global::<SystemMotion>().0, Style::Off);

            sources.portal.appearance.higher_contrast = Some(false);
            sources.apply(cx);
            assert!(!SystemContrast::enabled(cx));
            assert_eq!(cx.global::<SystemMotion>().0, Style::Off);
        });
    }
}
