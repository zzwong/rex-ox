#![cfg(all(target_os = "linux", feature = "terminal-bench-atlas"))]

use std::{
    borrow::Cow,
    cell::Cell,
    sync::{Arc, OnceLock},
};

use gpui_kit::{
    AtlasKey, DevicePixels, FontId, FontRun, GlyphId, ImageId, PlatformAtlas, PlatformTextSystem, RenderGlyphParams,
    RenderImageParams, block_on, font, point, px, size,
};
use gpui_wgpu::{
    AtlasFrameStats, AtlasLookupCounts, CosmicTextSystem, WgpuAtlas, atlas_workload, glyph_atlas_paint_scope, wgpu,
};

/// One loader instance, adapter and device for every test in this binary.
///
/// The tests run on parallel threads, and a device per test crashed the Vulkan
/// loader: `loader_get_icd_and_device` while another thread was in
/// `vkEnumeratePhysicalDevices`. Creating the device once keeps every loader
/// entry on one thread.
struct Gpu {
    // Held so the loader instance outlives every adapter and device made from it.
    _instance: wgpu::Instance,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
}

static GPU: OnceLock<Gpu> = OnceLock::new();

fn gpu() -> &'static Gpu {
    GPU.get_or_init(|| {
        block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::all(),
                flags: wgpu::InstanceFlags::default(),
                backend_options: wgpu::BackendOptions::default(),
                memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
                display: None,
            });
            let adapter = instance.request_adapter(&wgpu::RequestAdapterOptions::default()).await?;
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
                    ..Default::default()
                })
                .await?;
            anyhow::Ok(Gpu { _instance: instance, device: Arc::new(device), queue: Arc::new(queue) })
        })
        .expect("a Vulkan device for the atlas tests")
    })
}

fn test_atlas() -> WgpuAtlas {
    let gpu = gpu();
    WgpuAtlas::new(gpu.device.clone(), gpu.queue.clone(), wgpu::TextureFormat::Bgra8Unorm)
}

fn glyph_params(glyph_id: u32) -> RenderGlyphParams {
    RenderGlyphParams {
        font_id: FontId(0),
        glyph_id: GlyphId(glyph_id),
        font_size: px(14.0),
        subpixel_variant: point(0, 0),
        scale_factor: 1.0,
        is_emoji: false,
        subpixel_rendering: false,
        dilation: 0,
    }
}

#[test]
fn frame_stats_distinguish_lookups_from_queue_writes() -> anyhow::Result<()> {
    let atlas = test_atlas();
    assert!(atlas.take_frame_stats().is_none());
    atlas.enable_frame_stats();

    let glyph = |glyph_id| AtlasKey::Glyph(glyph_params(glyph_id));
    let image = AtlasKey::Image(RenderImageParams { image_id: ImageId(1), frame_index: 0 });
    let size = size(DevicePixels(1), DevicePixels(1));
    let mut never_build = || panic!("hit must not build");
    {
        let outer = atlas_workload();
        let _workload = atlas_workload();
        drop(outer);
        atlas.get_or_insert_with(glyph(1), &mut || Ok(Some((size, Cow::Borrowed(&[0])))))?.unwrap();
        assert!(atlas.get_or_insert_with(glyph(1), &mut never_build)?.is_some());
        assert!(atlas.get_or_insert_with(glyph(2), &mut || Ok(None))?.is_none());
        assert!(atlas.get_or_insert_with(glyph(3), &mut || anyhow::bail!("no glyph")).is_err());
        atlas.get_or_insert_with(image.clone(), &mut || Ok(Some((size, Cow::Borrowed(&[0, 0, 0, 255])))))?.unwrap();
    }
    assert!(atlas.get_or_insert_with(glyph(1), &mut never_build)?.is_some());
    atlas.remove(&image);

    assert_eq!(
        atlas.take_frame_stats().unwrap(),
        AtlasFrameStats {
            workload_glyphs: AtlasLookupCounts { hits: 1, misses: 3 },
            other_glyphs: AtlasLookupCounts { hits: 1, misses: 0 },
            non_glyphs: AtlasLookupCounts { hits: 0, misses: 1 },
            glyph_insertions: 1,
            ..Default::default()
        }
    );
    atlas.before_frame();
    assert_eq!(
        atlas.take_frame_stats().unwrap(),
        AtlasFrameStats { uploads: 1, upload_bytes: 1, glyph_insertions: 1, ..Default::default() }
    );
    atlas.before_frame();
    assert_eq!(atlas.take_frame_stats().unwrap(), AtlasFrameStats { glyph_insertions: 1, ..Default::default() });
    Ok(())
}

#[test]
fn scoped_glyphs_reuse_tiles_only_for_the_same_params_and_epoch() -> anyhow::Result<()> {
    let atlas = test_atlas();
    atlas.enable_frame_stats();
    let normal = AtlasKey::Glyph(glyph_params(1));
    let variant = AtlasKey::Glyph(RenderGlyphParams { subpixel_variant: point(1, 0), ..glyph_params(1) });
    let builds = Cell::new(0);
    let lookup = |key: &AtlasKey| -> anyhow::Result<_> {
        Ok(atlas
            .get_or_insert_with(key.clone(), &mut || {
                builds.set(builds.get() + 1);
                Ok(Some((size(DevicePixels(1), DevicePixels(1)), Cow::Borrowed(&[0]))))
            })?
            .unwrap())
    };

    let after_clear = {
        let _scope = glyph_atlas_paint_scope();
        let first = lookup(&normal)?;
        {
            let _nested = glyph_atlas_paint_scope();
            assert_eq!(lookup(&normal)?, first);
        }
        let shifted = lookup(&variant)?;
        assert_ne!(shifted, first);
        assert_eq!(lookup(&normal)?, first);
        assert_eq!(lookup(&variant)?, shifted);
        assert_eq!(builds.get(), 2);

        atlas.remove(&normal);
        lookup(&normal)?;
        assert_eq!(builds.get(), 3);
        std::thread::scope(|s| s.spawn(|| atlas.clear()).join().unwrap());
        let reloaded = lookup(&normal)?;
        assert_eq!(builds.get(), 4);
        reloaded
    };
    let _new_scope = glyph_atlas_paint_scope();
    assert_eq!(lookup(&normal)?, after_clear);
    assert_eq!(lookup(&normal)?, after_clear);
    assert_eq!(builds.get(), 4);
    // The first lookup of the next scope went to the atlas; the second did not.
    assert_eq!(atlas.take_frame_stats().unwrap().other_glyphs, AtlasLookupCounts { hits: 1, misses: 4 });
    Ok(())
}

#[test]
fn color_glyphs_upload_once_per_scale() -> anyhow::Result<()> {
    let ts = CosmicTextSystem::new_without_system_fonts("Weight Test");
    ts.add_fonts(vec![
        Cow::Borrowed(include_bytes!("fixtures/weight-test.ttf")),
        Cow::Borrowed(include_bytes!("fixtures/lab-colrv1.ttf")),
    ])?;
    let id = ts.font_id(&font("Weight Test"))?;
    let row = ts.layout_line("🙂", px(40.), &[FontRun { len: "🙂".len(), font_id: id }]);
    let run = &row.runs[0];
    let glyph = &run.glyphs[0];
    assert!(glyph.is_emoji);
    let atlas = test_atlas();
    atlas.enable_frame_stats();
    let mut byte_count = 0;
    let mut tiles = Vec::new();
    for scale_factor in [1., 1.25] {
        let params = RenderGlyphParams {
            font_id: run.font_id,
            font_size: px(40.),
            scale_factor,
            is_emoji: true,
            ..glyph_params(glyph.id.0)
        };
        let key = AtlasKey::Glyph(params.clone());
        let tile = atlas
            .get_or_insert_with(key.clone(), &mut || {
                let bounds = ts.glyph_raster_bounds(&params)?;
                let (size, bgra) = ts.rasterize_glyph(&params, bounds)?;
                byte_count += bgra.len() as u64;
                Ok(Some((size, Cow::Owned(bgra))))
            })?
            .unwrap();
        let _scope = glyph_atlas_paint_scope();
        for _ in 0..2 {
            assert_eq!(atlas.get_or_insert_with(key.clone(), &mut || panic!("warm color tile"))?, Some(tile));
        }
        tiles.push(tile);
    }
    assert_ne!(tiles[0].bounds.size, tiles[1].bounds.size);
    atlas.before_frame();
    let stats = atlas.take_frame_stats().unwrap();
    assert_eq!((stats.uploads, stats.upload_bytes, stats.glyph_insertions), (2, byte_count, 2));
    Ok(())
}

#[test]
fn a_paint_can_switch_atlases_and_reuse_glyphs_with_colliding_indices() -> anyhow::Result<()> {
    let a = test_atlas();
    let b = test_atlas();
    let lookup = |atlas: &WgpuAtlas, glyph, width| {
        atlas.get_or_insert_with(AtlasKey::Glyph(glyph_params(glyph)), &mut || {
            Ok(Some((size(DevicePixels(width), DevicePixels(1)), Cow::Owned(vec![0; width as usize]))))
        })
    };
    let _scope = glyph_atlas_paint_scope();
    let first = lookup(&a, 1, 1)?.unwrap();
    let other = lookup(&b, 1, 2)?.unwrap();
    assert_ne!(first, other);
    a.enable_frame_stats();
    assert_eq!(lookup(&a, 1, 1)?, Some(first));
    let collision = lookup(&a, 257, 3)?.unwrap();
    assert_ne!(collision, first);
    assert_eq!(lookup(&a, 1, 1)?, Some(first));
    assert_eq!(lookup(&a, 257, 3)?, Some(collision));
    assert_eq!(a.take_frame_stats().unwrap().other_glyphs, AtlasLookupCounts { hits: 1, misses: 1 });
    Ok(())
}
