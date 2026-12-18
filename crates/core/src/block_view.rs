//! Presentation for block kinds a client can display.
//!
//! From API revision 47 the server lists the interfaces a block offers in
//! `ui`, preferred first, and the client follows that list. Below it the
//! interface comes from the flavor name. [`Interface`] is the one place that
//! decides, so a pane, a cached tab, an ownership claim, a stream request and
//! terminal input never disagree about what a block is.

use serde_json::{Value, json};

/// The first revision whose servers report `ui` on a block row.
pub const UI_REVISION: u64 = 47;

/// The member the control connection adds to every block row it reads from a
/// server that reports `ui`. It carries the negotiated revision, because a
/// row without `ui` means "presents nothing" from such a server and "an older
/// server" from any other, and the row alone cannot tell them apart.
const REVISION_MEMBER: &str = "client_api_revision";

/// The interface name for a terminal in `ui`.
const TERMINAL_UI: &str = "terminal";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Terminal,
    Onboarding,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub view: View,
    pub title: String,
    pub placeholder: Option<String>,
}

impl View {
    /// The flavor rule, which decides every block below [`UI_REVISION`].
    pub fn for_kind(kind: Option<&str>) -> Self {
        match kind {
            // Older views may omit the flavor for a terminal.
            None | Some("com.superlogical.terminal") => Self::Terminal,
            Some(k) if k.starts_with("com.superlogical.terminal.") => Self::Terminal,
            Some("com.superlogical.onboarding.onboarding") => Self::Onboarding,
            _ => Self::Unsupported,
        }
    }
}

/// How one block is presented, decided from its row and the revision the
/// connection negotiated. It owns its data so a cached tab can keep it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    view: View,
    flavor: Option<String>,
    /// The `ui` entries the client does not support, in the server's order.
    /// Empty unless every entry was unknown.
    unknown: Vec<String>,
}

impl Interface {
    /// A block from a server below [`UI_REVISION`], or one that is known only
    /// by its flavor.
    pub fn from_flavor(flavor: Option<&str>) -> Self {
        Self { view: View::for_kind(flavor), flavor: flavor.map(str::to_owned), unknown: Vec::new() }
    }

    /// A block row as the control connection delivered it. A row that never
    /// passed through [`stamp_rows`], such as one built by hand, follows the
    /// flavor rule.
    pub fn of_row(row: &Value) -> Self {
        let view = view_of_row(row);
        let unknown = match (view, reports_ui(row)) {
            (View::Unsupported, true) => offered(row).map(str::to_owned).collect(),
            _ => Vec::new(),
        };
        Self { view, flavor: row["flavor"].as_str().map(str::to_owned), unknown }
    }

    pub fn view(&self) -> View {
        self.view
    }

    pub fn is_terminal(&self) -> bool {
        self.view == View::Terminal
    }

    pub fn presentation(&self, title: Option<&str>) -> Presentation {
        let kind = self.flavor.as_deref().unwrap_or_default();
        let title =
            title.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(|| match self.view {
                View::Terminal => "Terminal".into(),
                View::Onboarding => "Welcome".into(),
                View::Unsupported if kind.is_empty() => "Pane".into(),
                View::Unsupported => readable_kind(kind),
            });
        let placeholder = (self.view == View::Unsupported).then(|| unavailable_offering(kind, &self.unknown));
        Presentation { view: self.view, title, placeholder }
    }
}

/// Whether `row` is a terminal pane.
pub fn is_terminal(row: &Value) -> bool {
    view_of_row(row) == View::Terminal
}

fn reports_ui(row: &Value) -> bool {
    row[REVISION_MEMBER].as_u64().is_some_and(|revision| revision >= UI_REVISION)
}

fn offered(row: &Value) -> impl Iterator<Item = &str> {
    row["ui"].as_array().into_iter().flatten().filter_map(Value::as_str)
}

/// The decision itself, borrowing the row so the hot paths that ask whether
/// a pane is a terminal allocate nothing.
fn view_of_row(row: &Value) -> View {
    let flavor = row["flavor"].as_str();
    if !reports_ui(row) {
        return View::for_kind(flavor);
    }
    if offered(row).any(|entry| entry == TERMINAL_UI) {
        return View::Terminal;
    }
    // Onboarding is a client-drawn card, not an interface the server lists.
    if View::for_kind(flavor) == View::Onboarding { View::Onboarding } else { View::Unsupported }
}

pub fn presentation(kind: Option<&str>, title: Option<&str>) -> Presentation {
    Interface::from_flavor(kind).presentation(title)
}

/// Records the negotiated `revision` on every block row in a reply or event
/// payload, so [`Interface::of_row`] can tell a row that offers nothing from
/// one an older server sent. Below [`UI_REVISION`] it changes nothing.
pub fn stamp_rows(payload: &mut Value, revision: u64) {
    if revision >= UI_REVISION {
        walk(payload, &mut |row| row[REVISION_MEMBER] = json!(revision));
    }
}

/// Removes what [`stamp_rows`] added, for output shown to the user as the
/// server's own reply.
pub fn unstamp_rows(payload: &mut Value) {
    walk(payload, &mut |row| {
        if let Some(row) = row.as_object_mut() {
            row.remove(REVISION_MEMBER);
        }
    });
}

/// Visits every block row in a payload: a view's windows, a view wrapped in
/// an attach or bootstrap reply, `session.list_blocks`, `session.describe_block`
/// and the `block_created` event, alone or inside a `session_event`.
fn walk(payload: &mut Value, visit: &mut dyn FnMut(&mut Value)) {
    let Some(object) = payload.as_object_mut() else { return };
    if object.get("type").and_then(Value::as_str) == Some("block_created") {
        if let Some(row) = object.get_mut("payload") {
            visit_row(row, visit);
        }
        return;
    }
    for key in ["event", "payload", "view"] {
        if let Some(inner) = object.get_mut(key) {
            walk(inner, visit);
        }
    }
    for session in object.get_mut("attached_sessions").and_then(Value::as_array_mut).into_iter().flatten() {
        walk(session, visit);
    }
    for window in object.get_mut("windows").and_then(Value::as_array_mut).into_iter().flatten() {
        for layer in window.get_mut("layers").and_then(Value::as_array_mut).into_iter().flatten() {
            for row in layer.get_mut("blocks").and_then(Value::as_array_mut).into_iter().flatten() {
                visit_row(row, visit);
            }
        }
    }
    for row in object.get_mut("blocks").and_then(Value::as_array_mut).into_iter().flatten() {
        visit_row(row, visit);
    }
    if let Some(row) = object.get_mut("block") {
        visit_row(row, visit);
    }
}

fn visit_row(row: &mut Value, visit: &mut dyn FnMut(&mut Value)) {
    if row.get("block_id").is_some_and(Value::is_string) {
        visit(row);
    }
}

pub fn unavailable(kind: &str) -> String {
    format!("This client cannot display {kind} yet.")
}

/// The placeholder for a block whose `ui` list names only interfaces this
/// client does not know.
fn unavailable_offering(kind: &str, offered: &[String]) -> String {
    let mut text = unavailable(if kind.is_empty() { "this pane" } else { kind });
    let mut unique = Vec::new();
    for entry in offered {
        if !unique.contains(&entry.as_str()) {
            unique.push(entry.as_str());
        }
    }
    match unique.as_slice() {
        [] => {}
        [one] => text.push_str(&format!(" It offers the interface {one}.")),
        many => text.push_str(&format!(" It offers the interfaces {}.", many.join(", "))),
    }
    text
}

fn readable_kind(kind: &str) -> String {
    let short = kind.strip_prefix("com.superlogical.").unwrap_or_else(|| kind.rsplit('.').next().unwrap_or(kind));
    short
        .split(['.', '-', '_'])
        .filter(|s| !s.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_and_title_choose_header_and_content() {
        let terminal = presentation(Some("com.superlogical.terminal.shell"), Some("Build"));
        assert_eq!(terminal, Presentation { view: View::Terminal, title: "Build".into(), placeholder: None });
        assert_eq!(presentation(None, None).title, "Terminal");
        assert_eq!(presentation(Some("com.superlogical.terminal.shell"), None).view, View::Terminal);
        let onboarding = presentation(Some("com.superlogical.onboarding.onboarding"), None);
        assert_eq!(onboarding, Presentation { view: View::Onboarding, title: "Welcome".into(), placeholder: None });
        for kind in
            ["com.superlogical.tunnel.dial", "org.example.future.widget", "com.superlogical.terminal-tools.widget"]
        {
            let unknown = presentation(Some(kind), Some("Preview"));
            assert_eq!(unknown.view, View::Unsupported);
            assert_eq!(unknown.title, "Preview");
            assert_eq!(
                unknown.placeholder.as_deref(),
                Some(format!("This client cannot display {kind} yet.").as_str())
            );
        }
        assert_eq!(presentation(Some("com.superlogical.tunnel.dial"), Some(" ")).title, "Tunnel Dial");
        assert_eq!(presentation(Some("org.example.future-widget"), None).title, "Future Widget");
    }

    fn row(flavor: &str, ui: Option<Value>, revision: u64) -> Value {
        let mut row = json!({"block_id": "b", "flavor": flavor});
        if let Some(ui) = ui {
            row["ui"] = ui;
        }
        let mut wrapped = json!({"block": row});
        stamp_rows(&mut wrapped, revision);
        wrapped["block"].take()
    }

    const SHELL: &str = "com.superlogical.terminal.shell";
    const ONBOARDING: &str = "com.superlogical.onboarding.onboarding";

    #[test]
    fn a_server_that_lists_terminal_makes_any_flavor_a_terminal() {
        for ui in [json!(["terminal"]), json!(["example-canvas", "terminal"]), json!(["terminal", "example-canvas"])] {
            let row = row("org.example.shell", Some(ui), 47);
            assert!(is_terminal(&row));
            assert_eq!(Interface::of_row(&row).presentation(None).placeholder, None);
        }
    }

    #[test]
    fn a_list_without_a_known_entry_is_a_placeholder_that_names_it() {
        let row = row(SHELL, Some(json!(["example-canvas", "example-grid"])), 47);
        assert!(!is_terminal(&row));
        let p = Interface::of_row(&row).presentation(None);
        assert_eq!(p.view, View::Unsupported);
        assert_eq!(
            p.placeholder.as_deref(),
            Some(
                "This client cannot display com.superlogical.terminal.shell yet. It offers the interfaces example-canvas, example-grid."
            )
        );
        let one = Interface::of_row(&self::row("org.example.pane", Some(json!(["example-canvas"])), 47));
        assert!(one.presentation(None).placeholder.unwrap().ends_with("It offers the interface example-canvas."));
        let repeated = Interface::of_row(&self::row(
            "org.example.pane",
            Some(json!(["example-canvas", "example-grid", "example-canvas"])),
            47,
        ));
        assert!(
            repeated
                .presentation(None)
                .placeholder
                .unwrap()
                .ends_with("It offers the interfaces example-canvas, example-grid.")
        );
    }

    #[test]
    fn a_row_without_a_list_at_r47_presents_nothing_whatever_its_flavor() {
        for ui in [None, Some(json!([])), Some(json!(null)), Some(json!([7]))] {
            let row = row(SHELL, ui, 47);
            assert!(!is_terminal(&row));
            let p = Interface::of_row(&row).presentation(None);
            assert_eq!(
                p.placeholder.as_deref(),
                Some("This client cannot display com.superlogical.terminal.shell yet.")
            );
        }
        let mut flavorless = row("", None, 47);
        flavorless.as_object_mut().unwrap().remove("flavor");
        let p = Interface::of_row(&flavorless).presentation(None);
        assert_eq!((p.view, p.title.as_str()), (View::Unsupported, "Pane"));
        assert_eq!(p.placeholder.as_deref(), Some("This client cannot display this pane yet."));
    }

    #[test]
    fn below_r47_the_flavor_rule_decides_and_a_list_is_ignored() {
        for revision in [20, 31, 41, 46] {
            assert!(is_terminal(&row(SHELL, None, revision)), "r{revision}");
            assert!(!is_terminal(&row("org.example.pane", Some(json!(["terminal"])), revision)), "r{revision}");
        }
        // A row built by hand has no revision and is read the same way.
        assert!(is_terminal(&json!({"block_id": "b", "flavor": SHELL})));
        assert!(is_terminal(&json!({"block_id": "b"})));
    }

    #[test]
    fn onboarding_keeps_its_own_path_at_every_revision() {
        for revision in [41, 47] {
            let row = row(ONBOARDING, None, revision);
            assert_eq!(Interface::of_row(&row).view(), View::Onboarding, "r{revision}");
            assert!(!is_terminal(&row));
        }
    }

    #[test]
    fn a_refreshed_row_is_decided_again() {
        let before = row("org.example.pane", Some(json!(["terminal"])), 47);
        let after = row("org.example.pane", Some(json!(["example-canvas"])), 47);
        assert!(Interface::of_row(&before).is_terminal());
        assert!(!Interface::of_row(&after).is_terminal());
        assert!(Interface::of_row(&row("org.example.pane", Some(json!(["terminal"])), 47)).is_terminal());
        assert!(!Interface::of_row(&row("org.example.pane", None, 47)).is_terminal());
    }

    #[test]
    fn stamping_reaches_every_surface_that_carries_block_rows() {
        let block = || json!({"block_id": "b", "flavor": "x"});
        let view = || json!({"windows": [{"layers": [{"blocks": [block()]}, {"blocks": [block()]}]}, {"layers": [{"blocks": [block()]}]}]});
        let mut surfaces = [
            view(),
            json!({"view": view()}),
            json!({"attached_sessions": [{"session_id": "s", "view": view()}]}),
            json!({"blocks": [block(), block()]}),
            json!({"block": block()}),
            json!({"type": "block_created", "payload": block()}),
            json!({"type": "session_event", "payload": {"session_id": "s", "event": {"type": "block_created", "payload": block()}}}),
        ];
        for surface in &mut surfaces {
            let original = surface.clone();
            stamp_rows(surface, 41);
            assert_eq!(*surface, original, "below r47 nothing changes");
            stamp_rows(surface, 47);
            assert_ne!(*surface, original);
            assert!(surface.to_string().matches(REVISION_MEMBER).count() >= 1);
            unstamp_rows(surface);
            assert_eq!(*surface, original, "the diagnostics log shows the server's own reply");
        }
        let mut other =
            json!({"creators": [{"flavors": [{"flavor": "x", "ui": ["terminal"]}]}], "blocks": [{"label": "no id"}]});
        let original = other.clone();
        stamp_rows(&mut other, 47);
        assert_eq!(other, original, "only block rows are stamped");
    }
}
