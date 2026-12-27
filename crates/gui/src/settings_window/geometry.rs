//! Keep Settings geometry local to the client profile, separate from workspace and synced settings.

use std::{cell::Cell, fs::File, io::Read, path::Path, rc::Rc};

use gpui_kit::{App, Bounds, Context, Pixels, Point, Size, Window, point, px, size};
use rustix::fs::{FileType, Mode, OFlags, fstat, open};

use super::SettingsWindow;

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
struct Geometry {
    size: [f32; 2],
    x11_origin: Option<[f32; 2]>,
}

impl Geometry {
    fn load(path: &Path) -> Option<Self> {
        let fd =
            open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).ok()?;
        let stat = fstat(&fd).ok()?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_size > 1024 {
            return None;
        }
        let value: Self = serde_json::from_reader(File::from(fd).take(1024)).ok()?;
        value.size.iter().all(|n| (1.0..=65535.0).contains(n)).then_some(value)
    }

    fn store(self, path: &Path) -> anyhow::Result<()> {
        let dir = path.parent().expect("Settings state directory");
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, &self)?;
        file.persist(path)?;
        Ok(())
    }

    fn fit(self, area: Bounds<Pixels>, minimum: Size<Pixels>, x11: bool) -> Bounds<Pixels> {
        let requested = size(px(self.size[0]), px(self.size[1])).max(&minimum).min(&area.size);
        let centered = Bounds::centered_at(area.center(), requested);
        let Some([x, y]) = self.x11_origin.filter(|_| x11) else { return centered };
        let origin = point(px(x), px(y));
        if !area.contains(&origin) {
            return centered;
        }
        Bounds::new(
            point(origin.x.min(area.right() - requested.width), origin.y.min(area.bottom() - requested.height)),
            requested,
        )
    }
}

fn path() -> Option<std::path::PathBuf> {
    Some(crate::last_session::state_dir()?.join("settings-window.json"))
}

pub(super) fn initial(cx: &App, minimum: Size<Pixels>) -> Bounds<Pixels> {
    let default = size(px(880.), px(640.));
    let Some(saved) = path().and_then(|path| Geometry::load(&path)) else {
        return Bounds::centered(None, default, cx);
    };
    let x11 = cx.compositor_name() == "X11";
    let displays = cx.displays();
    let display = cx.primary_display().or_else(|| (displays.len() == 1).then(|| displays[0].clone()));
    match display {
        Some(display) => saved.fit(display.visible_bounds(), minimum, x11),
        None => Bounds::centered(None, size(px(saved.size[0]), px(saved.size[1])).max(&minimum), cx),
    }
}

fn x11_request(initial: Point<Pixels>, current: Point<Pixels>, scale: f32) -> [f32; 2] {
    // GPUI adds two device pixels on creation but reports the requested origin until the first move.
    let offset = if initial == current { 0. } else { 2. / scale };
    [(f32::from(current.x) - offset).max(0.), current.y.into()]
}

pub(super) fn observe(window: &mut Window, cx: &Context<SettingsWindow>) {
    let Some(path) = path() else { return };
    let last = Rc::new(Cell::new(None::<Geometry>));
    let initial = window.bounds().origin;
    let pending = last.clone();
    cx.observe_window_bounds(window, move |_, window, cx| {
        if window.is_maximized() || window.is_fullscreen() {
            return;
        }
        let bounds = window.bounds();
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        let x11_origin =
            (cx.compositor_name() == "X11").then(|| x11_request(initial, bounds.origin, window.scale_factor()));
        pending.set(Some(Geometry { size: [bounds.size.width.into(), bounds.size.height.into()], x11_origin }));
    })
    .detach();
    // Save once on close or quit, not on every motion event during a resize.
    let save = Rc::new(move || {
        if let Some(record) = last.take()
            && let Err(error) = record.store(&path)
        {
            eprintln!("Could not save Settings window geometry: {error}");
        }
    });
    let quit = save.clone();
    cx.on_app_quit(move |_, _| {
        quit();
        std::future::ready(())
    })
    .detach();
    cx.on_release(move |_, _| save()).detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_x11_restores_position_and_the_window_stays_on_screen() {
        let area = Bounds::new(point(px(0.), px(0.)), size(px(1200.), px(900.)));
        let minimum = size(px(680.), px(480.));
        let mut saved = Geometry { size: [910., 630.], x11_origin: Some([145., 90.]) };
        assert_eq!(saved.fit(area, minimum, true).origin, point(px(145.), px(90.)));
        assert_eq!(saved.fit(area, minimum, false).origin, point(px(145.), px(135.)));
        saved.x11_origin = Some([2000., 50.]);
        assert_eq!(saved.fit(area, minimum, true), saved.fit(area, minimum, false));
        saved.x11_origin = Some([650., 700.]);
        assert_eq!(saved.fit(area, minimum, true).origin, point(px(290.), px(270.)));
        saved.size = [4000., 3000.];
        assert_eq!(saved.fit(area, minimum, true), area);
        saved.size = [200., 300.];
        assert_eq!(saved.fit(area, minimum, false).size, minimum);
    }

    #[test]
    fn x11_reopening_without_moving_does_not_accumulate_the_creation_offset() {
        let at = point(px(85.), px(106.));
        assert_eq!(x11_request(Point::default(), at, 1.), [83., 106.]);
        assert_eq!(x11_request(Point::default(), at, 2.), [84., 106.]);
        assert_eq!(x11_request(at, at, 1.), [85., 106.]);
    }

    #[test]
    fn settings_geometry_round_trips_and_rejects_invalid_sizes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state/settings-window.json");
        let saved = Geometry { size: [910., 630.], x11_origin: Some([140., 80.]) };
        assert_eq!(Geometry::load(&path), None);
        saved.store(&path).unwrap();
        assert_eq!(Geometry::load(&path), Some(saved));
        for invalid in ["{", r#"{"size":[0,800]}"#, r#"{"size":[800,90000]}"#] {
            std::fs::write(&path, invalid).unwrap();
            assert_eq!(Geometry::load(&path), None);
        }
    }
}
