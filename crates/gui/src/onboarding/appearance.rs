use std::{
    collections::{BTreeMap, HashSet},
    rc::Rc,
};

use gpui_kit::{prelude::*, *};
use serde_json::json;

use super::{CARD_PADDING, card_button, section_label};
use crate::{
    scrollbars,
    settings::Settings,
    settings_window::{
        kit::{self, ButtonStyle},
        model::{custom_theme_names, load_all_themes},
        themes_page::{STRIP_GROUP_GAP, STRIP_HAIRLINE_W, STRIP_TILE_GAP, strip_groups, strip_offset_by},
    },
    theme::{Theme, color},
    workspace::{Command, Workspace},
};

// Round the thumbnail, group label and gap up to a whole pixel before adding the track.
const STRIP_HEIGHT: Pixels = px(142.0 + scrollbars::TRACK_WIDTH_PX);

#[derive(Default)]
pub(crate) struct ThemeStrip(CatalogState);

#[derive(Default)]
enum CatalogState {
    #[default]
    Unloaded,
    Loading(Rc<()>),
    Ready(Box<Catalog>),
}

impl ThemeStrip {
    pub(super) fn reset(&mut self) {
        self.0 = CatalogState::Unloaded;
    }

    fn begin_load(&mut self) -> Option<Rc<()>> {
        if !matches!(self.0, CatalogState::Unloaded) {
            return None;
        }
        let load = Rc::new(());
        self.0 = CatalogState::Loading(load.clone());
        Some(load)
    }

    fn complete_load(&mut self, load: &Rc<()>, catalog: Catalog) -> bool {
        // A result from before a reset must not replace the new walkthrough's catalog.
        if !matches!(&self.0, CatalogState::Loading(active) if Rc::ptr_eq(active, load)) {
            return false;
        }
        self.0 = CatalogState::Ready(Box::new(catalog));
        true
    }

    /// Takes the previews of a newer scan and keeps the scroll position.
    pub(crate) fn reread(
        &mut self,
        light: &[Theme],
        dark: &[Theme],
        labels: &BTreeMap<String, String>,
        custom: &HashSet<String>,
    ) {
        let Some(catalog) = self.catalog() else { return };
        (catalog.light.themes, catalog.dark.themes) = (light.to_vec(), dark.to_vec());
        (catalog.labels, catalog.custom) = (labels.clone(), custom.clone());
    }

    fn catalog(&mut self) -> Option<&mut Catalog> {
        match &mut self.0 {
            CatalogState::Ready(catalog) => Some(catalog),
            _ => None,
        }
    }
}

struct Catalog {
    light: ThemeSlot,
    dark: ThemeSlot,
    labels: BTreeMap<String, String>,
    custom: HashSet<String>,
}

impl Catalog {
    fn new(light: Vec<Theme>, dark: Vec<Theme>, labels: BTreeMap<String, String>, custom: HashSet<String>) -> Self {
        Self { light: ThemeSlot::new(light), dark: ThemeSlot::new(dark), labels, custom }
    }

    fn select(&mut self, dark: bool, saved: &str) -> (&ThemeSlot, &HashSet<String>, &BTreeMap<String, String>) {
        let slot = if dark { &mut self.dark } else { &mut self.light };
        slot.select(saved, &self.custom);
        (slot, &self.custom, &self.labels)
    }
}

struct ThemeSlot {
    themes: Vec<Theme>,
    selected: Option<String>,
    scroll: ScrollHandle,
}

impl ThemeSlot {
    fn new(themes: Vec<Theme>) -> Self {
        Self { themes, selected: None, scroll: ScrollHandle::new() }
    }

    fn select(&mut self, saved: &str, custom: &HashSet<String>) {
        if self.selected.as_deref() != Some(saved) {
            let x = strip_offset_by(&self.themes, saved, |name| custom.contains(name));
            let left = px(CARD_PADDING + x) + self.scroll.offset().x;
            if left < px(0.0) || left + px(kit::THEME_TILE_W) > self.scroll.bounds().size.width {
                self.scroll.set_offset(point(px(-x), px(0.0)));
            }
            self.selected = Some(saved.to_owned());
        }
    }

    fn is_selected(&self, name: &str) -> bool {
        self.selected.as_deref() == Some(name)
    }
}

fn palette_slot(data: &Settings, system_dark: bool) -> (bool, &'static str) {
    let dark = data.effective_dark(system_dark);
    (dark, crate::setting_actions::theme_action(dark))
}

impl Workspace {
    pub(super) fn appearance_themes(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if let Some(load) = self.onboarding_themes.begin_load() {
            cx.spawn(async move |this, cx| {
                let (light, dark, labels, custom) = cx
                    .background_executor()
                    .spawn(async {
                        let (light, dark, labels) = load_all_themes();
                        let custom = custom_theme_names(&light, &dark);
                        (light, dark, labels, custom)
                    })
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.onboarding_themes.complete_load(&load, Catalog::new(light, dark, labels, custom)) {
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        let selected = self.saved_theme_name();
        let strip = if let Some(catalog) = self.onboarding_themes.catalog() {
            let (dark, action) = palette_slot(&self.settings, self.system_dark);
            let (slot, custom, labels) = catalog.select(dark, &selected);
            let scroll = slot.scroll.clone();
            let wheel_scroll = scroll.clone();
            let strip_id = if dark { "onboarding-dark-strip" } else { "onboarding-light-strip" };
            let mut strip = div()
                .id(strip_id)
                .w_full()
                .min_w_0()
                .h_full()
                .px(px(CARD_PADDING))
                .pb(scrollbars::TRACK_WIDTH)
                .overflow_x_scroll()
                .track_scroll(&scroll)
                // A wheel over a long strip scrolls it sideways, not the page behind it.
                .on_scroll(move |_, _, cx| {
                    if wheel_scroll.max_offset().x > px(0.0) {
                        cx.stop_propagation();
                    }
                })
                .flex()
                .items_start()
                .gap(px(STRIP_GROUP_GAP));
            for (i, group) in strip_groups(&slot.themes, |name| custom.contains(name)).enumerate() {
                if i > 0 {
                    strip = strip.child(
                        div().w(px(STRIP_HAIRLINE_W)).h(px(64.0)).mt(px(28.0)).flex_shrink_0().bg(kit::hairline(theme)),
                    );
                }
                let tiles = group.tiles.into_iter().map(|preview| {
                    let name = &preview.name;
                    let id = SharedString::from(format!("onboarding-theme-{name}"));
                    let label = labels.get(name).map_or(name.as_str(), String::as_str);
                    let command = Command::Setting(action, Some(json!(name)));
                    crate::bounds::watching(
                        kit::theme_thumbnail(
                            id.clone(),
                            preview,
                            label,
                            slot.is_selected(name),
                            theme,
                            cx.listener(move |ws, _, window, cx| ws.command_in(command.clone(), window, cx)),
                        ),
                        id,
                    )
                });
                strip = strip.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .flex_shrink_0()
                        .child(section_label(theme, group.label))
                        .child(div().flex().items_start().gap(px(STRIP_TILE_GAP)).children(tiles)),
                );
            }
            div()
                .relative()
                .size_full()
                .min_w_0()
                .child(strip)
                .child(scrollbars::horizontal(&scroll, theme).id((ElementId::from(strip_id), "thumb")))
                .into_any_element()
        } else {
            div()
                .pl(px(CARD_PADDING))
                .text_size(px(12.0))
                .text_color(color(theme.muted))
                .child("Loading themes…")
                .into_any_element()
        };
        let choose = kit::button(
            "onboarding-choose-theme",
            "Choose Theme…",
            ButtonStyle::Neutral,
            true,
            theme,
            cx.listener(|ws, _, window, cx| ws.command_in(Command::ChooseTheme, window, cx)),
        );
        // The strip runs to the card's edges, which clip it, and keeps the
        // insets at the ends of its scroll range.
        div()
            .w_full()
            .py(px(CARD_PADDING))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(crate::bounds::watching(div().min_w_0().h(STRIP_HEIGHT).child(strip), "onboarding-theme-strip"))
            .child(div().px(px(CARD_PADDING)).flex().child(card_button(choose, "onboarding-choose-theme")))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use ::gpui::TestAppContext;

    use super::*;
    use crate::{
        scrollbar_style,
        settings::{ColorScheme, ToolbarLayout},
        settings_window::model::load_theme_files,
        workspace::tests::{
            focused_pane_view, mark_test_attached, show_test_session, show_test_snapshot,
            with_test_native_input_workspace,
        },
    };

    const LIGHT: &str = "background = #fafafa\nforeground = #111111\n";
    const DARK: &str = "background = #111111\nforeground = #fafafa\n";
    const SECOND_TILE_X: f32 = kit::THEME_TILE_W + 2.0 * STRIP_GROUP_GAP + STRIP_HAIRLINE_W;

    fn fixtures(dir: &Path) -> Catalog {
        let files = fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name().into_string().unwrap(), crate::themes::Listed::File(entry.path()))
            })
            .collect();
        let (light, dark, labels) = load_theme_files(files, None);
        Catalog::new(light, dark, labels, HashSet::new())
    }

    fn selected(slot: &ThemeSlot) -> Vec<&str> {
        slot.themes.iter().filter(|t| slot.is_selected(&t.name)).map(|t| t.name.as_str()).collect()
    }

    #[::core::prelude::v1::test]
    fn a_scan_for_settings_refreshes_the_previews() {
        let name = "a_scan_for_settings_refreshes_the_previews";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            let nord = |themes: &[Theme]| themes.iter().find(|theme| theme.name == "Nord").cloned();
            let fresh = crate::themes::load("Nord").unwrap();
            workspace
                .update(cx, |ws, window, cx| {
                    show_appearance_step(ws);
                    let stale = Theme { bg: fresh.bg ^ 0xff, ..fresh.clone() };
                    let catalog = Catalog::new(Vec::new(), vec![stale], BTreeMap::new(), HashSet::new());
                    catalog.dark.scroll.set_offset(point(px(-40.0), px(0.0)));
                    ws.onboarding_themes.0 = CatalogState::Ready(Box::new(catalog));
                    ws.open_settings(Some(crate::settings_window::Section::Themes), window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            workspace
                .update(cx, |ws, _, _| {
                    let catalog = ws.onboarding_themes.catalog().unwrap();
                    assert_eq!(nord(&catalog.dark.themes), Some(fresh));
                    assert_eq!(catalog.dark.scroll.offset().x, px(-40.0));
                })
                .unwrap();
        });
    }

    #[::core::prelude::v1::test]
    fn strip_uses_the_effective_scheme() {
        let mut data = Settings::default();
        for (scheme, system_dark, wants_dark) in [
            (ColorScheme::Auto, false, false),
            (ColorScheme::Auto, true, true),
            (ColorScheme::Light, true, false),
            (ColorScheme::Dark, false, true),
        ] {
            data.color_scheme = scheme;
            let (dark, action) = palette_slot(&data, system_dark);
            assert_eq!(dark, wants_dark);
            let mode = if wants_dark { "dark" } else { "light" };
            assert_eq!(action, format!("client.setting.themes.{mode}.palette"));
        }
    }

    #[::core::prelude::v1::test]
    fn each_slot_selects_its_saved_tile_and_scrolls_only_when_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Light Fixture"), LIGHT).unwrap();
        fs::write(dir.path().join("Dark Fixture"), DARK).unwrap();
        let mut catalog = fixtures(dir.path());
        let (dark, _, _) = catalog.select(true, "Kiln");
        assert_eq!(selected(dark), ["Kiln"]);
        dark.scroll.set_offset(point(px(-70.0), px(0.0)));
        let (light, _, _) = catalog.select(false, "Light Fixture");
        assert_eq!(selected(light), ["Light Fixture"]);
        assert_eq!(light.scroll.offset().x, px(-SECOND_TILE_X));
        assert_eq!(catalog.select(true, "Kiln").0.scroll.offset().x, px(-70.0));
        let (dark, _, _) = catalog.select(true, "Dark Fixture");
        assert_eq!(selected(dark), ["Dark Fixture"]);
        assert_eq!(dark.scroll.offset().x, px(-SECOND_TILE_X));
        assert_eq!(selected(catalog.select(false, "Light Fixture").0), ["Light Fixture"]);
    }

    #[::core::prelude::v1::test]
    fn visible_tile_selection_keeps_the_scroll_offset() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["First", "Middle", "Third", "Z Last"] {
            fs::write(dir.path().join(name), DARK).unwrap();
        }
        let mut catalog = fixtures(dir.path());
        let scroll = catalog.select(true, "Kiln").0.scroll.clone();
        struct Viewport(ScrollHandle);
        impl Render for Viewport {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().pl(px(50.0)).child(
                    div()
                        .id("test-strip")
                        .w(px(400.0))
                        .h(px(100.0))
                        .px(px(CARD_PADDING))
                        .overflow_x_scroll()
                        .track_scroll(&self.0)
                        .child(div().w(px(800.0))),
                )
            }
        }
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|_, _| Viewport(scroll.clone()));
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        assert_eq!(scroll.bounds().size.width, px(400.0));
        scroll.set_offset(point(px(-100.0), px(0.0)));
        let (slot, _, _) = catalog.select(true, "Middle");
        assert_eq!(selected(slot), ["Middle"]);
        assert_eq!(scroll.offset().x, px(-100.0));
        let (slot, _, _) = catalog.select(true, "Z Last");
        assert_eq!(selected(slot), ["Z Last"]);
        assert_eq!(scroll.offset().x, px(-(SECOND_TILE_X + 3.0 * (kit::THEME_TILE_W + STRIP_TILE_GAP))));
    }

    fn show_appearance_step(ws: &mut Workspace) {
        show_test_session(ws, "lab-appearance");
        let mut snapshot = focused_pane_view(crate::onboarding::FLAVOR);
        let layer = &mut snapshot["windows"][0]["layers"][0];
        layer["kind"] = json!("tiled");
        layer["layout"] = json!({"block_id": "b1"});
        show_test_snapshot(ws, snapshot);
        mark_test_attached(ws);
        ws.onboarding_steps.insert("b1".into(), "appearance".into());
    }

    #[::core::prelude::v1::test]
    fn appearance_theme_strips_show_overflow_drag_and_route_wheel_in_both_slots() {
        let name = "appearance_theme_strips_show_overflow_drag_and_route_wheel_in_both_slots";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(820.0), px(440.0)));
            workspace
                .update(cx, |ws, _, _| {
                    show_appearance_step(ws);
                    ws.settings.toolbar_layout = ToolbarLayout::Above;
                })
                .unwrap();

            let wheel = |cx: &mut VisualTestContext, position, dy| {
                cx.simulate_event(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
                    ..Default::default()
                });
            };
            for (scheme, is_dark) in [(ColorScheme::Light, false), (ColorScheme::Dark, true)] {
                for count in [1, 12] {
                    let themes = |dark| {
                        (0..count)
                            .map(|i| {
                                let mut theme = Theme::for_appearance(dark);
                                theme.name = format!("Lab Theme {i:02}");
                                theme
                            })
                            .collect()
                    };
                    let (strip, ink) = workspace
                        .update(cx, |ws, _, cx| {
                            ws.settings.color_scheme = scheme;
                            let catalog = Catalog::new(themes(false), themes(true), BTreeMap::new(), HashSet::new());
                            let slot = if is_dark { &catalog.dark } else { &catalog.light };
                            let strip = slot.scroll.clone();
                            ws.onboarding_themes.0 = CatalogState::Ready(Box::new(catalog));
                            cx.notify();
                            (strip, scrollbar_style::thumb_color(&ws.interface_theme()))
                        })
                        .unwrap();
                    let sample = |cx: &mut VisualTestContext| {
                        cx.update(|window, cx| {
                            window.draw(cx).clear(cx);
                            let scale = window.scale_factor();
                            window
                                .painted_quads()
                                .into_iter()
                                .find(|q| {
                                    q.bounds.size.height == scrollbar_style::WIDTH.scale(scale)
                                        && q.background.as_solid() == Some(ink)
                                })
                                .map(|q| q.bounds.center().map(|p| px(p.0 / scale)))
                        })
                    };
                    sample(cx);
                    sample(cx);
                    let page_header = point(px(410.0), px(115.0));
                    wheel(cx, page_header, 1000.0);
                    sample(cx);
                    let initial_top = strip.bounds().top();
                    wheel(cx, page_header, -1000.0);
                    sample(cx);
                    let scrolled = strip.bounds();
                    let edge = point(scrolled.center().x, scrolled.bottom() - px(2.0));
                    cx.simulate_mouse_move(edge, None, Default::default());
                    let thumb = sample(cx);
                    assert!(scrolled.top() < initial_top, "the vertical page scroll must have room to move");
                    let overflowing = count > 1;
                    assert_eq!(strip.max_offset().x > px(0.0), overflowing);
                    assert_eq!(thumb.is_some(), overflowing, "horizontal scrollbar visibility for {scheme:?}");

                    if let Some(from) = thumb {
                        // The first group's bottom is the bottom of its row of theme tiles.
                        let tile_bottom = strip.bounds_for_item(0).expect("the first theme group").bottom();
                        let track_top = strip.bounds().bottom() - scrollbars::TRACK_WIDTH;
                        assert!(
                            tile_bottom <= track_top,
                            "theme name bottom {tile_bottom:?} must not enter the track at {track_top:?}"
                        );
                        let to = from + point(px(80.0), px(0.0));
                        cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
                        assert_eq!(strip.offset().x, px(0.0));
                        cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
                        cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
                        assert!(strip.offset().x < px(-20.0), "dragging the thumb scrolls horizontally");
                        sample(cx);
                        assert_eq!(strip.bounds().top(), scrolled.top(), "the page must stay still during thumb drag");
                    }

                    let x = strip.offset().x;
                    wheel(cx, scrolled.center(), 20.0);
                    sample(cx);
                    if overflowing {
                        assert!(strip.offset().x > x, "wheel input scrolls an overflowing strip sideways");
                        assert_eq!(strip.bounds().top(), scrolled.top(), "the page must stay still");
                    } else {
                        assert_eq!(strip.offset().x, px(0.0));
                        assert!(strip.bounds().top() > scrolled.top(), "a fitting strip passes the wheel to the page");
                    }
                }
            }
        });
    }

    #[::core::prelude::v1::test]
    fn narrow_appearance_page_keeps_theme_tiles_clear_of_the_vertical_track() {
        let name = "narrow_appearance_page_keeps_theme_tiles_clear_of_the_vertical_track";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(900.0), px(524.0)));
            let tile_bg = 0x345678;
            let (strip, ink) = workspace
                .update(cx, |ws, _, cx| {
                    show_appearance_step(ws);
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.settings.preserve_sidebar_width = true;
                    ws.settings.sidebar_width = 380.0;
                    ws.sidebar_open = true;
                    ws.motion = crate::motion::Style::Off;
                    ws.settings.color_scheme = ColorScheme::Dark;
                    let themes = (0..12)
                        .map(|i| {
                            let mut theme = Theme::for_appearance(true);
                            theme.name = format!("Lab Theme {i:02}");
                            theme.bg = tile_bg;
                            theme
                        })
                        .collect();
                    let catalog = Catalog::new(Vec::new(), themes, BTreeMap::new(), HashSet::new());
                    let strip = catalog.dark.scroll.clone();
                    ws.onboarding_themes.0 = CatalogState::Ready(Box::new(catalog));
                    cx.notify();
                    (strip, scrollbar_style::thumb_color(&ws.interface_theme()))
                })
                .unwrap();
            let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
            draw(cx);
            draw(cx);
            let initial = strip.bounds();
            cx.simulate_event(ScrollEvent {
                position: point(initial.center().x, px(120.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-1000.0))),
                ..Default::default()
            });
            draw(cx);
            let scrolled = strip.bounds();
            cx.simulate_mouse_move(point(scrolled.center().x, scrolled.bottom() - px(2.0)), None, Default::default());
            let thumb = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let scale = window.scale_factor();
                let quads = window.painted_quads();
                let is_thumb = |q: &Quad| q.background.as_solid() == Some(ink);
                assert!(
                    quads
                        .iter()
                        .filter(|q| is_thumb(q))
                        .any(|q| { q.bounds.size.height == scrollbar_style::WIDTH.scale(scale) }),
                    "the horizontal thumb must be visible"
                );
                quads
                    .iter()
                    .filter(|q| is_thumb(q))
                    .find(|q| q.bounds.size.width == scrollbar_style::WIDTH.scale(scale))
                    .expect("the vertical thumb must be visible")
                    .bounds
                    .center()
                    .map(|p| px(p.0 / scale))
            });
            let top = strip.bounds().top();
            assert!(top < initial.top(), "the page must scroll to show the theme strip");
            assert!(
                strip.bounds().size.width < px(super::super::APPEARANCE_WIDTH),
                "the sidebar must squeeze the card"
            );

            // Pan until a tile, not a gap, paints at the strip's clipped edge.
            let tile_edge = (0..40)
                .find_map(|i| {
                    strip.set_offset(point(px(-(i as f32) * 4.0), px(0.0)));
                    cx.update(|window, cx| {
                        window.draw(cx).clear(cx);
                        let scale = window.scale_factor();
                        window.painted_quads().iter().find_map(|q| {
                            if q.background.as_solid() != Some(color(tile_bg)) {
                                return None;
                            }
                            let from = point(strip.bounds().right() - px(2.0), px(q.bounds.center().y.0 / scale));
                            let hit = from.scale(scale);
                            (q.bounds.contains(&hit) && q.content_mask.bounds.contains(&hit)).then_some(from)
                        })
                    })
                })
                .expect("a painted tile must reach the strip's right edge");
            let drag_up = |cx: &mut VisualTestContext, from| {
                let to = from - point(px(0.0), px(70.0));
                cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
                cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
                cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
                draw(cx);
            };
            drag_up(cx, tile_edge);
            assert_eq!(strip.bounds().top(), top, "the vertical track must not take a press on the tile");
            drag_up(cx, thumb);
            assert!(strip.bounds().top() > top, "dragging the vertical thumb must scroll the page");
        });
    }

    #[::core::prelude::v1::test]
    fn a_theme_pick_is_named_only_for_the_mode_not_in_use() {
        let name = "a_theme_pick_is_named_only_for_the_mode_not_in_use";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            let strip = workspace
                .update(cx, |ws, _, cx| {
                    show_appearance_step(ws);
                    ws.motion = crate::motion::Style::Off;
                    ws.settings.color_scheme = ColorScheme::Dark;
                    let themes = ["Kiln", "Nord"].map(|name| crate::themes::load(name).unwrap()).into();
                    let catalog = Catalog::new(Vec::new(), themes, BTreeMap::new(), HashSet::new());
                    let strip = catalog.dark.scroll.clone();
                    ws.onboarding_themes.0 = CatalogState::Ready(Box::new(catalog));
                    ws.toast = None;
                    cx.notify();
                    strip
                })
                .unwrap();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            // Children are the Default group, a hairline and the Built-in group.
            let nord = strip.bounds_for_item(2).unwrap().center();
            cx.simulate_mouse_down(nord, MouseButton::Left, Default::default());
            cx.simulate_mouse_up(nord, MouseButton::Left, Default::default());
            workspace
                .update(cx, |ws, window, cx| {
                    assert_eq!(ws.settings.explicit_theme(true), Some("Nord"));
                    assert!(ws.toast.is_none(), "the window already shows the pick");
                    let action = crate::setting_actions::theme_action;
                    let mut pick = |ws: &mut Workspace, dark, name: &str| {
                        ws.command_in(Command::Setting(action(dark), Some(json!(name))), window, cx);
                        ws.toast.take().map(|toast| (toast.text.to_string(), toast.danger))
                    };
                    assert_eq!(pick(ws, true, "Kiln"), None);
                    assert_eq!(pick(ws, false, "Paper"), Some(("Light Theme: Paper".to_owned(), false)));
                    let (_, danger) = pick(ws, true, "No Such Theme").expect("a failure always shows");
                    assert!(danger);
                    assert_eq!(ws.settings.explicit_theme(true), Some("Kiln"));
                    ws.settings.color_scheme = ColorScheme::Light;
                    assert_eq!(pick(ws, true, "Nord"), Some(("Dark Theme: Nord".to_owned(), false)));
                    ws.change_setting(action(false), Some(json!("Paper")), true, window, cx).unwrap();
                    let remote = ws.toast.take().expect("a remote action says what it changed");
                    assert_eq!(remote.text.as_ref(), "Light Theme: Paper");
                })
                .unwrap();
        });
    }

    #[::core::prelude::v1::test]
    fn catalog_is_empty_until_the_load_becomes_ready() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Light Fixture"), LIGHT).unwrap();
        let mut strip = ThemeStrip::default();
        let load = strip.begin_load().unwrap();
        assert!(strip.catalog().is_none());
        assert!(strip.begin_load().is_none());
        assert!(strip.complete_load(&load, fixtures(dir.path())));
        let (slot, _, labels) = strip.catalog().unwrap().select(false, "Light Fixture");
        assert_eq!(labels["Light Fixture"], "Light Fixture");
        assert_eq!(selected(slot), ["Light Fixture"]);
        assert!(strip.begin_load().is_none());
    }

    #[::core::prelude::v1::test]
    fn reset_drops_the_catalog_and_scroll_and_rejects_an_old_load() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Old Fixture"), DARK).unwrap();
        let mut strip = ThemeStrip::default();
        let load = strip.begin_load().unwrap();
        assert!(strip.complete_load(&load, fixtures(dir.path())));
        let slot = strip.catalog().unwrap().select(true, "Kiln").0;
        assert!(slot.themes.iter().any(|t| t.name == "Old Fixture"));
        slot.scroll.set_offset(point(px(-70.0), px(0.0)));
        strip.reset();
        assert!(strip.catalog().is_none());
        let stale_load = strip.begin_load().unwrap();
        let stale = fixtures(dir.path());
        strip.reset();
        fs::remove_file(dir.path().join("Old Fixture")).unwrap();
        fs::write(dir.path().join("New Fixture"), DARK).unwrap();
        let new_load = strip.begin_load().unwrap();
        assert!(!strip.complete_load(&stale_load, stale));
        assert!(strip.catalog().is_none());
        assert!(strip.complete_load(&new_load, fixtures(dir.path())));
        let (slot, _, _) = strip.catalog().unwrap().select(true, "New Fixture");
        assert!(!slot.themes.iter().any(|t| t.name == "Old Fixture"));
        assert_eq!(selected(slot), ["New Fixture"]);
        assert_eq!(slot.scroll.offset().x, px(-SECOND_TILE_X));
    }
}
