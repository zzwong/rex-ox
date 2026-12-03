use super::tab_move_changes_order;

#[::core::prelude::v1::test]
fn a_drop_that_changes_nothing_is_not_a_request() {
    use crate::chrome::tab_drag::Move;
    let drop = |tab: &str, before: Option<&str>| Move { tab: tab.to_owned(), before: before.map(str::to_owned) };
    let ids = ["a", "b", "c"];
    assert!(!tab_move_changes_order(&ids, &drop("a", Some("b"))), "a is already before b");
    assert!(!tab_move_changes_order(&ids, &drop("a", Some("a"))), "a tab cannot go before itself");
    assert!(!tab_move_changes_order(&ids, &drop("c", None)), "c is already last");
    assert!(tab_move_changes_order(&ids, &drop("b", Some("a"))));
    assert!(tab_move_changes_order(&ids, &drop("b", None)));
    assert!(!tab_move_changes_order(&ids, &drop("gone", Some("a"))), "the server has no such tab");
    assert!(!tab_move_changes_order(&ids, &drop("c", Some("gone"))), "the neighbour left");
}
