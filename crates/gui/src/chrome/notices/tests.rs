use super::{HorizontalAlign, NotificationPosition, VerticalAnchor, toast_anchor};

#[::core::prelude::v1::test]
fn toast_anchor_covers_all_six_positions() {
    assert_eq!(
        toast_anchor(NotificationPosition::TopLeft, (46.0, 0.0), 1.0),
        (VerticalAnchor::Top(64.0), HorizontalAlign::Left)
    );
    assert_eq!(
        toast_anchor(NotificationPosition::TopCenter, (46.0, 0.0), 1.0),
        (VerticalAnchor::Top(64.0), HorizontalAlign::Center)
    );
    assert_eq!(
        toast_anchor(NotificationPosition::TopRight, (46.0, 0.0), 1.0),
        (VerticalAnchor::Top(64.0), HorizontalAlign::Right)
    );
    assert_eq!(
        toast_anchor(NotificationPosition::BottomLeft, (46.0, 0.0), 1.0),
        (VerticalAnchor::Bottom(32.0), HorizontalAlign::Left)
    );
    assert_eq!(
        toast_anchor(NotificationPosition::BottomCenter, (46.0, 0.0), 1.0),
        (VerticalAnchor::Bottom(32.0), HorizontalAlign::Center)
    );
    assert_eq!(
        toast_anchor(NotificationPosition::BottomRight, (46.0, 0.0), 1.0),
        (VerticalAnchor::Bottom(32.0), HorizontalAlign::Right)
    );
    // With the toolbar below the panes, the top ones go to the top edge
    // and the bottom ones clear the toolbar.
    assert_eq!(toast_anchor(NotificationPosition::TopLeft, (0.0, 38.0), 1.0).0, VerticalAnchor::Top(18.0));
    assert_eq!(toast_anchor(NotificationPosition::BottomLeft, (0.0, 38.0), 1.0).0, VerticalAnchor::Bottom(70.0));
}
