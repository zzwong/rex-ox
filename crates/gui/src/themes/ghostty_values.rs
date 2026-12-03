use std::{collections::BTreeMap, sync::OnceLock};

use super::{hex, trim_ghostty_value};

// Ghostty's config reader removes one outer pair of double quotes, without
// interpreting escapes. Individual value parsers handle their own whitespace.
pub(super) fn unquote(value: &str) -> &str {
    let value = trim_ghostty_value(value);
    value.strip_prefix('"').and_then(|inner| inner.strip_suffix('"')).unwrap_or(value)
}

pub(super) fn bool_value(value: Option<&str>) -> Option<bool> {
    match value {
        None | Some("1" | "t" | "T" | "true") => Some(true),
        Some("" | "0" | "f" | "F" | "false") => Some(false),
        _ => None,
    }
}

pub(super) fn color(value: &str) -> Option<u32> {
    let value = trim_ghostty_value(value);
    if let Some(digits) = value.strip_prefix('#') {
        return packed_hex(digits);
    }
    if matches!(value.len(), 3 | 6) && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        // An X11 name takes precedence over bare hex.
        return named_color(value).or_else(|| packed_hex(value));
    }
    if let Some(channels) = value.strip_prefix("rgb:") {
        return rgb(channels.split('/'), hex_channel);
    }
    if let Some(channels) = value.strip_prefix("rgbi:") {
        return rgb(channels.split('/'), intensity);
    }
    named_color(value)
}

fn packed_hex(digits: &str) -> Option<u32> {
    if !matches!(digits.len(), 3 | 6 | 9 | 12) || !digits.is_ascii() {
        return None;
    }
    let width = digits.len() / 3;
    rgb([&digits[..width], &digits[width..2 * width], &digits[2 * width..]].into_iter(), hex_channel)
}

fn rgb<'a>(mut channels: impl Iterator<Item = &'a str>, parse: impl Fn(&str) -> Option<u8>) -> Option<u32> {
    let [r, g, b] = [parse(channels.next()?)?, parse(channels.next()?)?, parse(channels.next()?)?];
    channels.next().is_none().then(|| u32::from_be_bytes([0, r, g, b]))
}

fn hex_channel(digits: &str) -> Option<u8> {
    if !(1..=4).contains(&digits.len()) || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let number = u32::from_str_radix(digits, 16).ok()?;
    Some((number * 255 / ((1 << (digits.len() * 4)) - 1)) as u8)
}

fn intensity(value: &str) -> Option<u8> {
    // Ghostty accepts signed decimal fractions, not exponents, and uses up to
    // 15 fractional digits to calculate the channel.
    let number = value.strip_prefix(['+', '-']).unwrap_or(value);
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if whole.is_empty() && fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let whole = whole.bytes().try_fold(0u8, |n, byte| {
        let digit = byte.checked_sub(b'0').filter(|&digit| digit <= 9)?;
        n.checked_mul(10)?.checked_add(digit)
    })?;
    let fraction = &fraction[..fraction.len().min(15)];
    let fraction_value = fraction.parse::<u64>().unwrap_or(0) as f64 / 10u64.pow(fraction.len() as u32) as f64;
    let magnitude = f64::from(whole) + fraction_value;
    let signed = if value.starts_with('-') { -magnitude } else { magnitude };
    (0.0..=1.0).contains(&signed).then_some((signed * 255.0) as u8)
}

fn named_color(value: &str) -> Option<u32> {
    // X11 names are ASCII, case-insensitive, and at most 22 bytes in the table.
    if value.len() > 22 || !value.is_ascii() {
        return None;
    }
    static COLORS: OnceLock<BTreeMap<&'static str, u32>> = OnceLock::new();
    let colors = COLORS.get_or_init(|| {
        include_str!("x11-rgb.txt")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| {
                let (rgb, name) = line.split_once(' ').unwrap();
                (name, hex(rgb).unwrap())
            })
            .collect()
    });
    colors.get(value.to_ascii_lowercase().as_str()).copied()
}

pub(super) fn palette_index(value: &str) -> Option<u8> {
    let value = trim_ghostty_value(value);
    let negative = value.starts_with('-');
    let value = value.strip_prefix(['+', '-']).unwrap_or(value);
    let (base, digits) = match value.as_bytes() {
        [b'0', b'b' | b'B', ..] => (2, &value[2..]),
        [b'0', b'o' | b'O', ..] => (8, &value[2..]),
        [b'0', b'x' | b'X', ..] => (16, &value[2..]),
        _ => (10, value),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') {
        return None;
    }
    let index = digits.bytes().filter(|&byte| byte != b'_').try_fold(0u8, |index, byte| {
        let digit = char::from(byte).to_digit(u32::from(base))? as u8;
        index.checked_mul(base)?.checked_add(digit)
    })?;
    (!negative || index == 0).then_some(index)
}
