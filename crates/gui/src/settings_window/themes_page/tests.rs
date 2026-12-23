use super::{Theme, catalog_tile_offset, kit, strip_groups};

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
        let offset = |name| catalog_tile_offset(&list, name, custom).unwrap_or(0.0);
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
