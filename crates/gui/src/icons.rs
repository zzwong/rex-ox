//! App chrome uses Lucide outlines and three matching creation glyphs. Use the regular size for
//! controls and the compact size for dense rows. Programs' marks come from
//! [`crate::marks`], and the solid glyphs on Settings' tiles from
//! [`crate::glyphs`], through the same asset source.

use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use gpui_kit::{
    App, AssetSource, Bounds, Hsla, Pixels, SharedString, Window,
    assets::{Assets, icon_assets},
    component::{Icon, Sizable},
    point, px, size,
};

pub use gpui_kit::assets::IconName;

icon_assets!(
    RexIcons,
    [
        Activity,
        AppWindow,
        ArrowDown,
        ArrowLeft,
        ArrowRight,
        ArrowUp,
        ArrowUpRight,
        Ban,
        Bell,
        BookOpen,
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        ChevronUp,
        CircleAlert,
        CircleCheck,
        CircleX,
        ClipboardPaste,
        Clock,
        Cloud,
        Code,
        Coffee,
        Columns2,
        Container,
        Command,
        Copy,
        Database,
        Download,
        Ellipsis,
        Eraser,
        ExternalLink,
        File,
        Folder,
        FolderOpen,
        GitBranch,
        Globe,
        Hourglass,
        LassoSelect,
        Laptop,
        Layers2,
        Link,
        ListFilter,
        Mail,
        Maximize2,
        Minimize2,
        Minus,
        Monitor,
        Move,
        Package,
        Palette,
        PanelLeft,
        PanelLeftClose,
        PanelRight,
        PanelRightClose,
        Pencil,
        Play,
        Plug,
        Plus,
        RotateCcw,
        Rows2,
        ScrollText,
        Search,
        Server,
        Settings,
        Settings2,
        SlidersHorizontal,
        Sparkles,
        Square,
        SquareArrowDown,
        SquareArrowUp,
        SquarePlus,
        SquareSplitHorizontal,
        SquareX,
        Star,
        Tag,
        Terminal,
        Type,
        User,
        Volume1,
        Volume2,
        VolumeOff,
        X,
    ]
);

pub const APP_LOGO: &str = "app-logo.png";
const APP_LOGO_PNG: &[u8] =
    include_bytes!("../../../packaging/linux/icons/hicolor/256x256/apps/io.github.zzwong.RexOx.png");
// The 128px artwork fits in an X11 property write without BIG-REQUESTS.
const X11_WINDOW_ICON_PNG: &[u8] =
    include_bytes!("../../../packaging/linux/icons/hicolor/128x128/apps/io.github.zzwong.RexOx.png");

pub fn window_icon(compositor: &str) -> Option<Arc<image::RgbaImage>> {
    if compositor != "X11" {
        return None;
    }
    static ICON: OnceLock<Option<Arc<image::RgbaImage>>> = OnceLock::new();
    ICON.get_or_init(|| {
        image::load_from_memory_with_format(X11_WINDOW_ICON_PNG, image::ImageFormat::Png)
            .ok()
            .map(|image| Arc::new(image.into_rgba8()))
    })
    .clone()
}

pub const TILE_HALO: &str = "settings/tile-halo.svg";
pub const TILE_REFLECTION: &str = "settings/tile-reflection.svg";
const TILE_MASKS: [(&str, &[u8]); 2] = [
    (TILE_HALO, include_bytes!("../assets/settings/tile-halo.svg")),
    (TILE_REFLECTION, include_bytes!("../assets/settings/tile-reflection.svg")),
];
const REFLECTION_PREFIX: &str = "settings/tile-reflection-";
/// How far down the tile the reflection's centre and radius sit at Glass's
/// sheen height, in the mask's 32-unit drawing.
const REFLECTION_REACH: f32 = 8.5;

/// The reflection mask for a sheen height in percent of Glass's.
pub fn tile_reflection(height: u8) -> SharedString {
    if height == 100 { TILE_REFLECTION.into() } else { format!("{REFLECTION_PREFIX}{height}.svg").into() }
}

/// The mask `tile-reflection.svg` draws, with the upper reflection's
/// height scaled. The lower glint stays where it is.
fn reflection_svg(reach: f32) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">
  <defs>
    <radialGradient id="light" fy=".36">
      <stop/>
      <stop offset=".38" stop-opacity=".70"/>
      <stop offset=".80" stop-opacity=".12"/>
      <stop offset="1" stop-opacity="0"/>
    </radialGradient>
    <clipPath id="face"><rect width="32" height="32" rx="8"/></clipPath>
  </defs>
  <g clip-path="url(#face)" fill="url(#light)">
    <ellipse cx="15" cy="{reach}" rx="24" ry="{reach}" transform="rotate(-8 15 {reach})"/>
    <ellipse cx="23" cy="29" rx="13" ry="2.5" opacity=".36" transform="rotate(-7 23 29)"/>
  </g>
</svg>
"#
    )
}

fn scaled_reflection(path: &str) -> Option<Vec<u8>> {
    let height: u8 = path.strip_prefix(REFLECTION_PREFIX)?.strip_suffix(".svg")?.parse().ok()?;
    let reach = REFLECTION_REACH * f32::from(height.min(crate::theme::IconKey::MAX)) / 100.0;
    Some(reflection_svg(reach).into_bytes())
}

pub struct AppIcons;

impl AssetSource for AppIcons {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if path == APP_LOGO {
            return Ok(Some(Cow::Borrowed(APP_LOGO_PNG)));
        }
        if path.starts_with("marks/") {
            return Ok(crate::marks::load(path).map(Cow::Borrowed));
        }
        let mask = || TILE_MASKS.into_iter().find_map(|(name, svg)| (path == name).then_some(svg));
        if let Some(svg) = crate::glyphs::load(path).or_else(mask) {
            return Ok(Some(Cow::Borrowed(svg)));
        }
        if let Some(svg) = scaled_reflection(path)
            .or_else(|| crate::chrome::pie_svg(path))
            .or_else(|| crate::settings_window::drawings::svg(path))
            .or_else(|| crate::raised_robot::load(path))
        {
            return Ok(Some(Cow::Owned(svg)));
        }
        if let Some((_, svg)) = CREATION_GLYPHS.iter().find(|(name, _)| name.path() == path) {
            return Ok(Some(Cow::Borrowed(svg)));
        }
        match RexIcons.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut entries = RexIcons.list(path)?;
        entries.extend(Assets.list(path)?);
        entries.extend(CREATION_GLYPHS.iter().map(|(name, _)| name.path()).filter(|p| p.starts_with(path)));
        let marks = crate::marks::paths();
        let bundled = TILE_MASKS.into_iter().map(|(name, _)| name).chain([APP_LOGO]);
        entries.extend(
            marks.chain(crate::glyphs::paths()).chain(bundled).filter(|m| m.starts_with(path)).map(SharedString::from),
        );
        entries.sort_unstable();
        entries.dedup();
        Ok(entries)
    }
}

pub const NEW_SESSION: IconName = IconName::SquarePlus;
pub const NEW_TAB: IconName = IconName::FolderPlus;
pub const NEW_WINDOW: IconName = IconName::CopyPlus;
pub const NEW_PANE: IconName = IconName::Grid2x2Plus;

// The menu and palette registries use Kit's closed IconName enum. Reserve
// three unused keys for our own silhouettes rather than bundling those assets.
const CREATION_GLYPHS: [(IconName, &[u8]); 3] = [
    (NEW_TAB, br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
        <path d="M2 19h20M3 19l2-12q.3-2 2.5-2h9Q18.7 5 19 7l2 12M9 12h6m-3-3v6"/>
    </svg>"#),
    (NEW_WINDOW, br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
        <rect x="2" y="3" width="20" height="18" rx="3"/><path d="M2 8h20M9 14.5h6m-3-3v6"/>
    </svg>"#),
    (NEW_PANE, br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
        <rect x="2" y="3" width="20" height="18" rx="3"/><path d="M8 3v18m4-9h6m-3-3v6"/>
    </svg>"#),
];

pub const REGULAR: f32 = 18.0;
pub const COMPACT: f32 = 16.0;

pub fn icon(name: IconName) -> Icon {
    sized(name, REGULAR)
}

pub fn compact(name: IconName) -> Icon {
    sized(name, COMPACT)
}

pub fn sized(name: IconName, side: f32) -> Icon {
    Icon::new(name).with_size(px(side))
}

/// The terminal stage paints directly to the scene instead of laying out elements.
pub fn paint(name: IconName, area: Bounds<Pixels>, side: f32, ink: Hsla, window: &mut Window, cx: &mut App) {
    let side = px(side);
    let bounds = Bounds { origin: area.center() - point(side / 2.0, side / 2.0), size: size(side, side) };
    let _ = window.paint_svg(bounds, name.path(), None, Default::default(), ink, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::IconKey;

    #[test]
    fn app_logo_is_listed_and_loads_as_png() {
        assert!(AppIcons.list("").unwrap().iter().any(|entry| entry.as_ref() == APP_LOGO));
        let bytes = AppIcons.load(APP_LOGO).unwrap().unwrap();
        let logo = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap();
        assert_eq!((logo.width(), logo.height()), (256, 256));
    }

    #[test]
    fn x11_windows_share_the_decoded_rex_icon() {
        let icon = window_icon("X11").unwrap();
        assert_eq!(icon.dimensions(), (128, 128));
        assert_eq!(icon.get_pixel(72, 39).0, [209, 150, 113, 255]);
        assert_eq!(icon.get_pixel(0, 0).0, [0, 0, 0, 0]);
        assert!(Arc::ptr_eq(&icon, &window_icon("X11").unwrap()));
        assert!(window_icon("Wayland").is_none());
    }

    #[test]
    fn creation_glyphs_are_distinct_and_do_not_replace_bundled_assets() {
        let mut seen = std::collections::HashSet::new();
        for name in [NEW_SESSION, NEW_TAB, NEW_WINDOW, NEW_PANE] {
            let path = name.path();
            assert_ne!(name, IconName::Plus);
            if name != NEW_SESSION {
                assert!(RexIcons.load(&path).unwrap().is_none());
                assert!(Assets.list(&path).unwrap().is_empty());
            }
            assert!(seen.insert(AppIcons.load(&path).unwrap().unwrap()));
        }
    }

    #[test]
    fn tiled_drag_handle_uses_a_bundled_icon() {
        assert!(matches!(RexIcons.load(&IconName::Move.path()).unwrap(), Some(Cow::Borrowed(_))));
    }

    #[test]
    fn shell_icons_are_listed_and_load_from_the_selected_assets() {
        for name in [
            IconName::Activity,
            IconName::BookOpen,
            IconName::Hourglass,
            IconName::ScrollText,
            IconName::Coffee,
            IconName::Container,
            IconName::Download,
        ] {
            let path = name.path();
            assert!(RexIcons.list("").unwrap().contains(&path), "{path}");
            assert!(matches!(RexIcons.load(&path).unwrap(), Some(Cow::Borrowed(bytes)) if !bytes.is_empty()), "{path}");
        }
    }

    #[test]
    fn marks_are_listed_and_load_as_the_bundled_svgs() {
        use std::{fs, path::Path};

        use rex_core::program::Program;

        let mut expected: Vec<_> =
            Program::ALL.into_iter().filter(|&p| p != Program::Lua).map(|p| format!("marks/{}.svg", p.key())).collect();
        expected.sort_unstable();
        let entries = AppIcons.list("marks/").unwrap();
        assert_eq!(entries.iter().map(|entry| entry.as_ref()).collect::<Vec<_>>(), expected);

        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let mut files: Vec<_> = fs::read_dir(assets.join("marks"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|file| file.extension().is_some_and(|ext| ext == "svg"))
            .collect();
        files.sort_unstable();
        assert_eq!(files, expected.iter().map(|path| assets.join(path)).collect::<Vec<_>>());
        for (path, file) in expected.iter().zip(files) {
            let svg = fs::read(file).unwrap();
            assert!(matches!(AppIcons.load(path).unwrap(), Some(Cow::Borrowed(bytes)) if bytes == svg), "{path}");
        }
    }

    #[test]
    fn tile_masks_are_listed_and_loaded_from_static_assets() {
        let entries = AppIcons.list("settings/").unwrap();
        for (path, expected) in TILE_MASKS {
            assert!(entries.iter().any(|entry| entry.as_ref() == path));
            assert!(matches!(AppIcons.load(path).unwrap(), Some(Cow::Borrowed(bytes)) if bytes == expected));
        }
    }

    #[test]
    fn the_reflection_at_glass_height_is_the_static_mask() {
        assert_eq!(tile_reflection(100).as_ref(), TILE_REFLECTION);
        let file = std::str::from_utf8(TILE_MASKS[1].1).unwrap();
        assert_eq!(reflection_svg(REFLECTION_REACH), file);
        for height in [0, 1, 53, 150, IconKey::MAX] {
            let path = tile_reflection(height);
            let Some(Cow::Owned(bytes)) = AppIcons.load(&path).unwrap() else { panic!("{path} doesn't load") };
            let reach = REFLECTION_REACH * f32::from(height) / 100.0;
            assert!(String::from_utf8(bytes).unwrap().contains(&format!(r#"ry="{reach}""#)), "{path}");
        }
        assert!(AppIcons.load("settings/tile-reflection-x.svg").ok().flatten().is_none());
    }
}
