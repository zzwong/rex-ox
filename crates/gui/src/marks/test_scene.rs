use std::{cell::Cell, rc::Rc, sync::Arc};

use gpui_kit::{
    DevicePixels, HeadlessAppContext, HeadlessAtlas, MonochromeSprite, NoopTextSystem, PlatformAtlas,
    PlatformHeadlessRenderer, PlatformTextSystem, PolychromeSprite, PrimitiveBatch, Quad, Scene, Size, Window,
};

pub(crate) struct PaintedScene {
    pub batches: Vec<PrimitiveBatch>,
    pub quads: Vec<Quad>,
    pub glyphs: Vec<MonochromeSprite>,
    pub artwork: Vec<PolychromeSprite>,
}

#[derive(Clone, Default)]
pub(crate) struct SceneProbe(Rc<Cell<Option<PaintedScene>>>);

impl SceneProbe {
    pub(crate) fn app(&self) -> HeadlessAppContext {
        self.app_with_text_system(Arc::new(NoopTextSystem))
    }

    pub(crate) fn app_with_text_system(&self, text: Arc<dyn PlatformTextSystem>) -> HeadlessAppContext {
        let probe = self.clone();
        HeadlessAppContext::with_platform(text, Arc::new(crate::icons::AppIcons), move || {
            Ok(Some(Box::new(Renderer { atlas: Arc::default(), probe: probe.clone() })))
        })
    }

    pub(crate) fn capture(&self, window: &Window) -> PaintedScene {
        window.render_to_image().unwrap();
        self.0.take().expect("captured the rendered scene")
    }
}

struct Renderer {
    atlas: Arc<HeadlessAtlas>,
    probe: SceneProbe,
}

impl PlatformHeadlessRenderer for Renderer {
    fn render_scene_to_image(&mut self, scene: &Scene, _: Size<DevicePixels>) -> anyhow::Result<image::RgbaImage> {
        // The screenshot hook gives us the completed scene without requiring a GPU.
        self.probe.0.set(Some(PaintedScene {
            batches: scene.batches().collect(),
            quads: scene.quads.clone(),
            glyphs: scene.monochrome_sprites.clone(),
            artwork: scene.polychrome_sprites.clone(),
        }));
        Ok(image::RgbaImage::default())
    }

    fn render_scene(&mut self, _: &Scene, _: Size<DevicePixels>) -> anyhow::Result<()> {
        Ok(())
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.atlas.clone()
    }
}
