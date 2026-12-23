//! Changing step. The picture, the heading and the main button are on every
//! step, so they travel to their new places; the rest of the old page fades
//! out while the rest of the new one fades in. Only the new page takes input.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{base::ElementExt as _, prelude::*, *};

use super::{app_hero, heading};
use crate::{
    motion::{STEP_CHANGE, STEP_LEAVE, Spring, Style},
    theme::Theme,
};

/// What every step has, and carries to the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Hero,
    Heading,
    Main,
}

#[derive(Default)]
pub(super) struct Parts {
    /// Where each part was when the step last changed.
    from: [Option<Bounds<Pixels>>; 3],
    pub(super) drawn: [Option<Bounds<Pixels>>; 3],
}

impl Parts {
    /// Says where to draw a part that belongs at `home`.
    fn place(&mut self, part: Part, home: Bounds<Pixels>, travel: f32) -> Bounds<Pixels> {
        let i = part as usize;
        let at = self.from[i].map_or(home, |from| between(from, home, travel));
        self.drawn[i] = Some(at);
        at
    }
}

/// The way from one place to another by their centers, so parts of different
/// sizes stay lined up as they travel.
fn between(from: Bounds<Pixels>, to: Bounds<Pixels>, t: f32) -> Bounds<Pixels> {
    let mix = |from: Pixels, to: Pixels| from + (to - from) * t;
    let (a, b) = (from.center(), to.center());
    Bounds::centered_at(
        point(mix(a.x, b.x), mix(a.y, b.y)),
        size(mix(from.size.width, to.size.width), mix(from.size.height, to.size.height)),
    )
}

/// The time by which controls travel. It stands still while a mouse button is
/// down, since a click only counts if the button comes up over what it went down on.
#[derive(Clone, Copy, Default)]
struct TravelTime {
    /// The time of the frame on screen.
    drawn: Option<Instant>,
    pressed: bool,
    lost: Duration,
    /// How many presses the window lost before the button came up.
    cancelled: usize,
}

impl TravelTime {
    fn frame(&mut self, now: Instant) -> Instant {
        match self.drawn {
            Some(drawn) if self.pressed => drawn,
            _ => *self.drawn.insert(now - self.lost),
        }
    }

    fn release(&mut self, now: Instant) {
        if let Some(drawn) = self.drawn.filter(|_| std::mem::take(&mut self.pressed)) {
            self.lost = now.saturating_duration_since(drawn);
        }
    }
}

/// How far the walkthrough's pages are through a step change.
#[derive(Default)]
pub(crate) struct StepMotion {
    block: String,
    /// The step last drawn, or none before the first.
    step: Option<String>,
    travel: Option<Spring>,
    shown: Option<Spring>,
    /// The pages on their way out, and how much of each still shows.
    leaving: Vec<(String, Spring)>,
    pub(super) parts: Rc<RefCell<Parts>>,
    time: Rc<Cell<TravelTime>>,
}

/// One frame of a step change.
pub(super) struct StepFrame {
    /// The step came into view on this frame.
    pub entered: bool,
    pub page: StepPage,
    pub leaving: Vec<StepPage>,
}

impl StepFrame {
    pub fn moving(&self) -> bool {
        self.page.moving
    }
}

/// How to draw one page during a step change, or at rest.
#[derive(Clone)]
pub(super) struct StepPage {
    pub step: String,
    /// The page takes input, looks things up and holds the focus.
    pub live: bool,
    pub opacity: f32,
    /// The time by which this page's controls travel.
    pub now: Instant,
    moving: bool,
    travel: f32,
    cancelled: usize,
    parts: Rc<RefCell<Parts>>,
    carried: Carried,
}

/// The main button on its way, and how far it is from where it was laid out.
type Carried = Rc<RefCell<Option<(AnyElement, Point<Pixels>)>>>;

impl StepMotion {
    /// Takes the next step it hears of as the one already shown.
    pub(crate) fn cut(&mut self) {
        *self = Self::default();
    }

    /// Whether the last frame had a page, with nothing on its way to another place.
    pub(crate) fn at_rest(&self) -> bool {
        self.step.is_some() && self.travel.is_none()
    }

    pub(super) fn frame(&mut self, block: &str, step: &str, style: Style, now: Instant) -> StepFrame {
        if self.block != block {
            *self = Self { block: block.to_owned(), ..Self::default() };
        }
        let before = self.step.replace(step.to_owned());
        let entered = before.as_deref() != Some(step);
        if let Some(before) = before.filter(|_| entered) {
            self.leave(before, step);
        }
        let mut time = self.time.get();
        let travel_now = time.frame(now);
        self.time.set(time);
        let advance = |spring: &mut Option<Spring>, now| {
            let value = spring.as_mut().map_or(1.0, |s| s.step(style, now));
            spring.take_if(|s| s.settled());
            value
        };
        let travel = advance(&mut self.travel, travel_now);
        let opacity = advance(&mut self.shown, now);
        let moving = self.travel.is_some();
        self.leaving.retain_mut(|(_, fade)| {
            fade.step(style, now);
            moving && !fade.settled()
        });
        let page = |step: &str, live, opacity| StepPage {
            step: step.to_owned(),
            live,
            opacity,
            now: travel_now,
            moving,
            travel,
            cancelled: time.cancelled,
            parts: self.parts.clone(),
            carried: Carried::default(),
        };
        StepFrame {
            entered,
            page: page(step, true, opacity),
            leaving: self.leaving.iter().map(|(step, fade)| page(step, false, fade.value())).collect(),
        }
    }

    /// The window can no longer hear the button come up, so a press doesn't count.
    pub(crate) fn cancel_press(&self, now: Instant) {
        let mut time = self.time.get();
        time.cancelled += usize::from(time.pressed);
        time.release(now);
        self.time.set(time);
    }

    /// Watches the mouse over the pages for [`TravelTime`], and calls
    /// `pressed` for every press on them. It goes in front of the pages, where
    /// it hears of the presses their own controls take.
    pub(super) fn press_watch(
        &self,
        pressed: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let time = self.time.clone();
        let over = |bounds, window: &mut Window, _: &mut App| window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let paint = move |_: Bounds<Pixels>, over: Hitbox, window: &mut Window, _: &mut App| {
            let change = move |change: &dyn Fn(&mut TravelTime)| {
                let mut now = time.get();
                change(&mut now);
                time.set(now);
            };
            let (press, release, lift) = (change.clone(), change.clone(), change);
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                if phase.capture() && over.is_hovered(window) {
                    if ev.button == MouseButton::Left {
                        press(&|time| time.pressed = true);
                    }
                    pressed(ev, window, cx);
                }
            });
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase.capture() && ev.button == MouseButton::Left {
                    release(&|time| time.release(cx.background_executor().now()));
                }
            });
            // The button can come up where the window doesn't hear of it.
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase.capture() && ev.pressed_button.is_none() {
                    lift(&|time| time.release(cx.background_executor().now()));
                }
            });
        };
        canvas(over, paint).absolute().inset_0()
    }

    fn leave(&mut self, before: String, step: &str) {
        let mut parts = self.parts.borrow_mut();
        parts.from = parts.drawn;
        drop(parts);
        let mut travel = Spring::new(0.0, STEP_CHANGE);
        travel.set(1.0);
        self.travel = Some(travel);
        let mut fade = self.shown.take().unwrap_or_else(|| Spring::new(1.0, STEP_LEAVE));
        fade.set_feel(STEP_LEAVE);
        fade.set(0.0);
        // A page called back before it has gone comes back from what still shows of it.
        let back = self.leaving.iter().position(|(gone, _)| gone == step).map(|i| self.leaving.remove(i).1);
        let mut shown = back.unwrap_or_else(|| Spring::new(0.0, STEP_CHANGE));
        shown.set_feel(STEP_CHANGE);
        shown.set(1.0);
        self.shown = Some(shown);
        self.leaving.push((before, fade));
    }
}

impl StepPage {
    /// A part the page lays out but, on the move, doesn't draw: the scrolling
    /// area would clip it, so [`travelers`] draws it over the pages.
    pub fn part(&self, part: Part, element: impl IntoElement) -> Div {
        let slot = div().relative().child(element).when(self.moving, |d| d.invisible());
        if !self.live {
            return slot;
        }
        let (parts, travel) = (self.parts.clone(), self.travel);
        slot.on_prepaint(move |bounds, _, _| {
            parts.borrow_mut().place(part, bounds, travel);
        })
    }

    /// Something beside the main button, which fades in with the page.
    pub fn aside(&self, element: AnyElement) -> Div {
        div().when(self.live, |d| d.opacity(self.opacity)).child(element)
    }

    /// The main button, laid out in its new place. On its way it is left to
    /// [`Self::carrier`].
    pub fn main_action(&self, button: AnyElement) -> AnyElement {
        if !self.live {
            return div().invisible().child(button).into_any_element();
        }
        // The button remembers a press by its ID, so a new one forgets a press that was cancelled.
        let button = div().id(("onboarding-main", self.cancelled)).occlude().child(button).into_any_element();
        let carried = self.moving.then(|| self.carried.clone());
        Traveling { child: Some(button), travel: self.travel, parts: self.parts.clone(), carried }.into_any_element()
    }

    /// Draws the main button wherever it has got to, over the controls it
    /// passes, so a press on it is never also a press on one of them. It must
    /// be the page's last child.
    pub fn carrier(&self) -> Option<impl IntoElement> {
        let carried = self.carried.clone();
        (self.live && self.moving).then(|| {
            let prepaint = move |_, window: &mut Window, cx: &mut App| {
                let (mut button, by) = carried.take()?;
                window.with_element_offset(by, |window| button.prepaint(window, cx));
                Some(button)
            };
            canvas(prepaint, |_, button, window, cx| {
                if let Some(mut button) = button {
                    button.paint(window, cx);
                }
            })
            .absolute()
            .size_0()
        })
    }
}

struct Traveling {
    child: Option<AnyElement>,
    travel: f32,
    parts: Rc<RefCell<Parts>>,
    carried: Option<Carried>,
}

impl Element for Traveling {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.as_mut().expect("laid out before it is drawn").request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let at = self.parts.borrow_mut().place(Part::Main, bounds, self.travel);
        if let Some(carried) = &self.carried {
            *carried.borrow_mut() = self.child.take().map(|child| (child, at.center() - bounds.center()));
        } else if let Some(child) = &mut self.child {
            child.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.iter_mut().for_each(|child| child.paint(window, cx));
    }
}

/// The picture and the headings on their way, over the pages and clipped only
/// by the pane. `headings` holds each page's heading and how much of it shows,
/// and `check` how much of the last step's check does.
pub(super) fn travelers(
    page: &StepPage,
    headings: Vec<(&'static str, f32)>,
    check: f32,
    theme: &Theme,
) -> Option<impl IntoElement> {
    let (parts, theme) = (page.parts.clone(), theme.clone());
    page.moving.then(|| {
        canvas(
            move |_, window, cx| {
                let [hero, title] = [Part::Hero, Part::Heading].map(|part| parts.borrow().drawn[part as usize]);
                let hero = hero.map(|at| (at, app_hero(&theme, at.size.width.as_f32(), check)));
                let titles = headings.into_iter().filter_map(|(text, opacity)| {
                    Some((title?, div().size_full().opacity(opacity).child(heading(&theme, text)).into_any_element()))
                });
                titles
                    .chain(hero)
                    .map(|(at, mut element)| {
                        element.prepaint_as_root(at.origin, at.size.map(AvailableSpace::Definite), window, cx);
                        element
                    })
                    .collect::<Vec<_>>()
            },
            |_, elements, window, cx| {
                for mut element in elements {
                    element.paint(window, cx);
                }
            },
        )
        .absolute()
        .inset_0()
    })
}

#[cfg(test)]
pub(super) mod tests;
