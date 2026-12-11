//! Desktop text preference, independent of the display's pixel scale.

use gpui_kit::{App, Global};
use tokio::{runtime::Handle, sync::watch};

use crate::{gsettings, settings::SidebarTextSize};

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct DesktopTextSize(f32);

impl Global for DesktopTextSize {}

impl DesktopTextSize {
    pub(crate) fn resolve(size: SidebarTextSize, cx: &App) -> f32 {
        size.logical_px(cx.try_global::<Self>().copied().unwrap_or_default().0)
    }

    fn from_factor(value: &str) -> Option<Self> {
        let factor: f32 = value.trim().parse().ok()?;
        // GSettings declares this range. Don't pass invalid dimensions on to layout.
        (0.5..=3.0).contains(&factor).then_some(Self(SidebarTextSize::BASE_PX * factor))
    }
}

impl Default for DesktopTextSize {
    fn default() -> Self {
        Self(SidebarTextSize::BASE_PX)
    }
}

pub(crate) fn install(runtime: &Handle, cx: &mut App) {
    let (send, mut changes) = watch::channel(DesktopTextSize::default());
    runtime.spawn(gsettings::watch(gsettings::INTERFACE, "text-scaling-factor", move |value| {
        if let Some(next) = value.and_then(DesktopTextSize::from_factor) {
            send.send_replace(next);
        }
    }));
    cx.spawn(async move |cx| {
        while changes.changed().await.is_ok() {
            let next = *changes.borrow_and_update();
            cx.update(|cx| {
                if cx.try_global::<DesktopTextSize>().copied().unwrap_or_default() != next {
                    cx.set_global(next);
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
    fn the_desktop_factor_changes_only_system_text() {
        let size = |value| DesktopTextSize::from_factor(value).unwrap_or_default().0;
        assert_eq!(SidebarTextSize::System.logical_px(size("1.0\n")), 13.0);
        assert_eq!(SidebarTextSize::System.logical_px(size("1.25")), 16.25);
        for invalid in ["", "NaN", "inf", "0", "4"] {
            assert_eq!(SidebarTextSize::System.logical_px(size(invalid)), 13.0);
        }
        for (choice, expected) in [
            (SidebarTextSize::Small, 12.0),
            (SidebarTextSize::Medium, 13.0),
            (SidebarTextSize::Fourteen, 14.0),
            (SidebarTextSize::Large, 15.0),
        ] {
            assert_eq!(choice.logical_px(size("1.25")), expected);
        }
    }
}
