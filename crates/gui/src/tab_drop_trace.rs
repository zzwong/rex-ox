use std::io::Write;

use gpui_kit::{Bounds, Pixels};

pub(super) fn write_tab_drop_placement(
    file: &mut impl Write,
    ns: i64,
    requested: Option<Bounds<Pixels>>,
) -> std::io::Result<()> {
    writeln!(file, "{ns} tab-drop-placement {}", requested.is_some())?;
    if let Some(bounds) = requested {
        // Keep the capability marker stable for existing readers. The rectangle
        // is the app's logical-pixel request, not the WM's mapped geometry.
        writeln!(
            file,
            "{ns} tab-drop-requested-bounds {} {} {} {}",
            bounds.origin.x.as_f32(),
            bounds.origin.y.as_f32(),
            bounds.size.width.as_f32(),
            bounds.size.height.as_f32(),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tab_drop_tests {
    use super::*;
    use gpui_kit::{point, px, size};

    #[test]
    fn requested_bounds_preserve_logical_coordinates_and_the_capability_marker() {
        let mut log = Vec::new();
        let bounds = Bounds::new(point(px(-120.5), px(38.4)), size(px(640.8), px(480.0)));
        write_tab_drop_placement(&mut log, 123, Some(bounds)).unwrap();
        assert_eq!(
            String::from_utf8(log).unwrap(),
            "123 tab-drop-placement true\n123 tab-drop-requested-bounds -120.5 38.4 640.8 480\n",
        );
    }

    #[test]
    fn size_only_placement_does_not_claim_a_requested_origin() {
        let mut log = Vec::new();
        write_tab_drop_placement(&mut log, 456, None).unwrap();
        assert_eq!(String::from_utf8(log).unwrap(), "456 tab-drop-placement false\n");
    }
}
