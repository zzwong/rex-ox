// Modified by the rex-ox project; see patches/README.md.

use super::*;
use gpui::{
    AtlasKey, AtlasTextureKind, AtlasTile, FontId, GlyphId, PathBuilder, PlatformAtlas,
    RenderGlyphParams, ScaledPixels, point, px, size,
};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;

#[derive(Default)]
struct Counts {
    builds: BTreeMap<&'static str, usize>,
    binds: BTreeMap<&'static str, usize>,
}

// Headless construction and encoding run on the calling test thread.
thread_local! {
    static COUNTS: RefCell<Option<Counts>> = const { RefCell::new(None) };
}

pub(in crate::wgpu_renderer) fn record_build(name: &'static str) {
    COUNTS.with_borrow_mut(|counts| {
        if let Some(counts) = counts {
            *counts.builds.entry(name).or_default() += 1;
        }
    });
}

pub(in crate::wgpu_renderer) fn record_bind(
    pipelines: &WgpuPipelines,
    pipeline: &wgpu::RenderPipeline,
) {
    COUNTS.with_borrow_mut(|counts| {
        let Some(counts) = counts else { return };
        let (name, _) = [
            ("quads", Some(&pipelines.quads)),
            ("opaque_quads", Some(&pipelines.opaque_quads)),
            ("shadows", Some(&pipelines.shadows)),
            ("path_tiles", Some(&pipelines.path_tiles)),
            ("underlines", pipelines.underlines.get()),
            ("mono_sprites", Some(&pipelines.mono_sprites)),
            ("subpixel_sprites", pipelines.subpixel_sprites.get()),
            ("poly_sprites", pipelines.poly_sprites.get()),
        ]
        .into_iter()
        .find(|(_, slot)| *slot == Some(pipeline))
        .expect("bound pipeline must belong to the current pipeline set");
        *counts.binds.entry(name).or_default() += 1;
    });
}

const EAGER: &[&str] = &[
    "module_main",
    "quads",
    "opaque_quads",
    "shadows",
    "path_tiles",
    "mono_sprites",
];
const SUBPIXEL_BUILDS: &[&str] = &["module_subpixel", "subpixel_sprites"];
const WHITE: [u8; 4] = [255, 255, 255, 255];
const POLY_COLOR: [u8; 4] = [0, 128, 255, 255];
const DUAL_SOURCE: wgpu::Features = wgpu::Features::DUAL_SOURCE_BLENDING;

#[track_caller]
fn expect_work<T>(
    builds: &[&'static str],
    binds: &[&'static str],
    run: impl FnOnce() -> Result<T>,
) -> Result<T> {
    assert!(COUNTS.replace(Some(Counts::default())).is_none());
    let result = run();
    let actual = COUNTS.take().unwrap();
    let value = result?;
    let expected = |names: &[&'static str]| {
        let mut counts = BTreeMap::new();
        for &name in names {
            *counts.entry(name).or_default() += 1;
        }
        counts
    };
    assert_eq!(actual.builds, expected(builds), "pipeline/module builds");
    assert_eq!(actual.binds, expected(binds), "actual pipeline binds");
    Ok(value)
}

fn read_frame(
    renderer: &mut WgpuHeadlessRenderer,
    scene: &Scene,
    clear: wgpu::Color,
) -> Result<image::RgbaImage> {
    let size = device_size(48, 24);
    renderer.check_gpu_errors()?;
    renderer.ensure_render_target(size)?;
    let view = &renderer.render_target.as_ref().unwrap().view;
    renderer.core.render_frame(scene, view, size, clear, None)?;
    renderer.read_image()
}

#[track_caller]
fn expect_first_and_repeat(
    renderer: &mut WgpuHeadlessRenderer,
    scene: &Scene,
    clear: wgpu::Color,
    builds: &[&'static str],
    binds: &[&'static str],
    pixels: &[(u32, u32, [u8; 4])],
) -> Result<()> {
    let check_frame = |renderer: &mut WgpuHeadlessRenderer, builds| {
        let image = expect_work(builds, binds, || read_frame(renderer, scene, clear))?;
        for &(x, y, color) in pixels {
            assert_pixel(&image, x, y, color);
        }
        Ok(())
    };
    check_frame(renderer, builds)?;
    // Leave the pipeline set intact but make stale readback fail the repeat.
    let cleared = expect_work(&[], &[], || {
        read_frame(renderer, &Scene::default(), wgpu::Color::GREEN)
    })?;
    let (x, y, _) = pixels[0];
    assert_pixel(&cleared, x, y, [0, 255, 0, 255]);
    check_frame(renderer, &[])
}

fn glyph_key(kind: AtlasTextureKind) -> AtlasKey {
    RenderGlyphParams {
        font_id: FontId(0),
        glyph_id: GlyphId(0),
        font_size: px(8.0),
        subpixel_variant: point(0, 0),
        scale_factor: 1.0,
        is_emoji: kind == AtlasTextureKind::Polychrome,
        subpixel_rendering: kind == AtlasTextureKind::Subpixel,
        dilation: 0,
    }
    .into()
}

fn glyph_tile(atlas: &WgpuAtlas, kind: AtlasTextureKind) -> Result<AtlasTile> {
    // Color atlas uploads take BGRA data, including on RGBA atlas textures.
    let texel: &[u8] = match kind {
        AtlasTextureKind::Monochrome => &[255],
        AtlasTextureKind::Polychrome => &[255, 128, 0, 255],
        AtlasTextureKind::Subpixel => &[0, 255, 255, 255],
    };
    let tile = atlas
        .get_or_insert_with(glyph_key(kind), &mut || {
            Ok(Some((device_size(8, 8), Cow::Owned(texel.repeat(8 * 8)))))
        })?
        .expect("glyph fixture must allocate an atlas tile");
    assert_eq!(tile.texture_id.kind, kind);
    Ok(tile)
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
    Bounds::new(point(x.into(), y.into()), size(width.into(), height.into()))
}

fn mono_glyph(tile: AtlasTile) -> MonochromeSprite {
    let bounds = rect(20.0, 2.0, 8.0, 8.0);
    MonochromeSprite {
        order: 0,
        animation: gpui::SpriteAnimationId::NONE,
        bounds,
        content_mask: ContentMask { bounds },
        color: gpui::white(),
        tile,
        transformation: Default::default(),
    }
}

fn underline() -> Underline {
    let bounds = rect(20.0, 12.0, 8.0, 2.0);
    Underline {
        order: 0,
        pad: 0,
        bounds,
        content_mask: ContentMask { bounds },
        color: gpui::blue(),
        thickness: 2.0.into(),
        wavy: false.into(),
    }
}

fn emoji(tile: AtlasTile, opacity: f32) -> PolychromeSprite {
    let bounds = rect(4.0, 4.0, 8.0, 8.0);
    PolychromeSprite {
        order: 0,
        pad: 0,
        grayscale: false.into(),
        opacity,
        bounds,
        content_mask: ContentMask { bounds },
        corner_radii: Corners::default(),
        tile,
    }
}

fn subpixel_glyph(tile: AtlasTile) -> SubpixelSprite {
    let bounds = rect(34.0, 4.0, 8.0, 8.0);
    SubpixelSprite {
        order: 0,
        pad: 0,
        bounds,
        content_mask: ContentMask { bounds },
        color: gpui::white(),
        tile,
        transformation: Default::default(),
    }
}

fn subpixel_expected(
    renderer: &WgpuHeadlessRenderer,
) -> (&'static [&'static str], &'static str, [u8; 4]) {
    if renderer.context.device.features().contains(DUAL_SOURCE) {
        (SUBPIXEL_BUILDS, "subpixel_sprites", [255, 255, 0, 255])
    } else {
        // The monochrome fallback uses only the red coverage channel.
        (&[], "mono_sprites", WHITE)
    }
}

#[test]
fn prompt_and_paths_use_eager_pipelines_optional_kinds_draw_on_first_use() -> Result<()> {
    use AtlasTextureKind::{Monochrome, Polychrome, Subpixel};

    let mut renderer = expect_work(EAGER, &[], WgpuHeadlessRenderer::new)?;
    renderer.core.atlas = Arc::new(WgpuAtlas::new(
        renderer.context.device.clone(),
        renderer.context.queue.clone(),
        wgpu::TextureFormat::Rgba8Unorm,
    ));
    let atlas = renderer.core.atlas.clone();
    let clear = wgpu::Color::BLACK;
    let image = expect_work(&[], &[], || {
        read_frame(&mut renderer, &Scene::default(), clear)
    })?;
    assert_pixel(&image, 24, 12, BLACK);

    let mono = mono_glyph(glyph_tile(&atlas, Monochrome)?);
    let mut prompt = Scene::default();
    prompt.insert_primitive(solid_quad(0.0, 0.0, 10.0, 8.0, gpui::red()));
    let shadow_bounds = rect(12.0, 2.0, 8.0, 8.0);
    prompt.insert_primitive(Shadow {
        order: 0,
        blur_radius: 0.0.into(),
        bounds: shadow_bounds,
        corner_radii: Corners::default(),
        content_mask: ContentMask {
            bounds: shadow_bounds,
        },
        color: gpui::blue(),
        shape_bounds: shadow_bounds,
        shape_corner_radii: Corners::default(),
        inset: false.into(),
        pad: 0,
    });
    prompt.insert_primitive(mono);
    prompt.finish();
    expect_first_and_repeat(
        &mut renderer,
        &prompt,
        clear,
        &[],
        &["quads", "opaque_quads", "shadows", "mono_sprites"],
        &[(5, 4, RED), (16, 6, BLUE), (24, 6, WHITE), (44, 20, BLACK)],
    )?;

    let p = |x, y| point(px(x), px(y));
    let mut builder = PathBuilder::fill();
    builder.add_polygon(&[p(2.0, 2.0), p(18.0, 2.0), p(2.0, 18.0)], true);
    let mut scene = Scene::default();
    scene.insert_primitive(PaintedPath::new(
        builder.build()?,
        1.0,
        ContentMask {
            bounds: Bounds::from_corners(p(0.0, 0.0), p(48.0, 24.0)),
        },
        gpui::red().into(),
    ));
    scene.finish();
    expect_first_and_repeat(
        &mut renderer,
        &scene,
        clear,
        &[],
        &["path_tiles"],
        &[(5, 5, RED), (15, 15, BLACK)],
    )?;

    let mut dead = Scene::default();
    let poly_tile = glyph_tile(&atlas, Polychrome)?;
    let subpixel_tile = glyph_tile(&atlas, Subpixel)?;
    dead.insert_primitive(emoji(poly_tile, 1.0));
    dead.insert_primitive(subpixel_glyph(subpixel_tile));
    dead.finish();
    assert_eq!(dead.polychrome_sprites.len(), 1);
    assert_eq!(dead.subpixel_sprites.len(), 1);
    for (kind, tile) in [(Polychrome, poly_tile), (Subpixel, subpixel_tile)] {
        atlas.remove(&glyph_key(kind));
        assert!(atlas.get_texture_info(tile.texture_id).is_none());
    }
    expect_first_and_repeat(
        &mut renderer,
        &dead,
        clear,
        &[],
        &[],
        &[(8, 8, BLACK), (38, 8, BLACK)],
    )?;

    scene.clear();
    scene.insert_primitive(mono);
    scene.insert_primitive(underline());
    scene.finish();
    expect_first_and_repeat(
        &mut renderer,
        &scene,
        clear,
        &["underlines"],
        &["mono_sprites", "underlines"],
        &[(24, 6, WHITE), (24, 12, BLUE), (24, 11, BLACK)],
    )?;

    scene.clear();
    let live_emoji = emoji(glyph_tile(&atlas, Polychrome)?, 1.0);
    scene.insert_primitive(live_emoji);
    scene.finish();
    expect_first_and_repeat(
        &mut renderer,
        &scene,
        clear,
        &["poly_sprites"],
        &["poly_sprites"],
        &[(8, 8, POLY_COLOR), (12, 8, BLACK)],
    )?;

    scene.clear();
    scene.insert_primitive(subpixel_glyph(glyph_tile(&atlas, Subpixel)?));
    scene.finish();
    let (builds, bind, color) = subpixel_expected(&renderer);
    expect_first_and_repeat(
        &mut renderer,
        &scene,
        clear,
        builds,
        &[bind],
        &[(38, 8, color), (42, 8, BLACK)],
    )?;

    // Also replay stale paints after the renderer has cached their texture bind groups.
    scene.insert_primitive(live_emoji);
    scene.finish();
    expect_work(&[], &["poly_sprites", bind], || {
        read_frame(&mut renderer, &scene, clear)
    })?;
    atlas.remove(&glyph_key(Polychrome));
    atlas.remove(&glyph_key(Subpixel));
    expect_first_and_repeat(
        &mut renderer,
        &scene,
        clear,
        &[],
        &[],
        &[(8, 8, BLACK), (38, 8, BLACK)],
    )
}

#[test]
fn compatible_renderers_build_required_pipelines_only_once() -> Result<()> {
    use wgpu::CompositeAlphaMode::{Opaque, PreMultiplied};

    for reverse in [false, true] {
        let mut first = expect_work(EAGER, &[], WgpuHeadlessRenderer::new)?;
        let mut second = expect_work(&[], &[], WgpuHeadlessRenderer::new)?;
        let set = &first.core.resources.pipelines;
        assert_eq!(first.context.device, second.context.device);
        assert!(Arc::ptr_eq(set, &second.core.resources.pipelines));
        assert_ne!(first.core.resources.globals_buffer, second.core.resources.globals_buffer);
        assert!(!Arc::ptr_eq(&first.core.atlas, &second.core.atlas));
        let weak = Arc::downgrade(set);
        let layouts = Arc::downgrade(&set.layouts);
        let format = set.inputs.format;
        expect_fresh_target(&mut first, Opaque)?;
        expect_target(&mut second, Opaque, false)?;

        expect_work(EAGER, &[], || {
            second.core.rebuild_pipelines(format, PreMultiplied);
            Ok(())
        })?;
        let incompatible = &second.core.resources.pipelines;
        assert!(!Arc::ptr_eq(&first.core.resources.pipelines, incompatible));
        assert!(Weak::ptr_eq(&layouts, &Arc::downgrade(&incompatible.layouts)));
        expect_fresh_target(&mut second, PreMultiplied)?;
        expect_work(&[], &[], || {
            second.core.rebuild_pipelines(format, Opaque);
            Ok(())
        })?;
        assert!(Arc::ptr_eq(&first.core.resources.pipelines, &second.core.resources.pipelines));
        let (drop_first, mut survivor) = if reverse { (second, first) } else { (first, second) };
        drop(drop_first);
        assert!(weak.upgrade().is_some());
        expect_target(&mut survivor, Opaque, false)?;
        drop(survivor);
        assert!(weak.upgrade().is_none());
        assert!(layouts.upgrade().is_none());
    }
    Ok(())
}

#[track_caller]
fn expect_fresh_target(
    renderer: &mut WgpuHeadlessRenderer,
    alpha: wgpu::CompositeAlphaMode,
) -> Result<()> {
    expect_target(renderer, alpha, true)
}

#[track_caller]
fn expect_target(
    renderer: &mut WgpuHeadlessRenderer,
    alpha: wgpu::CompositeAlphaMode,
    first_use: bool,
) -> Result<()> {
    let transparent = alpha == wgpu::CompositeAlphaMode::PreMultiplied;
    let clear = if transparent {
        wgpu::Color::TRANSPARENT
    } else {
        wgpu::Color::BLACK
    };
    assert_eq!(
        renderer.core.resources.pipelines.inputs.premultiplied_alpha,
        transparent
    );
    let atlas = &renderer.core.atlas;
    let mut scene = Scene::default();
    // Subpixel blending writes RGB only and needs an opaque backdrop.
    scene.insert_primitive(solid_quad(34.0, 4.0, 8.0, 8.0, gpui::black()));
    scene.insert_primitive(subpixel_glyph(glyph_tile(
        atlas,
        AtlasTextureKind::Subpixel,
    )?));
    scene.insert_primitive(emoji(glyph_tile(atlas, AtlasTextureKind::Polychrome)?, 0.5));
    scene.insert_primitive(underline());
    scene.finish();
    let (subpixel_builds, subpixel_bind, subpixel_color) = subpixel_expected(renderer);
    let mut builds = Vec::new();
    if first_use {
        builds.extend(["underlines", "poly_sprites"]);
        builds.extend_from_slice(subpixel_builds);
    }
    let clear_alpha = if transparent { 0 } else { 255 };
    let emoji_alpha = if transparent { 128 } else { 255 };
    expect_first_and_repeat(
        renderer,
        &scene,
        clear,
        &builds,
        &[
            "quads",
            "opaque_quads",
            "underlines",
            "poly_sprites",
            subpixel_bind,
        ],
        &[
            (8, 8, [0, 64, 128, emoji_alpha]),
            (24, 12, BLUE),
            (38, 8, subpixel_color),
            (44, 20, [0, 0, 0, clear_alpha]),
        ],
    )
}

#[test]
fn alpha_and_format_rebuilds_reset_all_optional_pipelines() -> Result<()> {
    use wgpu::{CompositeAlphaMode::*, TextureFormat::*};

    let mut renderer = expect_work(EAGER, &[], WgpuHeadlessRenderer::new)?;
    expect_fresh_target(&mut renderer, Opaque)?;
    let initial_format = renderer.core.resources.pipelines.inputs.format;
    let alternate_format = match initial_format {
        Rgba8Unorm => Bgra8Unorm,
        Bgra8Unorm => Rgba8Unorm,
        _ => unreachable!("headless readback requires an RGBA8 or BGRA8 target"),
    };
    for (format, alpha) in [
        (initial_format, PreMultiplied),
        (alternate_format, PreMultiplied),
        (alternate_format, Opaque),
    ] {
        let features = renderer.context.adapter.get_texture_format_features(format);
        if !features
            .allowed_usages
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC)
            || !features
                .flags
                .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
        {
            eprintln!(
                "Skipping {format:?} target; adapter does not support headless blending and readback"
            );
            continue;
        }
        expect_work(EAGER, &[], || {
            renderer.core.rebuild_pipelines(format, alpha);
            Ok(())
        })?;
        expect_fresh_target(&mut renderer, alpha)?;
        assert_eq!(
            renderer.render_target.as_ref().unwrap().texture.format(),
            format
        );
    }
    Ok(())
}

#[test]
fn replacement_device_rebuilds_pipelines_and_can_fall_back_to_mono() -> Result<()> {
    use wgpu::CompositeAlphaMode::{Opaque, PreMultiplied};

    let mut renderer = expect_work(EAGER, &[], WgpuHeadlessRenderer::new)?;
    expect_fresh_target(&mut renderer, Opaque)?;
    let original_features = renderer.context.device.features();
    let mut feature_sets = vec![original_features];
    if original_features.contains(DUAL_SOURCE) {
        feature_sets.push(original_features - DUAL_SOURCE);
    }

    for required_features in feature_sets {
        let (device, queue) = gpui::block_on(renderer.context.adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("lazy_pipelines_replacement"),
                required_features,
                required_limits: renderer.context.device.limits(),
                ..Default::default()
            },
        ))?;
        assert_ne!(renderer.context.device.as_ref(), &device);
        assert_eq!(device.features(), required_features);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let generation = &renderer.context;
        renderer.context = WgpuContext::from_native_adapter_and_device(
            generation.instance.clone(),
            generation.adapter.clone(),
            device,
            queue,
            required_features.contains(DUAL_SOURCE),
            wgpu::TextureFormat::Rgba8Unorm,
        );
        renderer.observed_error_generation = 0;
        renderer.render_target = None;
        let atlas = renderer.core.atlas.clone();
        atlas.handle_device_lost(&renderer.context);
        let old_set = renderer.core.resources.pipelines.clone();
        let format = old_set.inputs.format;
        let outcome = (|| {
            renderer.core = expect_work(EAGER, &[], || {
                Ok(WgpuRendererCore::new(
                    &renderer.context,
                    atlas,
                    format,
                    PreMultiplied,
                    RendererCreation::Recovery,
                ))
            })?;
            assert!(!Arc::ptr_eq(&old_set, &renderer.core.resources.pipelines));
            expect_fresh_target(&mut renderer, PreMultiplied)
        })();
        let error = gpui::block_on(validation.pop());
        assert!(
            error.is_none(),
            "replacement GPU validation error: {error:?}"
        );
        outcome?;
    }
    Ok(())
}
