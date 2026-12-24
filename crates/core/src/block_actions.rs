//! The actions a block type publishes in `block_creator.list`.

use serde_json::Value;

/// One published action and the `block.method` call that runs it.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockAction {
    pub title: Option<String>,
    pub method: String,
    /// The arguments Rex fixed for this action, to send unchanged.
    pub args: Option<Value>,
}

/// Finds the action `name`, such as `com.example.lab.ten`, for a block that `creator` made on `host`, if named.
pub fn find(list: &Value, creator: &str, host: Option<&str>, name: &str) -> Option<BlockAction> {
    let action = name.strip_prefix(creator)?.strip_prefix('.')?;
    let row = list["creators"].as_array()?.iter().find(|row| {
        // The same block type on another host can come from a different plugin.
        row["name"] == creator && host.is_none_or(|host| row["host_id"] == host)
    })?;
    row["api"]["methods"].as_object()?.iter().find_map(|(method, spec)| {
        let found = spec["actions"].as_array()?.iter().find(|a| a["name"] == action)?;
        Some(BlockAction {
            title: found["title"].as_str().filter(|title| !title.is_empty()).map(str::to_owned),
            method: method.clone(),
            args: found.get("args").filter(|args| !args.is_null()).cloned(),
        })
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn list() -> Value {
        json!({"generation": 4, "creators": [
            {"name": "com.superlogical.terminal", "host_id": "host-a", "api": {"methods": {
                "write": {"description": "Send input."},
                "clear": {"actions": [{"name": "clear", "title": "Clear Terminal"}]},
            }}},
            {"name": "com.example.lab", "title": "Lab Counter", "host_id": "host-a", "plugin": "lab", "api": {"methods": {
                "ask": {"action": {"title": "Ask"}, "actions": [{"name": "ask", "title": "Ask For A Name", "danger": 3}]},
                "bump": {"actions": [
                    {"name": "bump", "title": "Add One", "repeats": true},
                    {"name": "ten", "title": "Add Ten", "args": {"by": 10, "later": [1]}},
                ]},
                "bare": {"actions": [{"name": "bare", "args": null}]},
                "hush": {"action": {"title": "Ask Quietly"}},
            }}},
        ]})
    }

    fn found(name: &str) -> Option<BlockAction> {
        find(&list(), "com.example.lab", None, name)
    }

    #[test]
    fn an_action_names_its_method_and_keeps_the_arguments_rex_fixed() {
        let ten = found("com.example.lab.ten").unwrap();
        assert_eq!((ten.method.as_str(), ten.args), ("bump", Some(json!({"by": 10, "later": [1]}))));
        let bump = found("com.example.lab.bump").unwrap();
        assert_eq!((bump.method.as_str(), bump.args), ("bump", None));
        let ask = found("com.example.lab.ask").unwrap();
        assert_eq!((ask.method.as_str(), ask.title.as_deref()), ("ask", Some("Ask For A Name")));
        let bare = found("com.example.lab.bare").unwrap();
        assert_eq!(bare, BlockAction { title: None, method: "bare".into(), args: None });
    }

    #[test]
    fn only_actions_the_block_type_publishes_are_found() {
        for name in ["com.example.lab.nope", "com.example.lab.hush", "com.example.lab", "com.example.labask", "ask"] {
            assert_eq!(found(name), None, "{name}");
        }
        assert_eq!(found("com.superlogical.terminal.clear"), None);
        assert_eq!(find(&list(), "com.example", None, "com.example.lab.ask"), None);
        assert_eq!(find(&json!({}), "com.example.lab", None, "com.example.lab.ask"), None);
    }

    #[test]
    fn a_block_on_another_host_needs_that_hosts_row() {
        let on = |host| find(&list(), "com.example.lab", Some(host), "com.example.lab.ask");
        assert!(on("host-a").is_some());
        assert_eq!(on("host-b"), None);
    }
}
