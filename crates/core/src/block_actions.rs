//! The actions a block type publishes in `block_creator.list`.

use serde_json::{Map, Value};

/// One published action and the `block.method` call that runs it.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockAction {
    pub title: Option<String>,
    pub method: String,
    /// The arguments Rex fixed for this action, to send unchanged.
    pub args: Option<Value>,
}

/// Finds an action the block type publishes, such as `com.example.lab.ten` for blocks `com.example.lab` made.
fn published(list: &Value, creator: &str, name: &str) -> Option<BlockAction> {
    let (action, methods) = lookup(list, creator, name)?;
    methods.iter().find_map(|(method, spec)| {
        let found = spec["actions"].as_array()?.iter().find(|a| a["name"] == action)?;
        Some(BlockAction::new(method, found))
    })
}

/// Finds the action the user bound to a key. It may be one the block type keeps out of palettes.
pub fn for_key(list: &Value, creator: &str, name: &str) -> Option<BlockAction> {
    published(list, creator, name).or_else(|| {
        let (action, methods) = lookup(list, creator, name)?;
        // From r69 to r71 a method describes its own action here, under the method's name.
        let own = methods.get(action)?.get("action").filter(|own| own.is_object())?;
        Some(BlockAction::new(action, own))
    })
}

/// Splits an action's full name into its own name and the methods of the block type it belongs to.
fn lookup<'l, 'n>(list: &'l Value, creator: &str, name: &'n str) -> Option<(&'n str, &'l Map<String, Value>)> {
    let action = name.strip_prefix(creator)?.strip_prefix('.')?;
    // `client.action` also uses the session server's row for a pane that another host runs.
    let row = list["creators"].as_array()?.iter().find(|row| row["name"] == creator)?;
    Some((action, row["api"]["methods"].as_object()?))
}

impl BlockAction {
    fn new(method: &str, spec: &Value) -> Self {
        Self {
            title: spec["title"].as_str().filter(|title| !title.is_empty()).map(str::to_owned),
            method: method.to_owned(),
            args: spec.get("args").filter(|args| !args.is_null()).cloned(),
        }
    }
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
                "fixed": {"action": {"title": "Add Five", "args": {"by": 5}}},
                "ten": {"action": {"title": "Not The Published One"}},
                "plain": {"description": "No action."},
                "blank": {"action": null},
            }}},
        ]})
    }

    fn found(name: &str) -> Option<BlockAction> {
        published(&list(), "com.example.lab", name)
    }

    fn bound(name: &str) -> Option<BlockAction> {
        for_key(&list(), "com.example.lab", name)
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
        for name in ["com.example.lab.nope", "com.example.lab", "com.example.labask", "ask", "com.example.lab.plain"] {
            assert_eq!(found(name), None, "{name}");
            assert_eq!(bound(name), None, "{name}");
        }
        assert_eq!(found("com.superlogical.terminal.clear"), None);
        assert_eq!(published(&list(), "com.example", "com.example.lab.ask"), None);
        assert_eq!(for_key(&json!({}), "com.example.lab", "com.example.lab.ask"), None);
    }

    #[test]
    fn only_a_key_finds_an_action_kept_out_of_palettes() {
        for name in ["com.example.lab.hush", "com.example.lab.fixed"] {
            assert_eq!(found(name), None, "{name}");
        }
        let hush = bound("com.example.lab.hush").unwrap();
        assert_eq!(hush, BlockAction { title: Some("Ask Quietly".into()), method: "hush".into(), args: None });
        assert_eq!(bound("com.example.lab.fixed").unwrap().args, Some(json!({"by": 5})));
        assert_eq!(bound("com.example.lab.blank"), None);
    }

    #[test]
    fn a_key_finds_the_same_action_in_the_r69_and_r72_lists() {
        let list = |methods: Value| json!({"creators": [{"name": "com.example.lab", "api": {"methods": methods}}]});
        let bump = json!([
            {"name": "bump", "title": "Add One"},
            {"name": "ten", "title": "Add Ten", "args": {"by": 10}},
        ]);
        let r69 = list(json!({
            "ask": {"action": {"title": "Ask"}},
            "step": {"action": {"title": "Step", "repeats": true}},
            "bump": {"action": {"title": "Add One"}, "actions": bump},
        }));
        let r72 = list(json!({
            "ask": {"actions": [{"name": "ask", "title": "Ask"}]},
            "step": {"actions": [{"name": "step", "title": "Step", "no_palette": true, "repeats": true}]},
            "bump": {"actions": bump},
        }));
        for (name, title, method) in
            [("ask", "Ask", "ask"), ("step", "Step", "step"), ("bump", "Add One", "bump"), ("ten", "Add Ten", "bump")]
        {
            let name = format!("com.example.lab.{name}");
            let found = for_key(&r72, "com.example.lab", &name).unwrap();
            assert_eq!((found.title.as_deref(), found.method.as_str()), (Some(title), method), "{name}");
            assert_eq!(for_key(&r69, "com.example.lab", &name), Some(found), "{name}");
        }
        assert_eq!(for_key(&r72, "com.example.lab", "com.example.lab.nope"), None);
    }

    #[test]
    fn a_key_prefers_the_published_action() {
        for name in ["com.example.lab.ask", "com.example.lab.ten"] {
            assert_eq!(bound(name), found(name), "{name}");
        }
        assert_eq!(bound("com.example.lab.ten").unwrap().method, "bump");
    }
}
