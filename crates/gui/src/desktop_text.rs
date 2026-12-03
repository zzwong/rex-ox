//! Desktop text preference, independent of the display's pixel scale.

use std::{process::Stdio, time::Duration};

use gpui_kit::{App, Global};
use rustix::{
    io::Errno,
    process::{self, Signal},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    runtime::Handle,
    sync::watch,
};

use crate::settings::SidebarTextSize;

const SCHEMA: &str = "org.gnome.desktop.interface";
const TEXT_SCALE: &str = "text-scaling-factor";
const ANIMATIONS: &str = "enable-animations";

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
    runtime.spawn(watch_preference(TEXT_SCALE, send, DesktopTextSize::from_factor));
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

pub(crate) fn install_motion(runtime: &Handle, cx: &mut App) {
    use crate::motion::Style;
    let (send, mut changes) = watch::channel(Style::Natural);
    runtime.spawn(watch_preference(ANIMATIONS, send, |value| match value.trim() {
        "true" => Some(Style::Natural),
        "false" => Some(Style::Off),
        _ => None,
    }));
    cx.spawn(async move |cx| {
        while changes.changed().await.is_ok() {
            let style = *changes.borrow_and_update();
            cx.update(|cx| cx.set_global(crate::motion::SystemMotion(style)));
        }
    })
    .detach();
}

fn gsettings(verb: &str, key: &str) -> Command {
    let mut cmd = Command::new("gsettings");
    cmd.args([verb, SCHEMA, key]).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    cmd
}

fn monitor_command(key: &str) -> Command {
    let mut cmd = gsettings("monitor", key);
    cmd.stdout(Stdio::piped());
    let parent = process::getpid();
    // Linux ties this signal to the spawning thread. The app spawns the monitor
    // on a fixed Tokio worker that stays alive until the runtime shuts down.
    // SAFETY: The hook only calls prctl and getppid and converts raw errno
    // values without allocating.
    unsafe {
        cmd.pre_exec(move || {
            process::set_parent_process_death_signal(Some(Signal::KILL))?;
            // Refuse to exec if the parent died before the signal was armed.
            if process::getppid() != Some(parent) {
                return Err(Errno::SRCH.into());
            }
            Ok(())
        });
    }
    cmd
}

async fn watch_preference<T>(key: &str, updates: watch::Sender<T>, parse: impl Fn(&str) -> Option<T>) {
    // Subscribe before taking the initial reading; the monitor only reports changes.
    let mut monitor = monitor_command(key).spawn().ok();
    let initial = tokio::time::timeout(Duration::from_secs(2), gsettings("get", key).output()).await;
    if let Ok(Ok(output)) = initial
        && output.status.success()
        && let Some(value) = parse(&String::from_utf8_lossy(&output.stdout))
    {
        updates.send_replace(value);
    }
    if let Some(read) = monitor.as_mut().and_then(|child| child.stdout.take()) {
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some((name, value)) = line.split_once(':')
                && name == key
                && let Some(value) = parse(value)
            {
                updates.send_replace(value);
            }
        }
    }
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
