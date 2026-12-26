use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use gpui_kit::{
    App, AvailableSpace, Bounds, ContentMask, Div, Element, ElementId, Global, HitboxBehavior, Hsla, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, RenderOnce, ScrollHandle, Stateful,
    StatefulInteractiveElement, Styled, Window,
    base::{
        self, ReduceMotionPreference, Scrollbar, ScrollbarAxis, ScrollbarHandle, ScrollbarMode, ScrollbarMotion,
        set_reduce_motion_preference,
    },
    canvas, div, point, px, size, transparent_black,
};

use crate::{
    motion, scrollbar_style,
    settings::AnimationStyle,
    theme::{Theme, alpha},
};

pub(super) const TRACK_WIDTH_PX: f32 = 12.0;
pub(super) const TRACK_WIDTH: Pixels = px(TRACK_WIDTH_PX);
const THUMB_INSET: Pixels = px(1.0);

fn timing() -> ScrollbarMotion {
    // Unit tests can draw long after their input on a busy machine; a long
    // hold keeps a bar they just scrolled shown when they look for it.
    let idle = if cfg!(test) { Duration::from_secs(60) } else { scrollbar_style::IDLE };
    ScrollbarMotion::default().with_idle(idle).with_enter(Duration::ZERO).with_exit(scrollbar_style::FADE_OUT)
}

/// Gives every scroll bar the app's hold and fade. Base reads them from its
/// theme, which the component layer rebuilds from its own defaults whenever
/// its theme changes, so they are put back after each rebuild. The first
/// rebuild can still be queued when this runs, so the first write waits
/// behind it.
pub(crate) fn install(cx: &mut App) {
    cx.observe_global::<base::Theme>(apply_timing).detach();
    cx.observe_global::<motion::SystemMotion>(sync_motion).detach();
    cx.defer(apply_timing);
}

fn apply_timing(cx: &mut App) {
    if cx.try_global::<base::Theme>().is_some_and(|theme| theme.scrollbar.motion() == timing()) {
        return;
    }
    let scrollbar = &mut base::Theme::global_mut(cx).scrollbar;
    *scrollbar = scrollbar.clone().with_motion(timing());
}

struct MotionSetting(AnimationStyle);

impl Global for MotionSetting {}

pub(crate) fn follow_motion(setting: AnimationStyle, cx: &mut App) {
    cx.set_global(MotionSetting(setting));
    sync_motion(cx);
}

fn sync_motion(cx: &mut App) {
    if let Some(setting) = cx.try_global::<MotionSetting>() {
        apply_motion(motion::configured(setting.0, cx), cx);
    }
}

fn apply_motion(style: motion::Style, cx: &mut App) {
    // Rex Ox already resolved the desktop preference. A separate portal
    // reading in Base must not override that result.
    let preference =
        if style == motion::Style::Off { ReduceMotionPreference::Reduce } else { ReduceMotionPreference::Allow };
    set_reduce_motion_preference(preference, cx);
}

#[track_caller]
pub(super) fn vertical<H: ScrollbarHandle + Clone>(handle: &H, theme: &Theme) -> Overlay<H> {
    vertical_with_colors(handle, ThumbColors::new(theme))
}

#[track_caller]
pub(super) fn vertical_with_colors<H: ScrollbarHandle + Clone>(handle: &H, colors: ThumbColors) -> Overlay<H> {
    Overlay::new(handle, ScrollbarAxis::Vertical, colors)
}

#[track_caller]
pub(super) fn horizontal(handle: &ScrollHandle, theme: &Theme) -> Overlay<ScrollHandle> {
    Overlay::new(handle, ScrollbarAxis::Horizontal, ThumbColors::new(theme))
}

type TrackPress = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub(super) struct Overlay<H: ScrollbarHandle + Clone> {
    id: ElementId,
    handle: H,
    axis: ScrollbarAxis,
    colors: ThumbColors,
    inset_top: Pixels,
    on_press: Option<TrackPress>,
    thumb_only: bool,
}

impl<H: ScrollbarHandle + Clone> Overlay<H> {
    #[track_caller]
    fn new(handle: &H, axis: ScrollbarAxis, colors: ThumbColors) -> Self {
        Self {
            id: std::panic::Location::caller().into(),
            handle: handle.clone(),
            axis,
            colors,
            inset_top: px(0.0),
            on_press: None,
            thumb_only: false,
        }
    }

    pub(super) fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    pub(super) fn inset_top(mut self, inset: Pixels) -> Self {
        self.inset_top = inset;
        self
    }

    /// Gives presses, hover and the cursor on the track off the thumb to the content under it.
    pub(super) fn thumb_only(mut self, on: bool) -> Self {
        self.thumb_only = on && self.axis.is_vertical();
        self
    }

    pub(super) fn on_press(mut self, listener: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Box::new(listener));
        self
    }
}

impl<H: ScrollbarHandle + Clone> RenderOnce for Overlay<H> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Base reports a drag only through the handle, so the state outlives the frame that starts it.
        let drag = if self.thumb_only {
            window.use_keyed_state((self.id.clone(), "dragging"), cx, |_, _| Rc::new(Drag::default())).read(cx).clone()
        } else {
            Rc::default()
        };
        let handle = Tracked { inner: self.handle.clone(), drag: drag.clone() };
        // Base's drag state is private, so a bar that lost its release starts over under a fresh id.
        let id = match drag.lost.get() {
            0 => self.id.clone(),
            lost => ElementId::NamedChild(Arc::new(self.id.clone()), lost.to_string().into()),
        };
        let (thumb_only, held, inner) = (self.thumb_only, drag.clone(), self.handle.clone());
        canvas(
            move |_, window, cx| {
                let area = self.handle.viewport_bounds();
                let mut bounds = area;
                let mut content = self.handle.content_size();
                let vertical = self.axis.is_vertical();
                let (extent, viewport) =
                    if vertical { (content.height, bounds.size.height) } else { (content.width, bounds.size.width) };
                // Read the range after the viewport lays out. When it stops
                // overflowing, drop the `Scrollbar` element and any gesture it owns.
                if viewport <= px(0.0) || extent - viewport <= px(scrollbar_style::OVERFLOW_TOLERANCE) {
                    drag.held.set(false);
                    return None;
                }
                bounds.origin.y += self.inset_top;
                bounds.size.height -= self.inset_top;
                // Shorten the track without changing how much content a drag can scroll.
                content.height -= self.inset_top;
                if bounds.size.height <= px(0.0) {
                    drag.held.set(false);
                    return None;
                }
                let press = self.on_press.map(|on_press| {
                    let track = if vertical {
                        Bounds::new(
                            point(bounds.right() - TRACK_WIDTH, bounds.top()),
                            size(TRACK_WIDTH, bounds.size.height),
                        )
                    } else {
                        Bounds::new(
                            point(bounds.left(), bounds.bottom() - TRACK_WIDTH),
                            size(bounds.size.width, TRACK_WIDTH),
                        )
                    };
                    let hitbox = window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        window.insert_hitbox(track, HitboxBehavior::Normal)
                    });
                    (hitbox, on_press)
                });
                let mut bar = self
                    .colors
                    .apply(Scrollbar::new(&handle).axis(self.axis).id(id).viewport_bounds(bounds).scroll_size(content))
                    .into_any_element();
                // Base hit-tests the whole track, so a mask narrows its hitbox to the thumb.
                let mask = self.thumb_only.then(|| {
                    if drag.held.get() {
                        // Below the bar's hitbox, so the rows the pointer sweeps over stay unlit.
                        window.insert_hitbox(area, HitboxBehavior::BlockMouse);
                    }
                    ContentMask { bounds: thumb_bounds(bounds, content.height, handle.offset().y) }
                });
                window.with_content_mask(mask, |window| {
                    bar.prepaint_as_root(bounds.origin, bounds.size.map(AvailableSpace::Definite), window, cx)
                });
                Some((bar, press))
            },
            move |_, overlay, window, cx| {
                let Some((mut bar, press)) = overlay else { return };
                if thumb_only {
                    // Base ends a drag only on a left release, which a pointer grab or a Wayland leave can swallow.
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                        if phase.capture() && held.held.get() && !event.dragging() {
                            held.held.set(false);
                            held.lost.set(held.lost.get() + 1);
                            inner.end_drag();
                            window.refresh();
                        }
                    });
                }
                if let Some((hitbox, on_press)) = press {
                    // A shown bar takes the press and stops it in the bubble
                    // phase; a hidden one lets it through to the content
                    // under the track. This listener bubbles after the bar's,
                    // so reaching it means the bar did not take the press.
                    let on_press: Rc<TrackPress> = Rc::new(on_press);
                    let pending = Rc::new(Cell::new(false));
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        if phase.bubble() {
                            pending.set(false);
                        } else if event.button == MouseButton::Left && hitbox.is_hovered(window) {
                            pending.set(true);
                            let (pending, on_press, event) = (pending.clone(), on_press.clone(), event.clone());
                            window.defer(cx, move |window, cx| {
                                if pending.replace(false) {
                                    on_press(&event, window, cx);
                                }
                            });
                        }
                    });
                }
                bar.paint(window, cx);
            },
        )
        .absolute()
    }
}

/// Mirrors gpui-base's private ThumbGeometry and thumb hit area; keep in step with it.
fn thumb_bounds(viewport: Bounds<Pixels>, content: Pixels, offset: Pixels) -> Bounds<Pixels> {
    let track = viewport.size.height.as_f32();
    let content = content.as_f32();
    let length = (track / content * track).max(scrollbar_style::MIN_LENGTH).min(track);
    let inset = THUMB_INSET.as_f32().min(length / 2.0);
    let progress = (-offset.as_f32() / (content - track)).clamp(0.0, 1.0);
    let top = viewport.top() + px(inset + progress * (track - length));
    Bounds::new(point(viewport.right() - THUMB_INSET - TRACK_WIDTH, top), size(TRACK_WIDTH, px(length - 2.0 * inset)))
}

/// Base's thumb drag as the overlay sees it: whether one is held, and how many lost their release.
#[derive(Default)]
struct Drag {
    held: Cell<bool>,
    lost: Cell<u64>,
}

/// A handle that records whether base is dragging its thumb.
#[derive(Clone)]
struct Tracked<H> {
    inner: H,
    drag: Rc<Drag>,
}

impl<H: ScrollbarHandle> ScrollbarHandle for Tracked<H> {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.inner.viewport_bounds()
    }

    fn offset(&self) -> gpui_kit::Point<Pixels> {
        self.inner.offset()
    }

    fn set_offset(&self, offset: gpui_kit::Point<Pixels>) {
        self.inner.set_offset(offset);
    }

    fn content_size(&self) -> gpui_kit::Size<Pixels> {
        self.inner.content_size()
    }

    fn start_drag(&self) {
        self.drag.held.set(true);
        self.inner.start_drag();
    }

    fn end_drag(&self) {
        self.drag.held.set(false);
        self.inner.end_drag();
    }
}

pub(super) struct ThumbColors {
    idle: Hsla,
    active: Hsla,
}

impl ThumbColors {
    pub(super) fn new(theme: &Theme) -> Self {
        Self { idle: scrollbar_style::thumb_color(theme), active: alpha(theme.text, 0.7) }
    }

    fn apply(self, bar: Scrollbar) -> Scrollbar {
        // Match the palette's quiet thumb. Hover mode hides the bar at rest,
        // shows it while the content moves, and reveals it when the pointer
        // reaches the track so it can be grabbed. The track stays fixed
        // when the thumb widens, so nearby content never moves.
        bar.mode(ScrollbarMode::Hover).styles(|styles| {
            styles
                .track(|s| s.width(TRACK_WIDTH).bg(transparent_black()))
                .thumb(|s| {
                    s.bg(self.idle)
                        .width(scrollbar_style::WIDTH)
                        .radius(scrollbar_style::RADIUS)
                        .inset(THUMB_INSET)
                        .min_length(px(scrollbar_style::MIN_LENGTH))
                })
                .thumb_hover(|s| s.width(scrollbar_style::HOVER_WIDTH).bg(self.active))
                .thumb_active(|s| s.width(scrollbar_style::HOVER_WIDTH).bg(self.active))
        })
    }
}

pub(super) fn region(
    viewport: Stateful<Div>,
    theme: &Theme,
    on_press: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> ScrollRegion {
    let id = Element::id(&viewport).expect("Settings scroll region id");
    ScrollRegion { id, viewport, colors: ThumbColors::new(theme), on_press: Box::new(on_press) }
}

#[derive(IntoElement)]
pub(super) struct ScrollRegion {
    id: ElementId,
    viewport: Stateful<Div>,
    colors: ThumbColors,
    on_press: TrackPress,
}

impl RenderOnce for ScrollRegion {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = window.use_keyed_state((self.id.clone(), "handle"), cx, |_, _| ScrollHandle::new()).read(cx);
        let mut bar = Overlay::new(handle, ScrollbarAxis::Vertical, self.colors).id((self.id, "thumb"));
        bar.on_press = Some(self.on_press);
        // GPUI measures all direct children of the viewport for overflow,
        // including absolute children. Keep the overlay outside that measurement.
        div().relative().child(crate::kinetic::list(self.viewport.track_scroll(handle), handle)).child(bar)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestApp;

    use super::{follow_motion, install};
    use crate::{
        motion::{Style, SystemMotion},
        settings::AnimationStyle,
        workspace::tests::test_workspace_child,
    };

    #[test]
    fn app_scrollbars_follow_the_desktop_without_a_workspace() {
        if !test_workspace_child(module_path!(), "app_scrollbars_follow_the_desktop_without_a_workspace", |child, _| {
            child.env_remove("REX_GUI_MOTION");
        }) {
            return;
        }

        let mut app = TestApp::new();
        app.update(|cx| {
            gpui_kit::init(cx);
            install(cx);
            follow_motion(AnimationStyle::Natural, cx);
        });
        for (system, reduced) in [(Style::Natural, false), (Style::Off, true), (Style::Natural, false)] {
            app.update(|cx| cx.set_global(SystemMotion(system)));
            app.read(|cx| assert_eq!(cx.reduce_motion(), reduced, "system motion: {system:?}"));
        }
    }
}
