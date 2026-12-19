use std::sync::Arc;

use gpui_kit::{AppContext, Context, IntoElement, NoopTextSystem, Render, TestApp, Window, px, size};

use super::{Settings, TabIconColor, Theme, ToolbarLayout, kit, strip_groups, strip_offset_by, tab_icon_preview};
use crate::{
    icons::AppIcons,
    toolbar::{TAB_ICON, TAB_ICON_HEIGHT, stack_step, tab_icons_width},
};

#[test]
fn quick_host_labels_distinguish_local_and_duplicate_names_without_exposing_addresses() {
    let mut settings = Settings::parse_json(&serde_json::json!({"remote_hosts":[
        {"id":"a", "name":"This Computer", "address":"ssh://private@alpha.invalid"},
        {"id":"b", "name":"Lab", "address":"https://beta.invalid"},
        {"id":"c", "name":"Lab", "address":"https://gamma.invalid"},
        {"id":"d", "name":"Lab", "address":"/private/a.sock"},
        {"id":"e", "name":"Lab", "address":"/private/b.sock"}
    ]}));
    let options = super::quick_host_options(&settings);
    let labels: Vec<_> = options.iter().map(|(_, label)| label.as_str()).collect();
    assert_eq!(labels[0], "This Computer");
    assert_eq!(labels[1], "This Computer · alpha.invalid");
    assert_eq!(labels[2], "Lab · beta.invalid");
    assert_eq!(labels[3], "Lab · gamma.invalid");
    assert_eq!(labels.iter().collect::<std::collections::HashSet<_>>().len(), labels.len());
    assert!(!labels.join(" ").contains("private"));
    settings.remote_hosts.reverse();
    let reordered = super::quick_host_options(&settings);
    assert!(options.iter().all(|option| reordered.contains(option)));
}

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

const CUSTOM: [&str; 3] = ["Custom A", "Custom B", "Custom C"];
const BUILT_IN: [&str; 3] = ["Built-in A", "Built-in B", "Built-in C"];

fn theme_list(custom_count: usize, built_in: &[&str]) -> Vec<Theme> {
    ["Default"]
        .iter()
        .chain(&CUSTOM[..custom_count])
        .chain(built_in)
        .map(|name| Theme { name: (*name).into(), ..Theme::kiln() })
        .collect()
}

fn custom(name: &str) -> bool {
    CUSTOM.contains(&name)
}

#[test]
fn strip_groups_put_custom_first_and_omit_empty_groups() {
    for count in [0, 1, 3] {
        for built_in in [&BUILT_IN[..], &[]] {
            let list = theme_list(count, built_in);
            let groups: Vec<_> = strip_groups(&list, custom)
                .map(|g| (g.label, g.tiles.iter().map(|t| t.name.as_str()).collect::<Vec<_>>()))
                .collect();
            let mut expected = vec![("Default", vec!["Default"])];
            if count > 0 {
                expected.insert(0, ("Custom", CUSTOM[..count].to_vec()));
            }
            if !built_in.is_empty() {
                expected.push(("Built-in", built_in.to_vec()));
            }
            assert_eq!(groups, expected);
        }
    }
    assert_eq!(strip_groups(&[], custom).count(), 0);
}

#[test]
fn strip_groups_preserve_order_with_interleaved_custom_tiles() {
    let list: Vec<_> = ["Default", "Custom B", " Invalid name ", "Custom A", "Built-in B", "Built-in A"]
        .into_iter()
        .map(|name| Theme { name: name.into(), ..Theme::kiln() })
        .collect();
    let groups: Vec<_> = strip_groups(&list, custom)
        .map(|g| (g.label, g.tiles.iter().map(|t| t.name.as_str()).collect::<Vec<_>>()))
        .collect();
    assert_eq!(
        groups,
        [
            ("Custom", vec!["Custom B", "Custom A"]),
            ("Default", vec!["Default"]),
            ("Built-in", vec![" Invalid name ", "Built-in B", "Built-in A"]),
        ]
    );
}

#[test]
fn strip_offset_puts_the_selected_tile_at_the_left_edge() {
    let tile_step = kit::THEME_TILE_W + 8.0;
    let one_tile_and_separator = kit::THEME_TILE_W + 21.0;
    for count in [0, 1, 3] {
        let list = theme_list(count, &BUILT_IN);
        let offset = |name| strip_offset_by(&list, name, custom);
        assert_eq!(offset(CUSTOM[0]), 0.0);
        let default_x = if count == 0 {
            assert_eq!(offset(CUSTOM[2]), 0.0);
            0.0
        } else {
            assert_eq!(offset(CUSTOM[count - 1]), (count - 1) as f32 * tile_step);
            one_tile_and_separator + (count - 1) as f32 * tile_step
        };
        assert_eq!(offset("Default"), default_x);
        assert_eq!(offset(BUILT_IN[0]), default_x + one_tile_and_separator);
        assert_eq!(offset(BUILT_IN[2]), default_x + one_tile_and_separator + 2.0 * tile_step);
        assert_eq!(offset("Missing"), 0.0);
    }
}
