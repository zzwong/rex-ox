//! The solid glyphs on Settings' tiles, kept in `assets/glyphs` with where
//! each came from in `SOURCES.md` there.
//!
//! A Lucide outline scaled to a tile's size puts its strokes between
//! pixels. These are drawn for one pixel grid each, 16 or 20 px, and are
//! only ever shown at the size they were drawn for, so their edges land on
//! whole pixels at 1x and 2x. Most come from Fluent, whose 24 px drawings
//! are left out: their strokes are 1.5 px, which at 1x puts every inner
//! edge on a half pixel.
//!
//! An SVG in `$XDG_CONFIG_HOME/rex-gui/glyphs` replaces the glyph of its
//! name: `bell-16.svg` at one grid, or `bell.svg` at both. Only its shape
//! counts; the tile paints it in the style's ink.

use std::{path::Path, sync::OnceLock};

use gpui_kit::{
    component::{Icon, Sizable},
    px,
};

/// The grids the glyphs are drawn for, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grid {
    Px16,
    Px20,
}

impl Grid {
    pub const ALL: [Self; 2] = [Self::Px16, Self::Px20];

    pub const fn side(self) -> f32 {
        match self {
            Self::Px16 => 16.0,
            Self::Px20 => 20.0,
        }
    }
}

macro_rules! glyphs {
    ($($glyph:ident => $key:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Glyph {
            $($glyph,)*
        }

        impl Glyph {
            pub const ALL: &[Self] = &[$(Self::$glyph,)*];

            /// The name its files go by.
            pub const fn key(self) -> &'static str {
                match self {
                    $(Self::$glyph => $key,)*
                }
            }
        }

        pub fn path(g: Glyph, grid: Grid) -> &'static str {
            match (g, grid) {
                $(
                    (Glyph::$glyph, Grid::Px16) => concat!("glyphs/", $key, "-16.svg"),
                    (Glyph::$glyph, Grid::Px20) => concat!("glyphs/", $key, "-20.svg"),
                )*
            }
        }

        fn svg(g: Glyph, grid: Grid) -> &'static [u8] {
            match (g, grid) {
                $(
                    (Glyph::$glyph, Grid::Px16) => include_bytes!(concat!("../assets/glyphs/", $key, "-16.svg")),
                    (Glyph::$glyph, Grid::Px20) => include_bytes!(concat!("../assets/glyphs/", $key, "-20.svg")),
                )*
            }
        }
    };
}

glyphs! {
    Bell => "bell",
    Cloud => "cloud",
    Command => "command",
    Globe => "globe",
    Laptop => "laptop",
    Palette => "palette",
    Plug => "plug",
    Server => "server",
    Terminal => "terminal",
    Window => "window",
    Wrench => "wrench",
}

fn every() -> impl Iterator<Item = (Glyph, Grid)> {
    Glyph::ALL.iter().flat_map(|&g| Grid::ALL.map(move |grid| (g, grid)))
}

/// Replacement drawings, one slot per glyph and grid in `every`'s order.
type Overrides = Vec<Option<Vec<u8>>>;

/// The SVG behind an asset path, for the app's asset source.
pub fn load(asset: &str) -> Option<&'static [u8]> {
    load_from(asset, overrides())
}

fn load_from<'a>(asset: &str, overrides: &'a Overrides) -> Option<&'a [u8]> {
    let i = every().position(|(g, grid)| path(g, grid) == asset)?;
    let (g, grid) = every().nth(i)?;
    Some(overrides.get(i).and_then(Option::as_deref).unwrap_or(svg(g, grid)))
}

/// Read once: GPUI keeps each glyph it has drawn, so a file changed later
/// would show only at sizes not yet drawn.
fn overrides() -> &'static Overrides {
    static OVERRIDES: OnceLock<Overrides> = OnceLock::new();
    OVERRIDES.get_or_init(|| {
        // Tests draw the built-in glyphs whatever the account's config holds.
        let dir = if cfg!(test) { None } else { override_dir() };
        dir.map(|dir| read_overrides(&dir)).unwrap_or_default()
    })
}

pub fn override_dir() -> Option<std::path::PathBuf> {
    crate::themes::config_home().map(|config| config.join("rex-gui/glyphs"))
}

/// In `every`'s order: a glyph's file for one grid, else its file for
/// both, which is read once for the two.
fn read_overrides(dir: &Path) -> Overrides {
    Glyph::ALL
        .iter()
        .flat_map(|&g| {
            let both = std::cell::OnceCell::new();
            Grid::ALL.map(|grid| {
                read_override(&dir.join(format!("{}-{}.svg", g.key(), grid.side())))
                    .or_else(|| both.get_or_init(|| read_override(&dir.join(format!("{}.svg", g.key())))).clone())
            })
        })
        .collect()
}

/// The drawing in `path`, or none where there is no such file. A file that
/// can't be read or drawn is logged and left out.
fn read_override(path: &Path) -> Option<Vec<u8>> {
    if !path.try_exists().unwrap_or(true) {
        return None;
    }
    let skip = |why: &str| {
        eprintln!("rex-gui: skipping glyph override {}: {why}", path.display());
        None
    };
    match crate::themes::read_text_file(path, "glyph file") {
        Ok(text) => match sanitized(text.as_bytes()) {
            Some(svg) => Some(svg.into_bytes()),
            None => skip("it isn't an SVG that draws anything"),
        },
        Err(why) => skip(&why),
    }
}

/// The SVG as the parser GPUI draws with reads it, written out again, or
/// none if it draws nothing. `<image>` references are dropped unread: GPUI's
/// own parser would open any path one names, `/dev/zero` included.
fn sanitized(bytes: &[u8]) -> Option<String> {
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_data(bytes, &options).ok()?;
    let size = tree.size();
    (size.width() > 0.0 && size.height() > 0.0 && tree.root().has_children())
        .then(|| tree.to_string(&usvg::WriteOptions::default()))
}

/// Every asset path, for the asset source's listing.
pub fn paths() -> impl Iterator<Item = &'static str> {
    every().map(|(g, grid)| path(g, grid))
}

pub fn icon(g: Glyph, grid: Grid) -> Icon {
    Icon::default().path(path(g, grid)).with_size(px(grid.side()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn every_glyph_loads_at_every_grid() {
        for &g in Glyph::ALL {
            for grid in Grid::ALL {
                let asset = path(g, grid);
                let bytes = load(asset).unwrap_or_else(|| panic!("{asset} doesn't load"));
                let text = std::str::from_utf8(bytes).expect("utf-8");
                let side = grid.side();
                assert!(text.starts_with("<svg"), "{asset}");
                assert!(text.contains(&format!("viewBox=\"0 0 {side} {side}\"")), "{asset}");
                assert!(!text.contains("currentColor") && !text.contains("fill=\"#"), "{asset} sets its own colour");
                assert!(asset.starts_with("glyphs/") && asset.ends_with(&format!("-{side}.svg")), "{asset}");
            }
        }
        assert_eq!(paths().count(), Glyph::ALL.len() * Grid::ALL.len());
        assert!(load("glyphs/server-24.svg").is_none());
        assert!(load("icons/server.svg").is_none());
    }

    #[::core::prelude::v1::test]
    fn an_override_replaces_its_glyph_at_its_grid_and_a_broken_one_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let square = |side: u8| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {side} {side}"><rect x="2" y="2" width="12" height="12"/></svg>"#
            )
        };
        std::fs::write(dir.path().join("bell.svg"), square(16)).unwrap();
        std::fs::write(dir.path().join("bell-20.svg"), square(20)).unwrap();
        std::fs::write(dir.path().join("cloud-16.svg"), "<svg not closed").unwrap();
        std::fs::write(dir.path().join("cloud.svg"), r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#).unwrap();
        std::fs::create_dir(dir.path().join("globe.svg")).unwrap();
        std::fs::write(dir.path().join("unknown.svg"), square(16)).unwrap();
        let overrides = read_overrides(dir.path());
        let at = |g, grid| load_from(path(g, grid), &overrides).unwrap();

        assert_eq!(at(Glyph::Bell, Grid::Px16), sanitized(square(16).as_bytes()).unwrap().as_bytes());
        assert_eq!(at(Glyph::Bell, Grid::Px20), sanitized(square(20).as_bytes()).unwrap().as_bytes());
        for grid in Grid::ALL {
            assert_eq!(at(Glyph::Cloud, grid), svg(Glyph::Cloud, grid));
            assert_eq!(at(Glyph::Globe, grid), svg(Glyph::Globe, grid));
            assert_eq!(at(Glyph::Server, grid), svg(Glyph::Server, grid));
        }
        assert_eq!(overrides.iter().flatten().count(), 2);
        assert!(load_from("glyphs/unknown-16.svg", &overrides).is_none());
        assert!(read_overrides(&dir.path().join("missing")).iter().all(Option::is_none));
    }

    #[::core::prelude::v1::test]
    fn every_built_in_glyph_is_drawable() {
        for (g, grid) in every() {
            assert!(sanitized(svg(g, grid)).is_some(), "{}", path(g, grid));
        }
        assert_eq!(read_overrides(Path::new("/nonexistent")).len(), every().count());
    }

    #[::core::prelude::v1::test]
    fn an_override_reaches_gpui_without_the_images_it_names() {
        use base64::Engine as _;

        let dir = tempfile::tempdir().unwrap();
        let mut pixel = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut pixel, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header().unwrap().write_image_data(&[0, 0, 0, 255]).unwrap();
        }
        let file = dir.path().join("pixel.png");
        std::fs::write(&file, &pixel).unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(&pixel);
        let images = format!(
            r#"<image href="{}" width="16" height="16"/><image href="data:image/png;base64,{data}" width="16" height="16"/>"#,
            file.display()
        );
        let with_shape = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">{images}<rect x="2" y="2" width="12" height="12"/></svg>"#
        );
        // The parser's own resolvers would have read both into the drawing.
        let unguarded = usvg::Tree::from_data(with_shape.as_bytes(), &usvg::Options::default()).unwrap();
        assert_eq!(unguarded.to_string(&usvg::WriteOptions::default()).matches("<image").count(), 2);

        let drawn = sanitized(with_shape.as_bytes()).unwrap();
        assert!(!drawn.contains("<image") && !drawn.contains("pixel.png") && !drawn.contains("base64"), "{drawn}");
        assert!(drawn.contains("<path"), "{drawn}");
        let only_images = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">{images}</svg>"#);
        assert_eq!(sanitized(only_images.as_bytes()), None);

        std::fs::write(dir.path().join("bell.svg"), &with_shape).unwrap();
        std::fs::write(dir.path().join("plug-16.svg"), &only_images).unwrap();
        let overrides = read_overrides(dir.path());
        for grid in Grid::ALL {
            assert_eq!(load_from(path(Glyph::Bell, grid), &overrides).unwrap(), drawn.as_bytes());
        }
        assert_eq!(load_from(path(Glyph::Plug, Grid::Px16), &overrides).unwrap(), svg(Glyph::Plug, Grid::Px16));
    }

    #[::core::prelude::v1::test]
    fn every_file_is_a_glyph_with_a_recorded_source() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/glyphs");
        let mut on_disk: Vec<String> = std::fs::read_dir(dir)
            .expect("assets/glyphs")
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|name| name.ends_with(".svg"))
            .map(|name| format!("glyphs/{name}"))
            .collect();
        on_disk.sort();
        let mut named: Vec<String> = paths().map(str::to_owned).collect();
        named.sort();
        assert_eq!(on_disk, named);
        let sources = std::fs::read_to_string(format!("{dir}/SOURCES.md")).expect("SOURCES.md");
        for asset in paths() {
            let file = asset.trim_start_matches("glyphs/");
            assert!(sources.contains(&format!("| `{file}` |")), "{file} has no row in SOURCES.md");
        }
    }
}
