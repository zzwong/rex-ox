use std::{
    collections::{BTreeMap, HashSet},
    rc::Rc,
};

use gpui_kit::{prelude::*, *};
use serde_json::json;

use super::{CARD_PADDING, control_label, secondary};
use crate::{
    settings::Settings,
    settings_window::{
        kit,
        model::{custom_theme_names, load_all_themes},
        pages_core::{STRIP_GROUP_GAP, STRIP_HAIRLINE_W, STRIP_TILE_GAP, strip_groups, strip_offset_by},
    },
    theme::{Theme, color},
    workspace::{Command, Workspace},
};

// Reserve the kit thumbnail's preview and label height plus the group label and gap.
const STRIP_HEIGHT: f32 = 139.0;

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
    if data.effective_dark(system_dark) {
        (true, "client.setting.themes.dark.palette")
    } else {
        (false, "client.setting.themes.light.palette")
    }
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
            let mut strip = div()
                .id(if dark { "onboarding-dark-strip" } else { "onboarding-light-strip" })
                .w_full()
                .min_w_0()
                .h_full()
                .px(px(CARD_PADDING))
                .overflow_x_scroll()
                .track_scroll(&scroll)
                // A wheel over a long strip scrolls it sideways, not the page behind it.
                .on_scroll(move |_, _, cx| {
                    if scroll.max_offset().x > px(0.0) {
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
                        .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child(group.label))
                        .child(div().flex().items_start().gap(px(STRIP_TILE_GAP)).children(tiles)),
                );
            }
            strip.into_any_element()
        } else {
            div()
                .pl(px(CARD_PADDING))
                .text_size(px(12.0))
                .text_color(color(theme.muted))
                .child("Loading themes…")
                .into_any_element()
        };
        let choose = secondary(
            "onboarding-choose-theme",
            "Choose Theme",
            theme,
            cx.listener(|ws, _, window, cx| ws.command_in(Command::ChooseTheme, window, cx)),
        );
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(control_label(theme, "Theme"))
            // Clip at the card edges while keeping the insets at the ends of the scroll range.
            .child(crate::bounds::watching(
                div().mx(px(-CARD_PADDING)).min_w_0().h(px(STRIP_HEIGHT)).child(strip),
                "onboarding-theme-strip",
            ))
            .child(crate::bounds::watching(div().self_start().child(choose), "onboarding-choose-theme"))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use ::gpui::TestAppContext;

    use super::*;
    use crate::{settings::ColorScheme, settings_window::model::load_theme_files};

    const LIGHT: &str = "background = #fafafa\nforeground = #111111\n";
    const DARK: &str = "background = #111111\nforeground = #fafafa\n";
    const SECOND_TILE_X: f32 = kit::THEME_TILE_W + 2.0 * STRIP_GROUP_GAP + STRIP_HAIRLINE_W;

    fn fixtures(dir: &Path) -> Catalog {
        let files = fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name().into_string().unwrap(), entry.path())
            })
            .collect();
        let (light, dark, labels) = load_theme_files(files, None);
        Catalog::new(light, dark, labels, HashSet::new())
    }

    fn selected(slot: &ThemeSlot) -> Vec<&str> {
        slot.themes.iter().filter(|t| slot.is_selected(&t.name)).map(|t| t.name.as_str()).collect()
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
