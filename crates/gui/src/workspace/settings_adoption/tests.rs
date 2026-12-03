use serde_json::json;

use super::{AgentRoute, agent_route, named_agent_settings};

#[::core::prelude::v1::test]
fn the_custom_agent_route_opens_the_editor_without_writing() {
    let value = json!("custom");
    let settings = crate::settings::Settings {
        ssh_agent_socket: "/var/tmp/saved.sock".to_owned(),
        ..crate::settings::Settings::default()
    };
    assert_eq!(agent_route(Some(&value)), AgentRoute::Custom);
    assert_eq!(agent_route(Some(&json!("system"))), AgentRoute::Apply);
    assert_eq!(agent_route(Some(&json!("secretive"))), AgentRoute::Apply);
    assert_eq!(agent_route(Some(&json!("1password"))), AgentRoute::Named("1password"));
    assert_eq!(settings.ssh_agent_socket, "/var/tmp/saved.sock", "Custom writes nothing by itself");
}

#[::core::prelude::v1::test]
fn an_unknown_named_agent_leaves_the_socket_unchanged() {
    let settings = crate::settings::Settings {
        ssh_agent_socket: "/var/tmp/saved.sock".to_owned(),
        ..crate::settings::Settings::default()
    };
    assert_eq!(
        named_agent_settings(&settings, "1password", None),
        Err("1password isn't available; the SSH agent is unchanged".to_owned())
    );
    assert_eq!(settings.ssh_agent_socket, "/var/tmp/saved.sock");

    let agent = crate::known_agents::KnownAgent {
        key: "1password",
        label: crate::known_agents::agent_label("1password"),
        path: std::path::PathBuf::from("/var/tmp/agent.sock"),
    };
    let (found, next) = named_agent_settings(&settings, "1password", Some(agent.clone())).unwrap();
    assert_eq!(found, agent);
    assert_eq!(next.ssh_agent_socket, "/var/tmp/agent.sock");
    assert_eq!(settings.ssh_agent_socket, "/var/tmp/saved.sock");
}
