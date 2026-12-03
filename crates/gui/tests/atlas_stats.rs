#![cfg(all(target_os = "linux", feature = "terminal-bench-atlas"))]

use std::{borrow::Cow, cell::Cell, sync::Arc};

use gpui_kit::{
    AtlasKey, DevicePixels, FontId, GlyphId, ImageId, PlatformAtlas, RenderGlyphParams, RenderImageParams, block_on,
    point, px, size,
};
use gpui_wgpu::{AtlasFrameStats, AtlasLookupCounts, WgpuAtlas, atlas_workload, glyph_atlas_paint_scope, wgpu};

fn test_atlas() -> anyhow::Result<WgpuAtlas> {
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
        Ok(WgpuAtlas::new(Arc::new(device), Arc::new(queue), wgpu::TextureFormat::Bgra8Unorm))
    })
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
    let atlas = test_atlas()?;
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
    let atlas = test_atlas()?;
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
fn a_paint_can_switch_atlases_and_reuse_glyphs_with_colliding_indices() -> anyhow::Result<()> {
    let a = test_atlas()?;
    let b = test_atlas()?;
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
