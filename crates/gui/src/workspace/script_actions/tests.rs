use serde_json::json;

use super::script_action;

#[::core::prelude::v1::test]
fn script_returned_actions_skip_local_only_and_custom_schemes() {
    let actions = crate::actions::ClientActions::new();
    let list = [
        json!({"action": "client.agents.setup"}),
        json!({"action": "client.tab.goto", "args": {"index": 2}}),
        json!({"action": "client.agents.setup", "args": [true]}),
        json!({"action": crate::setting_actions::CUSTOM_SCHEMES_ACTION, "args": {"value": "always_open"}}),
    ];
    let allowed: Vec<_> = list.iter().filter_map(|action| script_action(&actions, action)).collect();
    assert_eq!(allowed, [("client.tab.goto", Some(&json!({"index": 2})))]);
}
