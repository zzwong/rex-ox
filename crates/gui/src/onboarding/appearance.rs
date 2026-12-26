use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashSet},
    rc::Rc,
};

use gpui_kit::{prelude::*, *};
use serde_json::json;

use super::{
    CARD_PADDING, CHOICE_GAP, SECTION_PADDING, section_label,
    steps::StepPage,
    stops::{Choices, RING, Stop},
    theme_row::{RowMotion, Want},
};
use crate::{
    scrollbars,
    settings::Settings,
    settings_window::{
        kit,
        model::{custom_theme_names, load_all_themes},
        themes_page::strip_groups,
    },
    theme::{Theme, color},
    themes::{CUSTOM_HINT, shared_labels},
    workspace::{Command, Workspace},
};

// The thumbnail and its label, rounded up to a whole pixel, above the track.
const STRIP_HEIGHT: Pixels = px(RING + 116.0 + scrollbars::TRACK_WIDTH_PX);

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

    /// Takes the previews of a newer scan and keeps each row where it is.
    pub(crate) fn reread(
        &mut self,
        light: &[Theme],
        dark: &[Theme],
        labels: &BTreeMap<String, String>,
        custom: &HashSet<String>,
    ) {
        let Some(catalog) = self.catalog() else { return };
        let new = Catalog::new(light.to_vec(), dark.to_vec(), labels.clone(), custom);
        (catalog.light.themes, catalog.dark.themes) = (new.light.themes, new.dark.themes);
        (catalog.labels, catalog.twins) = (new.labels, new.twins);
    }

    /// Puts the picked themes in the middle of their rows on the next draw, without motion.
    pub(super) fn place_picked(&mut self) {
        if let Some(catalog) = self.catalog() {
            for slot in [&catalog.light, &catalog.dark] {
                slot.row.borrow_mut().want = Want::Place;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn row_scroll(&mut self, dark: bool) -> Option<ScrollHandle> {
        self.catalog().map(|catalog| catalog.slot(dark).scroll.clone())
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
    /// The user's own themes that read the same as another.
    twins: BTreeSet<String>,
}

impl Catalog {
    fn new(light: Vec<Theme>, dark: Vec<Theme>, labels: BTreeMap<String, String>, custom: &HashSet<String>) -> Self {
        let shared = shared_labels(labels.values());
        let twin = |name: &&String| labels.get(*name).is_some_and(|label| shared.contains(label));
        let twins = custom.iter().filter(twin).cloned().collect();
        Self { light: ThemeSlot::new(&light, custom), dark: ThemeSlot::new(&dark, custom), labels, twins }
    }

    fn slot(&self, dark: bool) -> &ThemeSlot {
        if dark { &self.dark } else { &self.light }
    }
}

struct ThemeSlot {
    /// Every theme for this appearance, the user's own first.
    themes: Vec<Theme>,
    scroll: ScrollHandle,
    row: Rc<RefCell<RowMotion>>,
}

impl ThemeSlot {
    fn new(themes: &[Theme], custom: &HashSet<String>) -> Self {
        let themes =
            strip_groups(themes, |name| custom.contains(name)).flat_map(|group| group.tiles).cloned().collect();
        Self { themes, scroll: ScrollHandle::new(), row: Rc::new(RefCell::new(RowMotion::new())) }
    }
}

fn palette_slot(data: &Settings, system_dark: bool) -> (bool, &'static str) {
    let dark = data.effective_dark(system_dark);
    (dark, crate::setting_actions::theme_action(dark))
}

impl Workspace {
    fn pick_walkthrough_theme(
        &mut self,
        (dark, action): (bool, &'static str),
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.onboarding_themes.catalog().map(|catalog| catalog.slot(dark)) else { return };
        let Some(name) = slot.themes.get(index).map(|theme| json!(theme.name)) else { return };
        // The row may have been scrolled away from a theme that is already the saved one.
        slot.row.borrow_mut().want = Want::Travel;
        self.command_in(Command::Setting(action, Some(name)), window, cx);
    }

    pub(super) fn appearance_themes(&mut self, at: &StepPage, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if at.live
            && let Some(load) = self.onboarding_themes.begin_load()
        {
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
                    if ws.onboarding_themes.complete_load(&load, Catalog::new(light, dark, labels, &custom)) {
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        let saved = self.saved_theme_name();
        let motion = self.motion;
        let palette @ (dark, _) = palette_slot(&self.settings, self.system_dark);
        let ready = self.onboarding_themes.catalog().is_some_and(|catalog| !catalog.slot(dark).themes.is_empty());
        let stop = ready.then(|| self.stop("onboarding-themes", at, cx)).flatten();
        let strip = if let Some(catalog) = self.onboarding_themes.catalog() {
            let (catalog, slot) = (&*catalog, catalog.slot(dark));
            let (count, picked) = (slot.themes.len(), slot.themes.iter().position(|theme| theme.name == saved));
            slot.row.borrow_mut().aim(picked, stop.as_ref().is_some_and(Stop::arrived));
            let choices = Choices::new(stop, picked, count, move |i, ws: &mut Workspace, window, cx| {
                ws.pick_walkthrough_theme(palette, i, window, cx)
            });
            let scroll = slot.scroll.clone();
            let wheel_scroll = scroll.clone();
            let strip_id = if dark { "onboarding-dark-strip" } else { "onboarding-light-strip" };
            let strip = div()
                .id(strip_id)
                .w_full()
                .min_w_0()
                .h_full()
                .px(px(CARD_PADDING))
                .pt(px(RING))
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
                .gap(px(CHOICE_GAP))
                .children(slot.themes.iter().enumerate().map(|(i, preview)| {
                    let name = &preview.name;
                    let id = SharedString::from(format!("onboarding-theme-{name}"));
                    let label = catalog.labels.get(name).map_or(name.as_str(), String::as_str);
                    let tile = kit::hinted_theme_thumbnail(
                        id.clone(),
                        preview,
                        label,
                        catalog.twins.contains(name).then_some(CUSTOM_HINT),
                        picked == Some(i),
                        theme,
                        cx.listener(move |ws, _, window, cx| ws.pick_walkthrough_theme(palette, i, window, cx)),
                    );
                    crate::bounds::watching(choices.tile(i, tile, theme, cx), id)
                }));
            // It comes first so the row is laid out where this puts it.
            let (row, row_scroll, now) = (slot.row.clone(), scroll.clone(), at.now);
            let follow = canvas(
                move |bounds, window, _| {
                    if row.borrow_mut().step(&row_scroll, count, bounds.size.width.as_f32(), motion, now) {
                        window.request_animation_frame();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0();
            div()
                .relative()
                .size_full()
                .min_w_0()
                .child(follow)
                .child(crate::kinetic::horizontal(strip, &scroll))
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
        // The strip runs to the card's edges, which clip it, and keeps the insets at the ends of its scroll range.
        div()
            .w_full()
            .py(px(SECTION_PADDING))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(section_label(theme, "Theme").px(px(CARD_PADDING)))
            .child(crate::bounds::watching(
                div().mt(px(-RING)).min_w_0().h(STRIP_HEIGHT).child(strip),
                "onboarding-theme-strip",
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::*;
    use crate::{
        motion::Style,
        onboarding::{steps::tests::show_walkthrough, theme_row::centered},
        scrollbar_style,
        settings::{ColorScheme, ToolbarLayout},
        settings_window::model::load_theme_files,
        workspace::tests::with_test_native_input_workspace,
    };

    const LIGHT: &str = "background = #fafafa\nforeground = #111111\n";
    const DARK: &str = "background = #111111\nforeground = #fafafa\n";

    fn fixtures(dir: &Path) -> Catalog {
        let files = fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name().into_string().unwrap(), crate::themes::Listed::File(entry.path()))
            })
            .collect();
        let (light, dark, labels) = load_theme_files(files, None);
        Catalog::new(light, dark, labels, &HashSet::new())
    }

    #[::core::prelude::v1::test]
    fn a_scan_for_settings_refreshes_the_previews() {
        let name = "a_scan_for_settings_refreshes_the_previews";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            let nord = |themes: &[Theme]| themes.iter().find(|theme| theme.name == "Nord").cloned();
            let fresh = crate::themes::load("Nord").unwrap();
            workspace
                .update(cx, |ws, window, cx| {
                    show_walkthrough(ws, "appearance");
                    let stale = Theme { bg: fresh.bg ^ 0xff, ..fresh.clone() };
                    let catalog = Catalog::new(Vec::new(), vec![stale], BTreeMap::new(), &HashSet::new());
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
    fn the_row_holds_every_theme_the_picker_lists_with_the_users_own_first() {
        use crate::themes::Listed;
        let user = tempfile::tempdir().unwrap();
        fs::write(user.path().join("My Lab Theme"), DARK).unwrap();
        fs::write(user.path().join("My Lab Paper"), LIGHT).unwrap();
        let mut files = crate::themes::listing();
        for name in ["My Lab Theme", "My Lab Paper"] {
            files.insert(name.into(), Listed::File(user.path().join(name)));
        }
        let mut listed: Vec<String> = files.keys().cloned().chain(["Kiln".into(), "Paper".into()]).collect();
        let (light, dark, labels) = load_theme_files(files, Some(user.path()));
        let custom = ["My Lab Theme", "My Lab Paper"].map(String::from).into();
        let catalog = Catalog::new(light, dark, labels, &custom);
        assert_eq!(catalog.dark.themes[0].name, "My Lab Theme");
        assert_eq!(catalog.light.themes[0].name, "My Lab Paper");
        let mut held: Vec<String> =
            catalog.light.themes.iter().chain(&catalog.dark.themes).map(|t| t.name.clone()).collect();
        held.sort_unstable();
        listed.sort_unstable();
        listed.dedup();
        assert_eq!(held, listed);
    }

    #[::core::prelude::v1::test]
    fn a_picked_theme_scrolls_to_the_middle_and_then_the_window_rests() {
        let name = "a_picked_theme_scrolls_to_the_middle_and_then_the_window_rests";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1000.0), px(800.0)));
            let (scroll, names) = workspace
                .update(cx, |ws, _, cx| {
                    show_walkthrough(ws, "appearance");
                    ws.motion = Style::Snappy;
                    ws.settings = Settings::update_committed(|saved| saved.color_scheme = ColorScheme::Dark).unwrap();
                    let (light, mut dark, labels) = load_all_themes();
                    dark.truncate(12);
                    let catalog = Catalog::new(light, dark, labels, &HashSet::new());
                    let names: Vec<_> = catalog.dark.themes.iter().map(|theme| theme.name.clone()).collect();
                    let scroll = catalog.dark.scroll.clone();
                    ws.onboarding_themes.0 = CatalogState::Ready(Box::new(catalog));
                    cx.notify();
                    (scroll, names)
                })
                .unwrap();
            let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
            let step = |cx: &mut VisualTestContext| {
                let more = cx.update(|window, cx| window.simulate_next_frame(cx)) > 0;
                cx.background_executor.advance_clock(std::time::Duration::from_millis(16));
                draw(cx);
                more
            };
            let rest = |cx: &mut VisualTestContext| {
                let frames = (0..60).take_while(|_| step(cx)).count();
                assert!(frames < 60, "the window never comes to rest");
                frames
            };
            let tile = |i| scroll.bounds_for_item(i).unwrap().center() + scroll.offset();
            let saved = |cx: &mut VisualTestContext| workspace.update(cx, |ws, _, _| ws.saved_theme_name()).unwrap();
            draw(cx);
            draw(cx);
            let middle = |i| px(centered(i, names.len(), scroll.bounds().size.width.as_f32()));
            let opened = names.iter().position(|name| *name == saved(cx)).unwrap();
            assert_eq!(scroll.offset().x, middle(opened), "the step opens with the saved theme in view");
            rest(cx);

            let at = scroll.offset().x;
            let shown = |i: &usize| *i != opened && middle(*i) < at - px(50.0) && scroll.bounds().contains(&tile(*i));
            let next = (0..names.len()).find(shown).expect("a theme in view that isn't in the middle");
            cx.simulate_click(tile(next), Default::default());
            assert_eq!(saved(cx), names[next]);
            draw(cx);
            let first = scroll.offset().x;
            assert!(first < at && first > middle(next), "{first:?} must be on the way to {:?}", middle(next));
            let frames = (0..60).take_while(|_| scroll.offset().x != middle(next) && step(cx)).count();
            assert!((9..=12).contains(&frames), "170 ms at 60 Hz took {frames} frames");
            assert_eq!(scroll.offset().x, middle(next));
            rest(cx);

            // A press on a tile that is on its way holds the row, so the pick isn't lost.
            cx.simulate_click(tile(next + 1), Default::default());
            step(cx);
            step(cx);
            let (at, pressed) = (scroll.offset(), tile(next + 2));
            cx.simulate_mouse_down(pressed, MouseButton::Left, Default::default());
            (0..12).for_each(|_| assert!(step(cx)));
            assert_eq!(scroll.offset(), at, "the row moved from under the pointer");
            cx.simulate_mouse_up(pressed, MouseButton::Left, Default::default());
            assert_eq!(saved(cx), names[next + 2]);
            rest(cx);
            assert_eq!(scroll.offset().x, middle(next + 2));

            // The saved theme, scrolled partly out of the row.
            let edge = -scroll.bounds_for_item(next + 2).unwrap().center().x + scroll.bounds().left() + px(4.0);
            scroll.set_offset(point(edge, px(0.0)));
            draw(cx);
            cx.simulate_click(tile(next + 2), Default::default());
            assert_eq!(saved(cx), names[next + 2]);
            rest(cx);

            // Another window has saved a theme since, so the pick must reach the file even though it changes nothing here.
            Settings::update_committed(|on_disk| on_disk.theme_dark = Some(names[next].clone())).unwrap();
            cx.simulate_click(tile(next + 2), Default::default());
            assert_eq!(Settings::read_committed().unwrap().themes().name(true), names[next + 2]);
            assert_eq!(saved(cx), names[next + 2]);
            rest(cx);
            assert_eq!(scroll.offset().x, middle(next + 2), "picking the saved theme again brings it back");
        });
    }

    #[::core::prelude::v1::test]
    fn two_themes_that_read_the_same_say_which_is_the_users() {
        use crate::themes::Listed;
        let name = "two_themes_that_read_the_same_say_which_is_the_users";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1000.0), px(800.0)));
            let user = tempfile::tempdir().unwrap();
            let import = user.path().join("Ghostty: Nord");
            fs::write(&import, format!("{}\n{DARK}", crate::themes::IMPORT_MARKER)).unwrap();
            let mut files = crate::themes::listing();
            files.retain(|name, _| name == "Nord");
            assert_eq!(files.len(), 1);
            files.insert("Ghostty: Nord".into(), Listed::File(import));
            let (light, dark, labels) = load_theme_files(files, Some(user.path()));
            assert_eq!(labels["Ghostty: Nord"], labels["Nord"]);
            let catalog = Catalog::new(light, dark, labels, &["Ghostty: Nord".to_owned()].into());
            workspace
                .update(cx, |ws, _, _| {
                    show_walkthrough(ws, "appearance");
                    ws.settings.color_scheme = ColorScheme::Dark;
                    ws.onboarding_themes.0 = CatalogState::Ready(Box::new(catalog));
                })
                .unwrap();
            cx.simulate_accessibility_activation();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let tree = cx.update(|window, _| window.debug_a11y_tree_json().unwrap());
            let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
            let nodes = tree["nodes"].as_object().unwrap().values();
            let mut nord: Vec<_> = nodes
                .filter_map(|node| node["aria"]["label"].as_str().filter(|label| label.starts_with("Nord")))
                .collect();
            nord.sort_unstable();
            assert_eq!(nord, ["Nord", "Nord, Custom"]);
        });
    }

    #[::core::prelude::v1::test]
    fn appearance_theme_strips_show_overflow_drag_and_route_wheel_in_both_slots() {
        let name = "appearance_theme_strips_show_overflow_drag_and_route_wheel_in_both_slots";
        with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(820.0), px(440.0)));
            workspace
                .update(cx, |ws, _, _| {
                    show_walkthrough(ws, "appearance");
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
                            let catalog = Catalog::new(themes(false), themes(true), BTreeMap::new(), &HashSet::new());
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
                        let tile_bottom = strip.bounds_for_item(0).expect("the first theme").bottom();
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
                    show_walkthrough(ws, "appearance");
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
                    let catalog = Catalog::new(Vec::new(), themes, BTreeMap::new(), &HashSet::new());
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
                    show_walkthrough(ws, "appearance");
                    ws.motion = crate::motion::Style::Off;
                    ws.settings = Settings::update_committed(|saved| saved.color_scheme = ColorScheme::Dark).unwrap();
                    let themes = ["Kiln", "Nord"].map(|name| crate::themes::load(name).unwrap()).into();
                    let catalog = Catalog::new(Vec::new(), themes, BTreeMap::new(), &HashSet::new());
                    let strip = catalog.dark.scroll.clone();
                    ws.onboarding_themes.0 = CatalogState::Ready(Box::new(catalog));
                    ws.toast = None;
                    cx.notify();
                    strip
                })
                .unwrap();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let nord = strip.bounds_for_item(1).unwrap().center();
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
                    ws.settings = Settings::update_committed(|saved| saved.color_scheme = ColorScheme::Light).unwrap();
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
        let catalog = strip.catalog().unwrap();
        assert_eq!(catalog.labels["Light Fixture"], "Light Fixture");
        assert!(catalog.light.themes.iter().any(|t| t.name == "Light Fixture"));
        assert!(strip.begin_load().is_none());
    }

    #[::core::prelude::v1::test]
    fn reset_drops_the_catalog_and_scroll_and_rejects_an_old_load() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Old Fixture"), DARK).unwrap();
        let mut strip = ThemeStrip::default();
        let load = strip.begin_load().unwrap();
        assert!(strip.complete_load(&load, fixtures(dir.path())));
        let slot = &strip.catalog().unwrap().dark;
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
        let slot = &strip.catalog().unwrap().dark;
        assert!(!slot.themes.iter().any(|t| t.name == "Old Fixture"));
        assert!(slot.themes.iter().any(|t| t.name == "New Fixture"));
        assert_eq!(slot.scroll.offset().x, px(0.0));
        assert_eq!(slot.row.borrow().want, Want::Place);
    }
}
