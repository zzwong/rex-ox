use super::*;
use crate::{palette::Action, workspace::file_transfer::tests::titles};

#[::core::prelude::v1::test]
fn a_stuck_chooser_can_be_abandoned_without_accepting_its_late_reply() {
    let mut transfers = Transfers::default();
    let flow = transfers.wait(Wait::Chooser);
    let page = Page::Chooser { flow, direction: Direction::Download };
    assert_eq!(titles(&page), ["Keep Waiting", "Abandon Chooser"]);
    assert_eq!(page.rows().0[0].action, Action::Back);
    assert_eq!(page.rows().0[1].action, Action::Transfer(Choice::AbandonChooser));
    transfers.abandon_chooser(flow);
    let next = transfers.wait(Wait::Work);
    assert!(!transfers.waited(flow));
    transfers.abandon_chooser(flow);
    assert!(transfers.waited(next));
}
