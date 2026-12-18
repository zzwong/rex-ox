//! A QR code drawn as squares, for pairing another device.

use gpui_kit::{prelude::*, *};

/// A QR code's modules, dark or light, row by row.
#[derive(Clone, Debug, PartialEq)]
pub struct Matrix {
    pub width: usize,
    pub dark: Vec<bool>,
}

/// `text` as a QR code at error correction level M, the level
/// `rex server tailscale pair` uses, so both show the same code.
pub fn matrix(text: &str) -> Option<Matrix> {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M).ok()?;
    Some(Matrix { width: code.width(), dark: code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect() })
}

/// The code on paper, with the four-module quiet zone scanners need,
/// `module` px per module.
pub fn view(m: Matrix, module: f32, ink: Hsla, paper: Hsla) -> impl IntoElement {
    const QUIET: usize = 4;
    let side = (m.width + 2 * QUIET) as f32 * module;
    div()
        .id("pairing-qr")
        .size(px(side))
        .flex_shrink_0()
        .rounded(px(module * 2.0))
        .bg(paper)
        .role(Role::Image)
        .aria_label("Pairing QR code")
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    for (i, _) in m.dark.iter().enumerate().filter(|(_, d)| **d) {
                        let (x, y) = ((i % m.width + QUIET) as f32, (i / m.width + QUIET) as f32);
                        let at = bounds.origin + point(px(x * module), px(y * module));
                        window.paint_quad(fill(Bounds { origin: at, size: size(px(module), px(module)) }, ink));
                    }
                },
            )
            .size_full(),
        )
}

#[cfg(test)]
mod tests {
    use super::matrix;

    #[::core::prelude::v1::test]
    fn a_tailnet_address_fits_a_small_code() {
        let m = matrix("https://devbox.tail1234.ts.net").unwrap();
        assert_eq!(m.width, 29, "version 3, like the CLI's code for an address this long");
        assert_eq!(m.dark.len(), 29 * 29);
        // The top-left finder pattern starts with seven dark modules.
        assert!(m.dark[..7].iter().all(|d| *d));
        assert!(!m.dark[7]);
    }
}
