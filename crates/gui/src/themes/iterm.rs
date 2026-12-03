//! iTerm2's XML property list format. Components in the Display P3 space are
//! converted to sRGB; "Calibrated" components are read as sRGB. Rex has no
//! per-color alpha.

use roxmltree::{Document, Node, ParsingOptions};

use super::{TerminalColors, Theme};

pub fn parse_iterm(name: &str, text: &str) -> Result<Theme, String> {
    // Apple plists declare a DOCTYPE. Do not install an external entity resolver.
    // A full 256-color plist can include whitespace, alpha and color space for every entry.
    let options = ParsingOptions { allow_dtd: true, nodes_limit: 16_384, ..ParsingOptions::default() };
    let doc = Document::parse_with_options(text, options).map_err(|e| format!("Invalid iTerm2 colors XML: {e}"))?;
    let root = doc.root_element();
    let dict = root.first_element_child().filter(|n| n.has_tag_name("dict"));
    let dict = dict.filter(|n| root.has_tag_name("plist") && n.next_sibling_element().is_none());
    let dict = dict.ok_or("Expected an iTerm2 colors property-list dictionary.")?;
    let mut colors = TerminalColors::default();
    for entry in entries(dict) {
        let (key, value) = entry.ok_or("Invalid iTerm2 colors property-list entry.")?;
        let slot = match key {
            "Foreground Color" => &mut colors.fg,
            "Background Color" => &mut colors.bg,
            "Cursor Color" => &mut colors.cursor,
            "Cursor Text Color" => &mut colors.cursor_text,
            "Selection Color" => &mut colors.selection,
            "Selected Text Color" => &mut colors.selection_text,
            _ => {
                let Some(i) = key.strip_prefix("Ansi ").and_then(|s| s.strip_suffix(" Color")) else { continue };
                let Ok(i) = i.parse::<u8>() else { continue };
                if let Some(slot) = colors.ansi.get_mut(usize::from(i)) {
                    slot
                } else {
                    if let Some(color) = rgb(value) {
                        colors.extended.overrides.insert(i, color);
                    }
                    continue;
                }
            }
        };
        *slot = rgb(value);
    }
    if !colors.has_colors() {
        return Err("No valid terminal colors found in the iTerm2 colors file.".to_owned());
    }
    Ok(colors.into_theme(name))
}

fn entries<'a, 'input>(dict: Node<'a, 'input>) -> impl Iterator<Item = Option<(&'a str, Node<'a, 'input>)>> {
    let mut children = dict.children().filter(Node::is_element);
    std::iter::from_fn(move || {
        let key = children.next()?;
        let value = children.next();
        Some(if key.has_tag_name("key") { key.text().zip(value) } else { None })
    })
}

fn rgb(node: Node<'_, '_>) -> Option<u32> {
    if !node.has_tag_name("dict") {
        return None;
    }
    let mut space = ColorSpace::Srgb;
    let mut channels = [None; 3];
    for entry in entries(node) {
        let (key, value) = entry?;
        let i = match key {
            "Red Component" => 0,
            "Green Component" => 1,
            "Blue Component" => 2,
            "Color Space" => {
                space = ColorSpace::parse(value.text()?);
                continue;
            }
            _ => continue,
        };
        if !value.has_tag_name("real") && !value.has_tag_name("integer") {
            return None;
        }
        let v = value.text()?.trim().parse::<f64>().ok()?;
        if !(0.0..=1.0).contains(&v) {
            return None;
        }
        channels[i] = Some(v);
    }
    Some(space.to_srgb([channels[0]?, channels[1]?, channels[2]?]))
}

#[derive(Clone, Copy)]
enum ColorSpace {
    Srgb,
    DisplayP3,
}

impl ColorSpace {
    fn parse(value: &str) -> Self {
        if value.trim().eq_ignore_ascii_case("p3") || value.trim().eq_ignore_ascii_case("display p3") {
            Self::DisplayP3
        } else {
            // "sRGB" and "Calibrated" both name the sRGB space here.
            Self::Srgb
        }
    }

    /// Display P3 shares sRGB's transfer function, so only its primaries differ.
    fn to_srgb(self, encoded: [f64; 3]) -> u32 {
        let [r, g, b] = encoded.map(decode);
        let [r, g, b] = match self {
            Self::Srgb => [r, g, b],
            Self::DisplayP3 => [
                1.224_940_2 * r - 0.224_940_2 * g,
                -0.042_056_96 * r + 1.042_056_96 * g,
                -0.019_637_55 * r - 0.078_636_05 * g + 1.098_273_6 * b,
            ],
        };
        (channel(r) << 16) | (channel(g) << 8) | channel(b)
    }
}

fn decode(v: f64) -> f64 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn encode(v: f64) -> f64 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

fn channel(linear: f64) -> u32 {
    (encode(linear) * 255.0).round().clamp(0.0, 255.0) as u32
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::parse_iterm;

    const DICT: &str = "<key>Background Color</key><dict>\
        <key>Red Component</key><real>0.9</real>\
        <key>Green Component</key><real>0.1</real>\
        <key>Blue Component</key><real>0.1</real>\
        <key>Color Space</key><string>{space}</string></dict>\
        <key>Foreground Color</key><dict>\
        <key>Red Component</key><real>0.5</real>\
        <key>Green Component</key><integer>0</integer>\
        <key>Blue Component</key><integer>1</integer>\
        <key>Color Space</key><string>Calibrated</string></dict>";

    fn parse(space: &str) -> super::Theme {
        let xml = format!("<plist><dict>{}</dict></plist>", DICT.replace("{space}", space));
        parse_iterm("Space", &xml).unwrap()
    }

    #[test]
    fn display_p3_red_converts_to_srgb_while_calibrated_stays_srgb() {
        let p3 = parse("P3");
        assert_eq!(p3.bg, 0xfb0000);
        assert_eq!(p3.fg, 0x8000ff);
        assert_eq!(parse("sRGB").bg, 0xe61a1a);
        assert_eq!(parse("sRGB"), parse("Calibrated"));
    }

    #[test]
    fn sparse_extended_entries_are_importable_without_base_colors() {
        let color = "<dict><key>Red Component</key><real>0.9</real>\
            <key>Green Component</key><real>0.1</real><key>Blue Component</key><real>0.1</real>\
            <key>Color Space</key><string>P3</string></dict>";
        let xml = format!(
            "<plist><dict><key>Ansi 16 Color</key>{color}<key>Ansi 255 Color</key>{color}\
             <key>Ansi 255 Color</key><string>invalid</string><key>Ansi 256 Color</key>{color}</dict></plist>",
        );
        let theme = parse_iterm("Extended", &xml).unwrap();
        assert!(theme.extended.enabled);
        assert!(!theme.extended.regenerate);
        assert_eq!(theme.extended.overrides, BTreeMap::from([(16, 0xfb0000), (255, 0xfb0000)]));
        assert_eq!(theme.extended_colors()[21 - 16], 0x0000ff);

        let out_of_range = format!("<plist><dict><key>Ansi 256 Color</key>{color}</dict></plist>");
        assert!(parse_iterm("Out of range", &out_of_range).is_err());
    }

    #[test]
    fn accepts_a_full_256_color_plist() {
        use std::fmt::Write as _;

        let mut xml = String::from("<plist>\n<dict>\n");
        for i in 0..256 {
            writeln!(
                xml,
                "    <key>Ansi {i} Color</key>\n    <dict>\n\
                        <key>Red Component</key><real>0.5</real>\n\
                        <key>Green Component</key><real>0</real>\n\
                        <key>Blue Component</key><real>1</real>\n\
                        <key>Alpha Component</key><real>1</real>\n\
                        <key>Color Space</key><string>sRGB</string>\n    </dict>",
            )
            .unwrap();
        }
        xml.push_str("</dict>\n</plist>");
        let theme = parse_iterm("Full", &xml).unwrap();
        assert_eq!(theme.ansi, [0x8000ff; 16]);
        assert_eq!(theme.extended.overrides.len(), 240);
        assert_eq!(theme.extended_colors(), [0x8000ff; 240]);
    }
}
