use std::{cell::Cell, rc::Rc};

use gpui_kit::{
    AppContext as _, Context, DevicePixels, IntoElement, Render, ScaledPixels, Styled, TestAppContext, TestDispatcher,
    canvas, point, px, size,
};

use super::*;
use crate::marks::tile_paint;

const UNEQUAL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10.5" height="4.25">
    <rect x="0" y="-4.25" width="2" height="8.5" fill="red"/>
    <rect x="8.5" width="2" height="4.25" fill="blue" opacity="0.5"/>
</svg>"#;

#[::core::prelude::v1::test]
fn uniform_contain_keeps_edges_channels_and_alpha() {
    let tree = parse(UNEQUAL, false).unwrap();
    for b in BUCKETS {
        let pixels = raster(&tree, b).unwrap();
        let sample = |x, y| pixels.as_chunks::<4>().0[(y * b + x) as usize];
        assert_eq!(pixels.len(), (b * b * 4) as usize);
        assert_eq!(sample(0, b / 2), [0, 0, 255, 255]);
        let [blue, green, red, alpha] = sample(b - 1, b / 2);
        assert!(blue >= 254);
        assert_eq!((green, red, alpha), (0, 0, 128));
        assert_eq!(sample(b / 2, b / 2), [0; 4]);
        assert_eq!(sample(0, 0), [0; 4]);
        assert_eq!(sample(0, b - 1), [0; 4]);
        let height = (0..b).filter(|&y| sample(0, y)[3] > 0).count() as f32;
        assert!((height - b as f32 * 4.25 / 10.5).abs() < 2.0);
    }
}

#[::core::prelude::v1::test]
fn rejects_broken_empty_or_external_artwork() {
    for svg in [
        "<svg",
        r#"<!DOCTYPE svg SYSTEM "file:///unavailable.dtd"><svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><rect width="12" height="12"/></svg>"#,
        r#"<!DOCTYPE svg [<!ENTITY width "12">]><svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><rect width="&width;" height="12"/></svg>"#,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"/>"#,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><rect width="12" height="12"/><image href="file:///unavailable.svg"/></svg>"#,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><rect width="12" height="12"/><use href="#missing"/></svg>"##,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><rect width="12" height="12"/><text>Font required</text></svg>"#,
        r#"<svg width="12" height="12"><rect width="12" height="12"/><script/></svg>"#,
    ] {
        assert!(parse(svg.as_bytes(), false).and_then(|tree| raster(&tree, 12)).is_none(), "{svg}");
    }
    assert!(raster(&parse(UNEQUAL, false).unwrap(), 0).is_none());
}

#[::core::prelude::v1::test]
fn btop_uses_root_dimensions_without_a_view_box() {
    let art = spec(Program::Btop).colour.as_ref().unwrap();
    let tree = parse(art.bytes, false).unwrap();
    assert_eq!((tree.size().width(), tree.size().height()), (90., 90.));
    let b = 72;
    let pixels = raster(&tree, b).unwrap();
    let sample = |x, y| pixels.as_chunks::<4>().0[y * b as usize + x];
    assert_eq!(sample(0, 6), [0; 4]);
    assert_eq!(sample(20, 6), [0, 0, 255, 255]);
    assert_eq!(sample(20, 19), [0, 0, 215, 255]);
    assert_eq!(sample(71, 6), [0; 4]);
}

#[::core::prelude::v1::test]
fn buck2_colour_svg_has_no_export_metadata() {
    let art = spec(Program::Buck2).colour.as_ref().unwrap();
    let xml = roxmltree::Document::parse(std::str::from_utf8(art.bytes).unwrap()).unwrap();
    for attr in xml.root().descendants().flat_map(|node| node.attributes()) {
        assert!(
            !matches!(attr.name(), "export-filename" | "export-xdpi" | "export-ydpi"),
            "Buck2 colour SVG contains forbidden export metadata"
        );
    }
}

#[::core::prelude::v1::test]
fn tilt_paths_inherit_no_fill_from_the_root() {
    let art = spec(Program::Tilt).colour.as_ref().unwrap();
    let tree = parse(art.bytes, false).unwrap();
    let b = 72;
    let pixels = raster(&tree, b).unwrap();
    let sample = |x, y| pixels.as_chunks::<4>().0[y * b as usize + x];
    for (x, y) in [(0, 0), (0, 71), (71, 0), (71, 71)] {
        assert_eq!(sample(x, y), [0; 4]);
    }
    assert_eq!(sample(36, 36), [49, 186, 32, 255]);
    assert_eq!(sample(21, 21), [255; 4]);
}

#[::core::prelude::v1::test]
fn every_program_tile_has_its_chosen_glyph_asset() {
    use super::super::{
        has_artwork, load, path,
        tiles::{Glyph, Tile, tile},
    };

    // The exhaustive match requires a row for every variant.
    assert_eq!(Program::ALL.len(), 210);
    for p in Program::ALL {
        let Tile { top, bottom, glyph } = tile(p);
        assert!(top <= 0xffffff && bottom <= 0xffffff, "{} has a non-RGB tile colour", p.key());
        match glyph {
            Glyph::Colour => assert!(has_artwork(p), "{} needs colour artwork", p.key()),
            Glyph::White | Glyph::Dark => assert!(path(p).and_then(load).is_some(), "{} needs a mask", p.key()),
        }
    }
    assert_eq!(tile(Program::Lua).glyph, Glyph::Colour);
    assert_eq!(path(Program::Lua), None);
}

#[::core::prelude::v1::test]
fn colour_inventory_matches_catalog_and_renders_at_every_bucket() {
    use std::{collections::BTreeSet, fs, path::Path};

    use gpui_kit::AssetSource as _;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/marks");
    let files: BTreeSet<_> = fs::read_dir(root.join("colour"))
        .unwrap()
        .map(|entry| format!("colour/{}", entry.unwrap().file_name().into_string().unwrap()))
        .collect();
    let listed: Vec<_> = include_str!("../../assets/marks/SOURCES.md")
        .lines()
        .filter_map(|line| line.strip_prefix("| `colour/")?.split_once('`').map(|(name, _)| format!("colour/{name}")))
        .collect();
    assert_eq!(listed.len(), files.len());
    assert_eq!(listed.into_iter().collect::<BTreeSet<_>>(), files);

    let icons = crate::icons::AppIcons;
    let mask_paths = icons.list("marks").unwrap();
    let mut embedded = BTreeSet::new();
    for p in Program::ALL {
        let Some(art) = &spec(p).colour else { continue };
        let relative = art.path.strip_prefix("marks/").unwrap();
        assert_eq!(relative, format!("colour/{}.svg", p.key()));
        assert!(embedded.insert(relative.to_owned()), "{relative}");
        assert_eq!(fs::read(root.join(relative)).unwrap(), art.bytes, "{relative}");
        assert!(icons.load(art.path).unwrap().is_none(), "{relative}");
        assert!(!mask_paths.iter().any(|path| path.as_ref() == art.path), "{relative}");
        if p != Program::Lua {
            assert!(super::super::path(p).is_some(), "{relative}");
        }
        let tree = parse(art.bytes, p == Program::Lua).unwrap_or_else(|| panic!("could not parse {relative}"));
        for b in BUCKETS {
            assert!(raster(&tree, b).is_some(), "could not rasterize {relative} at {b} px");
        }
    }
    assert_eq!(embedded, files);
}

#[::core::prelude::v1::test]
fn lua_carrier_keeps_its_reviewed_image_and_is_not_a_mask() {
    use sha2::{Digest as _, Sha256};
    let lua = spec(Program::Lua).colour.as_ref().unwrap();
    assert_eq!(lua.path, "marks/colour/lua.svg");
    assert_eq!(
        Sha256::digest(lua.bytes).iter().map(|b| format!("{b:02x}")).collect::<String>(),
        "ee0458195f4beb771c9da896e32b177f9457bd036bf15fb9ef1954ef521034c4"
    );
    assert!(super::super::path(Program::Lua).is_none());
    assert!(parse(lua.bytes, false).is_none(), "only the reviewed carrier can embed PNG");
    let tree = parse(lua.bytes, true).unwrap();
    assert_eq!((tree.size().width(), tree.size().height()), (128., 128.));
    let pixels = raster(&tree, 12).unwrap();
    assert_eq!(pixels.as_chunks::<4>().0[0], [255; 4]);
    assert!(pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
    assert!(pixels.as_chunks::<4>().0.iter().any(|px| px[0] > px[2]));
}

#[::core::prelude::v1::test]
fn device_buckets_round_up_to_the_next_bucket_and_cap() {
    assert_eq!(BUCKETS.map(bucket), BUCKETS);
    assert_eq!(bucket(13), 15);
    assert_eq!(bucket(16), 18);
    assert_eq!(bucket(60), 72);
    assert_eq!(bucket(120), 96);
}

#[::core::prelude::v1::test]
fn same_frame_fallback_can_follow_atlas_failure_without_discarding_the_raster() {
    let cx = TestAppContext::build(TestDispatcher::new(0), None);
    let key = (Program::Lua, 12);
    cx.update(|cx| {
        assert!(!paint_ready(key, cx, |_| panic!("not ready")));
        assert!(!paint_ready(key, cx, |_| panic!("duplicate not ready")));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let before = Artwork::frame(key, cx).unwrap();
        assert_eq!(before.frame_count(), 1);
        assert!(!paint_ready(key, cx, |_| anyhow::bail!("synthetic atlas refusal")));
        assert!(paint_ready(key, cx, |image| {
            assert!(Arc::ptr_eq(&image, &before));
            Ok(())
        }));
    });
}

struct Logo(Rc<Cell<bool>>, f32);

impl Render for Logo {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let allowed = self.0.get();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                if allowed {
                    paint(Program::Lua, bounds, window, cx);
                }
            },
        )
        .size(px(self.1))
    }
}

#[::core::prelude::v1::test]
fn scene_uses_shared_stable_frames_at_each_scale() {
    const SIDE: f32 = 12.0;

    let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
    let allowed = Rc::new(Cell::new(false));
    let denied = cx.add_window(|_, _| Logo(Rc::new(Cell::new(false)), SIDE));
    cx.update_window(denied.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        assert!(window.painted_polychrome_sprites().is_empty());
        assert!(!cx.has_global::<Artwork>(), "no worker before an eligible paint");
    })
    .unwrap();

    let first = cx.add_window(|_, _| Logo(allowed.clone(), SIDE));
    let second = cx.add_window(|_, _| Logo(allowed.clone(), SIDE));
    cx.simulate_window_scale_factor_change(first.into(), 1.0);
    cx.simulate_window_scale_factor_change(second.into(), 1.0);
    allowed.set(true);
    let check_scene = |cx: &mut TestAppContext, handle, expected: Option<(f32, i32)>| {
        cx.update_window(handle, |_, window, _| {
            let sprites = window.painted_polychrome_sprites();
            if let Some((side, b)) = expected {
                let [sprite] = sprites else { panic!("expected one artwork sprite at {side} device pixels") };
                assert_eq!(sprite.tile.bounds.size, size(DevicePixels(b), DevicePixels(b)));
                assert_eq!(sprite.bounds.size, size(ScaledPixels(side), ScaledPixels(side)));
                assert_eq!(sprite.opacity, 1.0);
                assert!(!sprite.grayscale.as_bool());
            } else {
                assert!(sprites.is_empty(), "draw fallback before the asynchronous result");
            }
        })
        .unwrap();
    };
    let draw = |cx: &mut TestAppContext, handle, expected| {
        cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        check_scene(cx, handle, expected);
    };
    draw(&mut cx, first.into(), None);
    draw(&mut cx, second.into(), None);
    cx.read(|cx| {
        let cache = cx.global::<Artwork>();
        assert_eq!(cache.frames.len(), 1);
        assert!(matches!(cache.frames[&(Program::Lua, 12)], Frame::Pending));
    });
    cx.run_until_parked();
    // Inspect the scenes after GPUI processes the completion, without asking
    // for a draw. A cache fill alone doesn't invalidate either window.
    check_scene(&mut cx, first.into(), Some((SIDE, 12)));
    check_scene(&mut cx, second.into(), Some((SIDE, 12)));
    let image_at = |cx: &TestAppContext, b| cx.update(|cx| Artwork::frame((Program::Lua, b), cx).unwrap());
    let original = image_at(&cx, 12);
    for (scale, b) in [(1.25, 15), (1.5, 18), (2., 24), (1., 12)] {
        cx.simulate_window_scale_factor_change(first.into(), scale);
        if b != 12 {
            draw(&mut cx, first.into(), None);
            cx.run_until_parked();
        }
        let cached = image_at(&cx, b as u32);
        draw(&mut cx, first.into(), Some((SIDE * scale, b)));
        draw(&mut cx, second.into(), Some((SIDE, 12)));
        assert_eq!(cached.id, image_at(&cx, b as u32).id);
    }
    assert_eq!(original.id, image_at(&cx, 12).id);

    cx.update_window(first.into(), |_, window, _| {
        // The same fractional size can snap to either 12 or 13 device pixels.
        let mut bounds = Bounds { origin: point(px(0.), px(0.)), size: size(px(12.125), px(12.)) };
        assert_eq!(key_for_bounds(Program::Lua, bounds, window), (Program::Lua, 12));
        bounds.origin.x = px(0.4375);
        assert_eq!(key_for_bounds(Program::Lua, bounds, window), (Program::Lua, 15));
    })
    .unwrap();

    let side = 48. * tile_paint::GLYPH * super::super::optical::fit(Program::Lua).colour;
    let gallery = cx.add_window(|_, _| Logo(allowed.clone(), side));
    cx.simulate_window_scale_factor_change(gallery.into(), 2.0);
    draw(&mut cx, gallery.into(), None);
    cx.run_until_parked();
    draw(&mut cx, gallery.into(), Some((44., 48)));
}
