//! The small window drawings that stand for a color scheme or a toolbar
//! layout, in Settings and in the walkthrough. Nobody needs to read the tabs.

use gpui_kit::{prelude::*, *};

use crate::{
    settings::{ColorScheme, ToolbarLayout},
    theme::{Theme, alpha, color},
};

const WALLPAPER: &str = "settings/wallpaper.svg";
const SCHEME_PREFIX: &str = "settings/scheme-";

const HEIGHT: f32 = 72.0;
const SCHEME_WIDTH: f32 = 104.0;
const LAYOUT_WIDTH: f32 = 112.0;
const CORNER: f32 = 9.0;
const PAD: f32 = 4.0;
const GAP: f32 = 3.0;
/// The upper pane's height against the lower ones'.
const UPPER: f32 = 1.1;

/// The drawings made here, by asset path.
pub(crate) fn svg(path: &str) -> Option<Vec<u8>> {
    if path == WALLPAPER {
        return Some(picture(LAYOUT_WIDTH, "").into_bytes());
    }
    let key = path.strip_prefix(SCHEME_PREFIX)?.strip_suffix(".svg")?;
    let scheme = ColorScheme::ALL.iter().find(|scheme| scheme.key() == key)?;
    let (light, dark) = (window_svg(&Theme::paper()), window_svg(&Theme::kiln()));
    let windows = match scheme {
        ColorScheme::Light => light,
        ColorScheme::Dark => dark,
        ColorScheme::Auto => {
            let (top, bottom) = (SCHEME_WIDTH * 0.58, SCHEME_WIDTH * 0.42);
            format!(
                r#"{light}<clipPath id="night"><path d="M{top} 0H{SCHEME_WIDTH}V{HEIGHT}H{bottom}Z"/></clipPath><g clip-path="url(#night)">{dark}</g>"#
            )
        }
    };
    Some(picture(SCHEME_WIDTH, &windows).into_bytes())
}

/// `content` over the wallpaper, lit from the top right in the icon's rust.
fn picture(width: f32, content: &str) -> String {
    let (x, across, down) = (width * 0.8, width * 1.2, HEIGHT * 1.4);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{HEIGHT}" viewBox="0 0 {width} {HEIGHT}"><defs><radialGradient id="rust" gradientUnits="userSpaceOnUse" cx="0" cy="0" r="1" gradientTransform="translate({x} 0) scale({across} {down})"><stop stop-color="#b4571f"/><stop offset=".45" stop-color="#5b2a14"/><stop offset="1" stop-color="#20130c"/></radialGradient></defs><rect width="{width}" height="{HEIGHT}" fill="url(#rust)"/>{content}</svg>"##
    )
}

fn window_svg(theme: &Theme) -> String {
    const X: f32 = 20.0;
    const Y: f32 = 14.0;
    let (w, h) = (SCHEME_WIDTH - 2.0 * X, HEIGHT - 2.0 * Y);
    let (inner_w, panes_h) = (w - 2.0 * PAD, h - 2.0 * PAD - GAP);
    let upper = panes_h * UPPER / (UPPER + 1.0);
    let (lower, half) = (panes_h - upper, (inner_w - GAP) / 2.0);
    let (left, top) = (X + PAD, Y + PAD);
    let (right, below) = (left + half + GAP, top + upper + GAP);
    let (bg, pane) = (theme.bg, theme.raised);
    let shadow = Y + 2.0;
    format!(
        r##"<rect x="{X}" y="{shadow}" width="{w}" height="{h}" rx="6" fill="#000" opacity=".22"/><rect x="{X}" y="{Y}" width="{w}" height="{h}" rx="5" fill="#{bg:06x}"/><g fill="#{pane:06x}"><rect x="{left}" y="{top}" width="{inner_w}" height="{upper}" rx="2.5"/><rect x="{left}" y="{below}" width="{half}" height="{lower}" rx="2.5"/><rect x="{right}" y="{below}" width="{half}" height="{lower}" rx="2.5"/></g>"##
    )
}

pub(crate) fn scheme(scheme: ColorScheme) -> AnyElement {
    let path = SharedString::from(format!("{SCHEME_PREFIX}{}.svg", scheme.key()));
    img(path).w(px(SCHEME_WIDTH)).h(px(HEIGHT)).rounded(px(CORNER)).into_any_element()
}

/// The window in the theme it has now, with its tabs where `layout` puts them.
pub(crate) fn layout(layout: ToolbarLayout, theme: &Theme) -> AnyElement {
    let pane = || div().flex_1().rounded(px(2.5)).bg(color(theme.raised));
    let panes = div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(GAP))
        .child(pane().flex_grow(UPPER))
        .child(div().flex_1().flex().gap(px(GAP)).child(pane()).child(pane()));
    let tabs = div()
        .flex_none()
        .flex()
        .text_size(px(6.0))
        .line_height(px(6.0))
        .text_color(color(theme.muted))
        .child(div().px(px(4.0)).py(px(2.0)).rounded(px(3.0)).bg(color(theme.raised)).child("Hay"));
    let (tabs, across) = if layout.has_sidebar() {
        let tabs = tabs.flex_col().items_start().w(px(24.0)).pt(px(2.0)).gap(px(4.0));
        (tabs.child(div().pl(px(4.0)).child("Barn")).child(div().pl(px(4.0)).child("Moo")), 20.0)
    } else {
        (tabs.items_center().gap(px(4.0)).child("Barn"), 28.0)
    };
    let last = layout.is_right() || layout.is_below();
    let (first, second) = if last { (panes, tabs) } else { (tabs, panes) };
    div()
        .relative()
        .w(px(LAYOUT_WIDTH))
        .h(px(HEIGHT))
        .child(img(WALLPAPER).size_full().rounded(px(CORNER)))
        .child(
            div()
                .absolute()
                .left(px(across))
                .right(px(across))
                .top(px(11.0))
                .bottom(px(11.0))
                .p(px(PAD))
                .rounded(px(5.0))
                .bg(color(theme.bg))
                .shadow(vec![BoxShadow {
                    color: alpha(0x000000, 0.35),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .flex()
                .gap(px(GAP))
                .when(!layout.has_sidebar(), |d| d.flex_col())
                .child(first)
                .child(second),
        )
        .into_any_element()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        settings::Settings,
        settings_window::{Page, Section, secondary_focus_tests::open_at},
    };

    /// Draws `window` until its pictures have loaded, and looks for each scheme's own and every layout's.
    pub(crate) fn assert_drawn(window: AnyWindowHandle, app: &mut TestApp) {
        let draw = |app: &mut TestApp| {
            app.update(|cx| {
                window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear(cx);
                        let of = |width| size(px(width), px(HEIGHT)).scale(window.scale_factor());
                        let sprites = window.painted_polychrome_sprites();
                        [SCHEME_WIDTH, LAYOUT_WIDTH].map(|width| {
                            let drawn = sprites.iter().filter(|sprite| sprite.bounds.size == of(width));
                            drawn.map(|sprite| sprite.tile.tile_id).collect::<Vec<_>>()
                        })
                    })
                    .unwrap()
            })
        };
        draw(app);
        draw(app);
        app.run_until_parked();
        let [mut schemes, layouts] = draw(app);
        schemes.dedup();
        assert_eq!((schemes.len(), layouts.len()), (ColorScheme::ALL.len(), ToolbarLayout::ALL.len()));
    }

    #[::core::prelude::v1::test]
    fn interface_settings_draw_every_choice() {
        let name = "interface_settings_draw_every_choice";
        crate::workspace::tests::with_test_clipboard_workspace(module_path!(), name, |_, app| {
            let settings = app.update(|cx| open_at(Page::Section(Section::Interface), Settings::default(), cx));
            assert_drawn(settings.into(), app);
        });
    }
}
