use super::tests::{DeclineCase, callback, expect_unsupported_event, unrouted_perform};

#[tokio::test]
async fn declines_cross_server_callback() {
    expect_unsupported_event(callback(), DeclineCase::Fast).await;
}

#[tokio::test]
async fn declines_unrouted_perform() {
    expect_unsupported_event(unrouted_perform(), DeclineCase::Fast).await;
}

#[tokio::test]
async fn callback_decline_stays_on_the_receiving_connection() {
    expect_unsupported_event(callback(), DeclineCase::Reconnect).await;
}

#[tokio::test]
async fn perform_decline_stays_on_the_receiving_connection() {
    expect_unsupported_event(unrouted_perform(), DeclineCase::Reconnect).await;
}

#[tokio::test]
async fn callback_decline_is_not_resubmitted_after_not_found() {
    expect_unsupported_event(callback(), DeclineCase::Expired).await;
}

#[tokio::test]
async fn perform_decline_is_not_resubmitted_after_not_found() {
    expect_unsupported_event(unrouted_perform(), DeclineCase::Expired).await;
}
