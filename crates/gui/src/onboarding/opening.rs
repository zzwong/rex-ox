//! The first launch's opening. The robot stands in the dark, his eye comes on
//! and lights him, and then his outline opens onto the walkthrough's first
//! page. It plays once for each user, over the whole window.

use std::{f32::consts::FRAC_PI_2, fs, io, path::Path, sync::Arc, time::Instant};

use gpui_kit::{prelude::*, *};
use rex_core::session;

use self::art::{Art, GLOW, Light, glow};
use super::{is_onboarding, past_first_page};
use crate::{
    icons::APP_LOGO,
    motion::{self, MotionUnknown, Style, ease_out_cubic, opening as beats},
    settings::AnimationStyle,
    theme::color,
    workspace::Workspace,
};

mod art;

/// Its presence says the opening has had its one chance, whether it played or a
/// page showed without it. It isn't a setting: a settings file would make the
/// next launch skip a walkthrough not yet finished.
const PLAYED: &str = "opening-played";
/// Left by a launch whose desktop never said whether it allows motion, so that
/// the next launch may still play the opening.
const DUE: &str = "opening-due";
/// What only an earlier run leaves in the state directory. Someone with any of
/// it has used the app before, even without a settings file.
const EARLIER_RUN: [&str; 6] = [
    "last-session.json",
    "workspace-window.json",
    "quick-terminal.json",
    "favorite-tabs.json",
    "onboarding-migrations",
    "dismissed-updates",
];
const DARK: u32 = 0x0c0906;
const AMBER: [u32; 3] = [0xffd08a, 0xff9f40, 0xce5c1c];

/// Whether the opening has yet to play for someone new to the app.
fn is_due(state_dir: &Path) -> bool {
    let has = |name: &str| state_dir.join(name).exists();
    !has(PLAYED) && (has(DUE) || !EARLIER_RUN.into_iter().any(has))
}

/// Uses up the opening's one chance, or says that it already was.
fn claim(state_dir: &Path) -> io::Result<bool> {
    fs::create_dir_all(state_dir)?;
    match fs::OpenOptions::new().write(true).create_new(true).open(state_dir.join(PLAYED)) {
        Ok(_) => {
            let _ = fs::remove_file(state_dir.join(DUE));
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

fn put_off(state_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(state_dir)?;
    fs::write(state_dir.join(DUE), "")
}

/// Lets go of a chance an earlier launch left, now that the walkthrough has
/// gone past the page the opening opens onto.
pub(super) fn miss() {
    record(|dir| if dir.join(DUE).exists() { claim(dir) } else { Ok(false) });
}

/// Does `work` in the state directory, or says why the opening can't be recorded there.
fn record<T>(work: impl FnOnce(&Path) -> io::Result<T>) -> Option<T> {
    let dir = crate::last_session::state_dir()?;
    work(&dir).inspect_err(|error| eprintln!("rex-gui: Could not record the opening: {error}")).ok()
}

/// The opening's clock. It holds before the robot moves until the page he
/// opens onto is ready.
#[derive(Default)]
struct Clock {
    at: f32,
    last: Option<Instant>,
    asked: Option<Instant>,
    held: Option<Instant>,
    released: bool,
}

impl Clock {
    /// Whether there is still time to learn if the opening may play.
    fn waits(&mut self, now: Instant) -> bool {
        let asked = *self.asked.get_or_insert(now);
        now.saturating_duration_since(asked).as_secs_f32() < beats::DESKTOP_WAIT
    }

    /// Advances to `now` and says where the opening is, or none once it is over.
    fn step(&mut self, ready: bool, now: Instant) -> Option<f32> {
        // A slow frame, as the first few are, pauses the opening instead of skipping part of it.
        let dt = self.last.map_or(0.0, |last| now.saturating_duration_since(last).as_secs_f32()).min(1.0 / 20.0);
        self.last = Some(now);
        self.at += dt;
        if !self.released && self.at >= beats::DIP.from {
            let held = *self.held.get_or_insert(now);
            self.released = ready || now.saturating_duration_since(held).as_secs_f32() >= beats::LONGEST_WAIT;
            if !self.released {
                self.at = beats::DIP.from;
            }
        }
        (self.at < beats::GROW.to).then_some(self.at)
    }
}

/// What the opening shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    light: Light,
    glow: f32,
    robot_scale: f32,
    amber: f32,
    /// How far the hole has grown, once there is one.
    hole: Option<f32>,
}

impl Look {
    fn at(t: f32) -> Self {
        let eye = match t {
            t if t < beats::FLICKER[0] => 0.0,
            t if t < beats::FLICKER[1] => 0.75,
            t if t < beats::FLICKER[2] => 0.2,
            t => 0.4 + 0.6 * beats::EYE_ON.progress(t),
        };
        let light = Light { eye, spread: ease_out_cubic(beats::LIGHT.progress(t)) };
        let filled = beats::FILL.progress(t);
        Self {
            light,
            glow: eye * light.spread * (1.0 - filled),
            robot_scale: 1.0 - 0.05 * beats::DIP.progress(t),
            amber: filled * (1.0 - beats::AMBER_OUT.progress(t)),
            hole: (t >= beats::GROW.from).then(|| beats::GROW.progress(t).powi(3)),
        }
    }
}

/// Set once a window of this run has had its chance at the opening.
pub(crate) struct Offered;

impl Global for Offered {}

pub(crate) struct Opening {
    art: Art,
    /// An earlier launch left it, so the walkthrough may be past its first page.
    put_off: bool,
    clock: Clock,
    robot: Option<(Light, Arc<RenderImage>)>,
    glow: Option<(f32, Arc<RenderImage>)>,
    _keys: Subscription,
}

impl Opening {
    /// The opening for the first window of a run, if it has yet to play and
    /// that window opens the `walkthrough` by itself. `fresh` is false for a
    /// window put back from an earlier run, which gets it only if that run put it off.
    pub(crate) fn first_launch(
        walkthrough: bool,
        fresh: bool,
        setting: AnimationStyle,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Option<Self> {
        if cx.has_global::<Offered>() {
            return None;
        }
        cx.set_global(Offered);
        let dir = crate::last_session::state_dir().filter(|dir| is_due(dir))?;
        let put_off = dir.join(DUE).exists();
        let moves = !motion::opted_out(setting)
            && (motion::configured(setting, cx) != Style::Off || cx.has_global::<MotionUnknown>());
        if !walkthrough || !(fresh || put_off) || !moves || window.is_a11y_active() {
            record(claim);
            return None;
        }
        let art = Art::load().inspect_err(|error| eprintln!("rex-gui: Could not load the opening: {error:#}")).ok()?;
        let (owner, this) = (window.window_handle(), cx.entity().downgrade());
        // Interceptors run before key bindings, so a shortcut ends the opening too.
        let keys = cx.intercept_keystrokes(move |ev, window, cx| {
            if window.window_handle() != owner {
                return;
            }
            let ended = this.update(cx, |ws, cx| ws.end_opening(window, cx)).unwrap_or(false);
            if ended && ev.keystroke.key == "enter" && !ev.keystroke.modifiers.modified() {
                cx.stop_propagation();
                window.prevent_default();
            }
        });
        Some(Self { art, put_off, clock: Clock::default(), robot: None, glow: None, _keys: keys })
    }

    /// Moves on to `now`, or none once it is over. It counts as played from
    /// its first moment, so a crash during it doesn't bring it back.
    fn play(&mut self, ready: bool, now: Instant) -> Option<f32> {
        if self.clock.last.is_none() && record(claim) != Some(true) {
            return None;
        }
        self.clock.step(ready, now)
    }

    /// The pictures for `look`, made again only when the light has changed.
    fn pictures(&mut self, look: Look, window: &mut Window) -> [Option<Arc<RenderImage>>; 2] {
        if look.hole.is_some() {
            self.drop_pictures(window);
            return [None, None];
        }
        if self.robot.as_ref().is_none_or(|(light, _)| *light != look.light) {
            let old = self.robot.replace((look.light, self.art.robot(look.light)));
            drop_picture(old.map(|(_, picture)| picture), window);
        }
        if self.glow.as_ref().is_none_or(|(strength, _)| *strength != look.glow) {
            let old = self.glow.replace((look.glow, glow(look.glow)));
            drop_picture(old.map(|(_, picture)| picture), window);
        }
        [&self.glow.as_ref().map(|g| g.1.clone()), &self.robot.as_ref().map(|r| r.1.clone())].map(Clone::clone)
    }

    fn drop_pictures(&mut self, window: &mut Window) {
        drop_picture(self.robot.take().map(|(_, picture)| picture), window);
        drop_picture(self.glow.take().map(|(_, picture)| picture), window);
    }
}

fn drop_picture(picture: Option<Arc<RenderImage>>, window: &mut Window) {
    if let Some(picture) = picture {
        let _ = window.drop_image(picture);
    }
}

fn rounded(bounds: Bounds<Pixels>, radii: Corners<Pixels>, path: &mut PathBuilder) {
    let corner = |path: &mut PathBuilder, radius: Pixels, to| {
        path.arc_to(point(radius, radius), px(0.0), false, true, to);
    };
    let Bounds { origin: o, size: s } = bounds;
    let (right, bottom) = (o.x + s.width, o.y + s.height);
    path.move_to(point(o.x + radii.top_left, o.y));
    path.line_to(point(right - radii.top_right, o.y));
    corner(path, radii.top_right, point(right, o.y + radii.top_right));
    path.line_to(point(right, bottom - radii.bottom_right));
    corner(path, radii.bottom_right, point(right - radii.bottom_right, bottom));
    path.line_to(point(o.x + radii.bottom_left, bottom));
    corner(path, radii.bottom_left, point(o.x, bottom - radii.bottom_left));
    path.line_to(point(o.x, o.y + radii.top_left));
    corner(path, radii.top_left, point(o.x + radii.top_left, o.y));
    path.close();
}

fn box_around(edge: &[Point<Pixels>]) -> [Point<Pixels>; 4] {
    let (low, high) = edge.iter().fold((edge[0], edge[0]), |(low, high), p| (low.min(p), high.max(p)));
    [low, point(high.x, low.y), high, point(low.x, high.y)]
}

fn inside(edge: &[Point<Pixels>], at: &Point<Pixels>) -> bool {
    let mut inside = false;
    for (a, b) in edge.iter().zip(edge.iter().cycle().skip(1)) {
        if (a.y > at.y) != (b.y > at.y) && at.x < a.x + (b.x - a.x) * ((at.y - a.y) / (b.y - a.y)) {
            inside = !inside;
        }
    }
    inside
}

/// What the window's rounded corners leave of its square ones.
fn corner_gaps(bounds: Bounds<Pixels>, radii: Corners<Pixels>) -> Vec<Vec<Point<Pixels>>> {
    [
        (bounds.origin, radii.top_left, 1.0, 1.0),
        (bounds.top_right(), radii.top_right, -1.0, 1.0),
        (bounds.bottom_right(), radii.bottom_right, -1.0, -1.0),
        (bounds.bottom_left(), radii.bottom_left, 1.0, -1.0),
    ]
    .into_iter()
    .filter(|(_, radius, ..)| *radius > px(0.0))
    .map(|(corner, radius, x, y)| {
        let arc = (0..=12).map(|step| {
            let (sin, cos) = (step as f32 / 12.0 * FRAC_PI_2).sin_cos();
            corner + point(radius * ((1.0 - sin) * x), radius * ((1.0 - cos) * y))
        });
        std::iter::once(corner).chain(arc).collect()
    })
    .collect()
}

/// `edge`, with the window's rounded corners cut out of it once it reaches past
/// them, so that nothing is painted beyond the window's curve.
fn without_corners(
    edge: Vec<Point<Pixels>>,
    bounds: Bounds<Pixels>,
    radii: Corners<Pixels>,
) -> Vec<Vec<Point<Pixels>>> {
    let mut edges = corner_gaps(bounds, radii);
    edges.retain(|gap| gap.iter().all(|p| inside(&edge, p)));
    edges.push(edge);
    edges
}

/// Fills `edges` with the amber's three colors, an edge inside another being a hole. A gradient takes two, so
/// the last one is laid over the first two.
fn paint_amber(edges: &[Vec<Point<Pixels>>], strength: f32, window: &mut Window) {
    let [light, middle, deep] = AMBER.map(|c| color(c).opacity(strength));
    let layers = [
        linear_gradient(160.0, linear_color_stop(light, 0.0), linear_color_stop(middle, 0.45)),
        linear_gradient(160.0, linear_color_stop(color(AMBER[2]).opacity(0.0), 0.45), linear_color_stop(deep, 1.0)),
    ];
    for layer in layers {
        let mut path = PathBuilder::fill();
        edges.iter().for_each(|edge| path.add_polygon(edge, true));
        if let Ok(path) = path.build() {
            window.paint_path(path, layer);
        }
    }
}

impl Workspace {
    /// Ends the opening where it is and says whether there was one.
    pub(crate) fn end_opening(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(mut opening) = self.opening.take() else { return false };
        record(claim);
        opening.drop_pictures(window);
        cx.notify();
        true
    }

    /// Whether what the opening opens onto has come and stopped moving.
    /// `page` says the walkthrough's page is in this frame.
    pub(crate) fn opening_may_finish(&self, page: bool, still: bool, window: &mut Window, cx: &mut App) -> bool {
        let coming = self.first_run
            || self.is_switching()
            || (!page && session::blocks(self.snapshot().raw()).any(is_onboarding));
        let logo = Resource::Embedded(APP_LOGO.into());
        // Asked for first, so the picture is on its way before the page is.
        window.get_asset::<ImgResourceLoader>(&logo, cx).is_some() && !coming && still
    }

    /// The opening's frame over everything else in the window.
    pub(crate) fn opening_overlay(
        &mut self,
        page: bool,
        still: bool,
        radii: Corners<Pixels>,
        animating: &mut bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.opening.as_ref()?;
        let ready = self.opening_may_finish(page, still, window, cx);
        // It is only a picture, so it must not be in the way of anything the user has to hear of or answer.
        let unwanted = window.is_a11y_active() || self.needs_the_user(window);
        let step = self.shown_onboarding_step();
        let (unwanted, page_known) = (unwanted || step.is_some_and(past_first_page), step.is_some());
        let opening = self.opening.as_mut()?;
        let now = cx.background_executor().now();
        let unanswered = self.motion == Style::Off && cx.has_global::<MotionUnknown>();
        // The dark before the robot has no look yet.
        let look = if unwanted {
            None
        } else if unanswered || (self.motion != Style::Off && opening.put_off && !page_known) {
            opening.clock.waits(now).then_some(None)
        } else if self.motion != Style::Off {
            opening.play(ready, now).map(|at| Some(Look::at(at)))
        } else {
            None
        };
        let Some(look) = look else {
            if unanswered && !unwanted {
                record(put_off);
            } else {
                record(claim);
            }
            opening.drop_pictures(window);
            self.opening = None;
            return None;
        };
        *animating = true;
        let [glow, robot] = look.map_or([None, None], |look| opening.pictures(look, window));
        let outline = opening.art.outline.clone();
        let robot = robot.zip(look.map(|look| opening.art.robot_in(Bounds::default(), look.robot_scale)));
        let paint = move |bounds: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
            let image = |picture, at: Bounds<Pixels>, window: &mut Window| {
                let _ = window.paint_image(at, at, Corners::default(), picture, 0, false);
            };
            let Some((look, grown)) = look.and_then(|look| Some((look, look.hole?))) else {
                window.paint_quad(fill(bounds, color(DARK)).corner_radii(radii));
                if let Some(glow) = glow {
                    let reach = size(px(GLOW.width * 2.0), px(GLOW.height * 2.0));
                    image(glow, Bounds::centered_at(bounds.center(), reach), window);
                }
                if let Some((picture, at)) = robot {
                    image(picture, at + bounds.center(), window);
                }
                if let Some(look) = look.filter(|look| look.amber > 0.0) {
                    paint_amber(&[outline.at(bounds, look.robot_scale)], look.amber, window);
                }
                return;
            };
            let scale = look.robot_scale + (outline.covering(bounds) - look.robot_scale) * grown;
            let edge = outline.at(bounds, scale);
            // The box around the edge has the edge's gradient, and leaves no gap for the page along it.
            let amber = without_corners(box_around(&edge).to_vec(), bounds, radii);
            let mut dark = PathBuilder::fill();
            rounded(bounds, radii, &mut dark);
            without_corners(edge, bounds, radii).iter().for_each(|edge| dark.add_polygon(edge, true));
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint_amber(&amber, look.amber, window);
                if let Ok(dark) = dark.build() {
                    window.paint_path(dark, color(DARK));
                }
            });
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .capture_any_mouse_down(cx.listener(|ws, _: &MouseDownEvent, window, cx| {
                    ws.end_opening(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }))
                .child(canvas(|_, _, _| (), paint).size_full())
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests;
