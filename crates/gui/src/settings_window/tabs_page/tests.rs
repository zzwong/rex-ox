use std::sync::Arc;

use gpui_kit::{AppContext, Context, IntoElement, NoopTextSystem, Render, TestApp, Window, px, size};

use super::{Settings, TabIconColor, Theme, kit, tab_icon_preview};
use crate::settings::ToolbarLayout;
use crate::{
    icons::AppIcons,
    toolbar::{TAB_ICON, TAB_ICON_HEIGHT, stack_step, tab_icons_width},
};

struct TabIconPreview(Settings);

impl Render for TabIconPreview {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tab_icon_preview(&Theme::kiln(), &self.0, stack_step(window))
    }
}

#[test]
fn tab_icon_preview_paints_the_selected_number_of_icons() {
    let mut app = TestApp::with_text_system_and_assets(Arc::new(NoopTextSystem), Arc::new(AppIcons));
    let mut preview = app.open_window(|_, _| {
        TabIconPreview(Settings { show_tab_icons: 0, tab_icon_color: TabIconColor::Always, ..Settings::default() })
    });
    let theme = Theme::kiln();
    for (layout, setting, count, logos) in [
        (ToolbarLayout::Above, 0, 0, 0),
        (ToolbarLayout::Above, 1, 1, 1),
        (ToolbarLayout::Above, 3, 3, 2),
        (ToolbarLayout::Above, 5, 5, 2),
        (ToolbarLayout::Left, 5, 3, 2),
        (ToolbarLayout::Left, 0, 0, 0),
    ] {
        preview.update(|preview, _, cx| {
            preview.0.toolbar_layout = layout;
            preview.0.show_tab_icons = setting;
            cx.notify();
        });
        // The first paint queues the Git logo before we inspect the settled scene.
        preview.draw();
        app.run_until_parked();
        app.update(|cx| {
            cx.update_window(preview.handle().into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let quads = window.painted_quads();
                let tabs = [kit::control_hover(&theme), kit::control_bg(&theme)].map(|fill| {
                    quads.iter().find(|quad| quad.background.as_solid() == Some(fill)).expect("sample tab").bounds
                });
                assert!(tabs[0].right() < tabs[1].left(), "active tab first");
                assert_eq!(tabs[0].center().y, tabs[1].center().y, "samples share a row");
                let tile_size =
                    size(px(TAB_ICON), px(TAB_ICON_HEIGHT)).map(|v| window.pixel_snap(v)).scale(window.scale_factor());
                let mut tiles = Vec::new();
                for quad in quads {
                    if quad.bounds.size == tile_size && !tiles.contains(&quad.bounds) {
                        // Rounded tiles can emit several quads for the same bounds.
                        tiles.push(quad.bounds);
                    }
                }
                for tab in tabs {
                    let mut cards: Vec<_> = tiles.iter().filter(|tile| tab.contains(&tile.center())).collect();
                    cards.sort_unstable_by(|a, b| a.left().as_f32().total_cmp(&b.left().as_f32()));
                    assert_eq!(cards.len(), count);
                    if let [lead, .., rear] = cards.as_slice() {
                        // Each tile behind the lead sits one step right and up.
                        let step = f32::from(stack_step(window)) * window.scale_factor();
                        for pair in cards.windows(2) {
                            assert!(((pair[1].left() - pair[0].left()).as_f32() - step).abs() < 0.001);
                            assert!(((pair[0].top() - pair[1].top()).as_f32() - step).abs() < 0.001);
                        }
                        let width = tab_icons_width(count) * window.scale_factor();
                        assert!((rear.right() - lead.left()).as_f32() <= width + 0.001);
                    }
                }
                assert_eq!(window.painted_polychrome_sprites().len(), logos, "Git logos at count {count}");
            })
            .unwrap();
        });
    }
}
