//! The questions an `init.lua` action asks with `rex.ui`, as the server
//! sends them to an app client in `client_prompt_requested`, and the
//! `client.reply` payloads that answer them.
//!
//! The server asks every connected app at once and takes the first answer.
//! A client that can't show a prompt must still reply, with [`decline`]:
//! the action waits out its whole timeout for a client that stays silent.

use std::time::Duration;

use serde_json::{Value, json};

use crate::{event::ServerEvent, session, view::SessionView};

/// No revision covers a `conflict` reply. Servers known to stop below r73 turn it into `failed`.
const CONFLICT_REVISION: u64 = 73;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A line of text.
    Input,
    /// A choice from [`Prompt::choices`].
    Pick,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    /// One of the server's icon names, such as `folder`. Names are kept as
    /// sent; each client decides which ones it draws.
    pub icon: Option<String>,
    /// Short text for the far end of the row.
    pub detail: Option<String>,
    /// Starts out ticked. Only with [`Prompt::multiple`].
    pub selected: bool,
}

/// Presentation context only. A reply always uses the call ID on the original connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskingPane {
    pub session: String,
    pub block: String,
}

/// Keep the location intact even when the titles do not fit.
pub struct PaneSource {
    pub location: String,
    pub compact: String,
    pub titles: String,
}

impl PaneSource {
    pub fn label(&self) -> String {
        format!("{}{}", self.location, self.titles)
    }
}

impl AskingPane {
    pub fn from_event(payload: &Value, revision: u64) -> Option<Self> {
        if revision < 74 {
            return None;
        }
        let id = |key: &str| payload[key].as_str().filter(|s| !s.trim().is_empty());
        Some(Self { session: id("session_id")?.into(), block: id("block_id")?.into() })
    }

    /// Resolve against the displayed layout, never the one at request time.
    pub fn source(&self, view: Option<SessionView<'_>>) -> PaneSource {
        self.source_among(view, std::iter::empty())
    }

    pub fn source_among<'a>(
        &self,
        view: Option<SessionView<'_>>,
        others: impl Iterator<Item = &'a Self>,
    ) -> PaneSource {
        if let Some(source) = view.and_then(|view| self.layout_source(view)) {
            return source;
        }
        // Two waiting questions can share the usual eight-character ID suffix during a layout change.
        let shared = others
            .filter(|other| other.block != self.block)
            .map(|other| self.block.chars().rev().zip(other.block.chars().rev()).take_while(|(a, b)| a == b).count())
            .max()
            .unwrap_or_default();
        let skip = self.block.chars().count().saturating_sub((shared + 1).max(8));
        let suffix: String = self.block.chars().skip(skip).collect();
        let id = session::display_name(Some(&suffix)).unwrap_or_default();
        PaneSource { location: format!("Pane {id}"), compact: format!("#{id}"), titles: String::new() }
    }

    fn layout_source(&self, view: SessionView<'_>) -> Option<PaneSource> {
        if view.session_id()? != self.session {
            return None;
        }
        let mut matches = view.windows().enumerate().filter(|(_, tab)| tab.block(&self.block).is_some());
        let (index, tab) = matches.next()?;
        if matches.next().is_some() || tab.blocks().filter(|b| b.id() == Some(&self.block)).count() != 1 {
            return None;
        }
        let number = index + 1;
        let mut location = format!("Tab {number}");
        let mut compact = number.to_string();
        if tab.blocks().nth(1).is_some() {
            let order = crate::focus_direction::pane_order(tab);
            // Minimized floats still belong to the tab, after the panes Rex steps through.
            let minimized = tab.raw()["layers"]
                .as_array()?
                .iter()
                .filter(|l| l["state"] == "minimized")
                .flat_map(|l| l["blocks"].as_array().into_iter().flatten())
                .filter_map(|b| b["block_id"].as_str());
            let at = order.iter().copied().chain(minimized).position(|id| id == self.block)?;
            let count = tab.blocks().count();
            if at >= count {
                return None;
            }
            let direction = tab.tiled_layer().and_then(|layer| layer["layout"]["split"]["direction"].as_str());
            let place = match (count, direction) {
                (2, Some("horizontal")) => ["Left", "Right"][at].to_owned(),
                (2, Some("vertical")) => ["Top", "Bottom"][at].to_owned(),
                _ => format!("Pane {}", at + 1),
            };
            location = format!("{location} · {place}");
            compact = format!("{number}.{}", at + 1);
        }
        let tab_title = tab.raw()["label"].as_str().filter(|_| !session::has_default_label(tab.raw()));
        let pane_title = session::block_label(tab.block(&self.block)?);
        let mut titles = String::new();
        for title in [tab_title, pane_title].into_iter().filter_map(session::display_name) {
            titles.push_str(&format!(" · “{title}”"));
        }
        Some(PaneSource { location, compact, titles })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub pane: Option<AskingPane>,
    pub call_id: String,
    /// The `rex.action` name that asks.
    pub action: Option<String>,
    pub kind: Kind,
    pub title: String,
    pub placeholder: Option<String>,
    /// The text the field starts with.
    pub value: Option<String>,
    /// The label of the control that submits.
    pub confirm: Option<String>,
    pub multiple: bool,
    /// Typed text is an answer too. Never with `multiple`.
    pub allow_other: bool,
    pub choices: Vec<Choice>,
    /// How long the server waits, counted from when it sent the event.
    pub timeout: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Text(String),
    /// The chosen items, in the order the prompt listed them.
    Ids(Vec<String>),
    /// The user closed the prompt.
    Cancelled,
}

/// A `client_prompt_requested` payload this client can't show. With a
/// `call_id`, answer it with [`decline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unshowable {
    pub call_id: Option<String>,
    pub why: String,
}

impl Prompt {
    /// Reads the payload of a `client_prompt_requested` event.
    pub fn parse(payload: &Value) -> Result<Self, Unshowable> {
        let call_id = payload["call_id"].as_str().map(str::to_owned);
        let fail = |why: &str| Unshowable { call_id: call_id.clone(), why: why.to_owned() };
        let id = call_id.clone().ok_or_else(|| fail("the prompt has no call_id"))?;
        let p = &payload["prompt"];
        let kind = match p["kind"].as_str() {
            Some("input") => Kind::Input,
            Some("pick") => Kind::Pick,
            Some(other) => return Err(fail(&format!("this client can't show a {other} prompt"))),
            None => return Err(fail("the prompt has no kind")),
        };
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let choices = p["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|c| {
                        // Lua's shorthand: a bare string is both the ID and the title.
                        if let Some(both) = c.as_str() {
                            return Some(Choice { id: both.to_owned(), title: both.to_owned(), ..Default::default() });
                        }
                        let id = c["id"].as_str()?.to_owned();
                        Some(Choice {
                            title: text(&c["title"]).unwrap_or_else(|| id.clone()),
                            id,
                            subtitle: text(&c["subtitle"]),
                            icon: text(&c["icon"]),
                            detail: text(&c["detail"]),
                            selected: c["selected"].as_bool().unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let multiple = kind == Kind::Pick && p["multiple"].as_bool().unwrap_or(false);
        Ok(Self {
            pane: None,
            call_id: id,
            action: text(&payload["action"]),
            kind,
            title: p["title"].as_str().unwrap_or_default().to_owned(),
            placeholder: text(&p["placeholder"]),
            value: text(&p["value"]),
            confirm: text(&p["confirm"]),
            multiple,
            allow_other: kind == Kind::Pick && !multiple && p["allow_other"].as_bool().unwrap_or(false),
            choices,
            timeout: Duration::from_millis(payload["timeout_ms"].as_u64().unwrap_or(0)),
        })
    }
}

/// The `client.reply` payload that answers the prompt `call_id`.
pub fn reply(call_id: &str, answer: &Answer) -> Value {
    let result = match answer {
        Answer::Text(text) => json!({"text": text}),
        Answer::Ids(ids) => json!({"ids": ids}),
        Answer::Cancelled => json!({"cancelled": true}),
    };
    json!({"call_id": call_id, "result": result})
}

/// The `client.reply` payload for a prompt this client won't show. The
/// script that asked gets `unsupported` at once, unless another app shows it.
pub fn decline(call_id: &str, why: &str) -> Value {
    json!({"call_id": call_id, "error": {"code": "not_supported", "message": why}})
}

/// The `client.reply` payload for a prompt this client can show but has no
/// room for now. Servers that know `conflict` tell the script `busy`, unless another app shows it.
pub fn decline_busy(call_id: &str, revision: u64, why: &str) -> Value {
    let mut reply = decline(call_id, why);
    if revision >= CONFLICT_REVISION {
        reply["error"]["code"] = "conflict".into();
    }
    reply
}

/// The refusal a passive client can send if addressed directly.
pub fn decline_interactive_request(event: &Value, why: &str) -> Option<Value> {
    match ServerEvent::of(event)? {
        ServerEvent::PromptRequested | ServerEvent::PerformRequested | ServerEvent::CallRequested => {
            let id = event["payload"]["call_id"].as_str().filter(|id| !id.is_empty())?;
            Some(decline(id, why))
        }
        _ => None,
    }
}

/// The `call_id` of a `client_prompt_ended` payload: the prompt to close
/// without answering.
pub fn ended(payload: &Value) -> Option<&str> {
    payload["call_id"].as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_questions_need_both_ids_and_a_matching_view_for_names() {
        let payload = json!({"session_id":"s", "block_id":"block:abcd1234"});
        let view = json!({"session_id":"s", "windows":[{"window_id":"w", "label":"Lab Alpha",
            "layers":[{"blocks":[{"block_id":"block:abcd1234", "label":"Files\n\u{202e}"}]}]}]});
        let pane = AskingPane::from_event;
        let view = Some(SessionView::of(&view));
        assert_eq!(pane(&payload, 73), None);
        assert_eq!(pane(&json!({"session_id":"s"}), 74), None);
        assert_eq!(pane(&json!({"session_id":"", "block_id":"b"}), 74), None);
        assert_eq!(pane(&payload, 74).unwrap().source(view).label(), "Tab 1 · “Lab Alpha” · “Files”");
        let other = json!({"session_id":"other", "block_id":"block:abcd1234"});
        assert_eq!(pane(&other, 74).unwrap().source(view).label(), "Pane abcd1234");
    }

    #[test]
    fn unresolved_panes_extend_a_shared_id_suffix() {
        let panes =
            ["block:a01234567", "block:b01234567"].map(|block| AskingPane { session: "s".into(), block: block.into() });
        assert_eq!(panes[0].source_among(None, panes.iter()).location, "Pane a01234567");
        assert_eq!(panes[1].source_among(None, panes.iter()).location, "Pane b01234567");
    }

    #[test]
    fn identical_pane_titles_use_layout_order_not_block_list_order() {
        let view = json!({"session_id":"s", "windows":[{"window_id":"w", "layers":[{"kind":"tiled",
            "layout":{"split":{"direction":"horizontal", "before":{"block_id":"left"}, "after":{"block_id":"right"}}},
            "blocks":[{"block_id":"right", "label":"Files"},{"block_id":"left", "label":"Files"}]}]}]});
        let label = |block| {
            let event = json!({"session_id":"s", "block_id":block});
            AskingPane::from_event(&event, 74).unwrap().source(Some(SessionView::of(&view))).label()
        };
        assert_eq!(label("right"), "Tab 1 · Right · “Files”");
        assert_eq!(label("left"), "Tab 1 · Left · “Files”");
    }

    #[test]
    fn positions_precede_even_identical_or_misleading_titles() {
        for (first, second, pane) in [
            ("Reports · Drafts", "Reports", "Drafts · Files"),
            (
                "Quarterly documents ready for internal review A",
                "Quarterly documents ready for internal review B",
                "Files",
            ),
            ("Reports", "Reports", "Files"),
            ("Tab 2", "Tab 1", "Tab 2"),
        ] {
            let view = json!({"session_id":"s", "windows":[
                {"window_id":"a", "label":first,"layers":[{"blocks":[{"block_id":"x","label":"Files"}]}]},
                {"window_id":"b", "label":second,"layers":[{"blocks":[{"block_id":"y","label":pane}]}]}
            ]});
            let label = |block: &str| {
                AskingPane { session: "s".into(), block: block.into() }.source(Some(SessionView::of(&view))).label()
            };
            assert_eq!(label("x"), format!("Tab 1 · “{first}” · “Files”"));
            assert_eq!(label("y"), format!("Tab 2 · “{second}” · “{pane}”"));
        }
    }

    #[test]
    fn an_input_prompt_reads_its_field_and_timeout() {
        let p = Prompt::parse(&json!({
            "call_id": "7",
            "action": "new_branch",
            "prompt": {"kind": "input", "title": "New branch", "placeholder": "feature/…",
                       "value": "feature/", "confirm": "Create branch", "multiple": true, "allow_other": true},
            "timeout_ms": 300000
        }))
        .unwrap();
        assert_eq!(p.call_id, "7");
        assert_eq!(p.action.as_deref(), Some("new_branch"));
        assert_eq!((p.kind, p.title.as_str()), (Kind::Input, "New branch"));
        assert_eq!(p.value.as_deref(), Some("feature/"));
        assert_eq!(p.confirm.as_deref(), Some("Create branch"));
        assert_eq!(p.timeout, Duration::from_secs(300));
        assert!(!p.multiple && !p.allow_other, "only a pick has these");
        assert!(p.choices.is_empty());
    }

    #[test]
    fn a_pick_reads_its_choices_and_keeps_multiple_and_other_apart() {
        let payload = |extra: Value| {
            let mut prompt = json!({"kind": "pick", "title": "Stage files", "items": [
                {"id": "README.md", "title": "README.md", "icon": "document", "detail": "??", "selected": true},
                {"id": "docs/notes.md", "title": "notes.md", "subtitle": "docs", "icon": "sparkle"},
                {"id": "bare"},
                "Cherry",
                {"title": "no id"}
            ]});
            prompt.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!({"call_id": "1", "prompt": prompt, "timeout_ms": 6000})
        };
        let p = Prompt::parse(&payload(json!({"multiple": true, "allow_other": true}))).unwrap();
        assert!(p.multiple && !p.allow_other);
        assert_eq!(p.choices.len(), 4, "a choice without an id can't be answered with");
        assert_eq!((p.choices[3].id.as_str(), p.choices[3].title.as_str()), ("Cherry", "Cherry"));
        assert!(p.choices[0].selected && p.choices[0].detail.as_deref() == Some("??"));
        assert_eq!(p.choices[1].subtitle.as_deref(), Some("docs"));
        assert_eq!(p.choices[1].icon.as_deref(), Some("sparkle"), "an unknown icon name is the client's to ignore");
        assert_eq!(p.choices[2].title, "bare", "a missing title falls back to the id");

        let p = Prompt::parse(&payload(json!({"allow_other": true}))).unwrap();
        assert!(p.allow_other && !p.multiple);
    }

    #[test]
    fn a_prompt_this_client_cannot_show_keeps_its_call_id_for_the_reply() {
        let future = json!({"call_id": "3", "prompt": {"kind": "form", "title": "x"}, "timeout_ms": 1});
        let err = Prompt::parse(&future).unwrap_err();
        assert_eq!(err.call_id.as_deref(), Some("3"));
        assert!(err.why.contains("form"));
        assert_eq!(Prompt::parse(&json!({"prompt": {"kind": "input"}})).unwrap_err().call_id, None);
    }

    #[test]
    fn replies_match_what_the_server_accepts() {
        assert_eq!(reply("1", &Answer::Text(" a ".into())), json!({"call_id": "1", "result": {"text": " a "}}));
        assert_eq!(
            reply("1", &Answer::Ids(vec!["a".into(), "b".into()])),
            json!({"call_id": "1", "result": {"ids": ["a", "b"]}})
        );
        assert_eq!(reply("1", &Answer::Ids(Vec::new())), json!({"call_id": "1", "result": {"ids": []}}));
        assert_eq!(reply("1", &Answer::Cancelled), json!({"call_id": "1", "result": {"cancelled": true}}));
        assert_eq!(decline("1", "no"), json!({"call_id": "1", "error": {"code": "not_supported", "message": "no"}}));
        assert_eq!(ended(&json!({"call_id": "9", "reason": "answered"})), Some("9"));
    }

    #[test]
    fn a_busy_client_says_so_only_from_r73() {
        for (revision, code) in [(0, "not_supported"), (72, "not_supported"), (73, "conflict"), (74, "conflict")] {
            assert_eq!(
                decline_busy("1", revision, "full"),
                json!({"call_id": "1", "error": {"code": code, "message": "full"}}),
                "r{revision}"
            );
        }
    }
}
