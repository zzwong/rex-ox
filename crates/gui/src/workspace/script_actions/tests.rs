use serde_json::json;

use super::script_action;

#[::core::prelude::v1::test]
fn script_returned_actions_skip_local_only_and_custom_schemes() {
    let actions = crate::actions::ClientActions::new();
    let list = [
        json!({"action": "client.agents.setup"}),
        json!({"action": "client.update.install"}),
        json!({"action": "client.update.accept_when_idle"}),
        json!({"action": "client.tab.goto", "args": {"index": 2}}),
        json!({"action": "client.agents.setup", "args": [true]}),
        json!({"action": crate::setting_actions::CUSTOM_SCHEMES_ACTION, "args": {"value": "always_open"}}),
    ];
    let allowed: Vec<_> = list.iter().filter_map(|action| script_action(&actions, action)).collect();
    assert_eq!(allowed, [("client.tab.goto", Some(&json!({"index": 2})))]);
}

#[::core::prelude::v1::test]
fn servers_cannot_choose_the_ssh_agent() {
    use crate::setting_actions::{SSH_AGENT, SSH_AGENT_SOCKET};
    let actions = crate::actions::ClientActions::new();
    let socket = json!({"value": "/var/tmp/example.sock"});
    let agent = json!({"value": "system"});
    for (name, args) in [(SSH_AGENT_SOCKET, &socket), (SSH_AGENT, &agent)] {
        assert_eq!(script_action(&actions, &json!({"action": name, "args": args})), None, "{name}");
        let chosen = actions.command(name, Some(args)).unwrap();
        assert!(super::chooses_ssh_agent(&chosen), "{name}");
    }
    let picker = actions.command(SSH_AGENT, None).unwrap();
    assert!(!super::chooses_ssh_agent(&picker));
}
