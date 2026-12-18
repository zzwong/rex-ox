use super::*;

const READY: Facts =
    Facts { revision: Some(25), creator: Some(CreatorState::Offered), attached: true, terminal: true, remote: true };

#[::core::prelude::v1::test]
fn a_transfer_needs_r23_the_fs_block_and_an_attached_terminal() {
    assert_eq!(availability(READY), Ok(()));
    assert_eq!(availability(Facts { revision: Some(23), ..READY }), Ok(()));
    // Not asked yet isn't a refusal: the action asks before it offers anything.
    assert_eq!(availability(Facts { creator: None, ..READY }), Ok(()));
    for revision in [20, 22] {
        assert_eq!(availability(Facts { revision: Some(revision), ..READY }), Err(Unavailable::RequiresRevision));
    }
    assert_eq!(availability(Facts { revision: None, ..READY }), Err(Unavailable::Disconnected));
    assert_eq!(availability(Facts { creator: Some(CreatorState::Missing), ..READY }), Err(Unavailable::NoCreator));
    assert_eq!(
        availability(Facts { creator: Some(CreatorState::Unavailable), ..READY }),
        Err(Unavailable::CreatorDown)
    );
    assert_eq!(availability(Facts { attached: false, ..READY }), Err(Unavailable::NoSession));
    assert_eq!(availability(Facts { terminal: false, ..READY }), Err(Unavailable::NoPane));
    // An old server says so before it is asked what it offers.
    assert_eq!(
        availability(Facts {
            revision: Some(20),
            creator: Some(CreatorState::Missing),
            attached: false,
            terminal: false,
            remote: false
        }),
        Err(Unavailable::RequiresRevision)
    );
    for why in [
        Unavailable::Disconnected,
        Unavailable::RequiresRevision,
        Unavailable::NoCreator,
        Unavailable::CreatorDown,
        Unavailable::NoSession,
        Unavailable::NoPane,
    ] {
        assert!(!why.message().is_empty() && why.brief().chars().count() <= 23, "{why:?}");
    }
    assert_eq!(Unavailable::CreatorDown.message(), "File copying isn't available on this Rex server right now.");
    assert_eq!(Unavailable::CreatorDown.brief(), "Not available right now");
}

#[::core::prelude::v1::test]
fn a_local_pane_offers_explicit_transfers_but_refuses_desktop_drops() {
    let local = Facts { remote: false, ..READY };
    assert_eq!(availability(local), Ok(()));
    assert_eq!(folder_drop_availability(local), Err(Unavailable::LocalPane));
    assert_eq!(Unavailable::LocalPane.message(), "Needs a remote terminal pane");
    assert_eq!(folder_drop_availability(READY), Ok(()));
    assert_eq!(folder_drop_availability(Facts { revision: Some(20), ..READY }), Err(Unavailable::RequiresRevision));
}
