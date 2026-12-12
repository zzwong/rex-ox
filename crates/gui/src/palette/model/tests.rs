use super::*;
use serde_json::json;

fn shown(indices: &[usize]) -> Vec<(usize, Match)> {
    indices.iter().map(|&i| (i, Match { score: 0, positions: Vec::new() })).collect()
}

#[test]
fn back_restores_the_saved_step_query_and_selection() {
    let mut model = StepModel::new(
        Mode::Commands,
        vec![Item::new("Quit", Action::Run(Command::Quit)), Item::new("Modes", Action::OpenStep(Mode::Modes))],
        2,
    );
    model.selected = 1;
    model.push(Mode::Modes, vec![], 0, "  Mode ".into(), "Commands".into(), 2);
    assert_eq!(model.mode, Mode::Modes);
    assert!(model.query.is_empty());
    assert_eq!(model.selected, 0);
    let key = |depth, query| {
        key_role(
            "escape",
            false,
            &Field { depth, query, root_search: depth == 0, session_picker: false, browsing: false, at_end: true },
        )
    };
    assert_eq!(key(model.under.len(), ""), Some(Role::Back));
    let (query, placeholder, first) = model.pop().unwrap();
    assert_eq!((query.as_str(), placeholder.as_str(), model.selected, first), ("  Mode ", "Commands", 1, 2));
    assert_eq!(model.mode, Mode::Commands);
    assert_eq!(model.query, query);
    assert_eq!(model.choose(&shown(&[0, 1]), &SessionStep::default()), Some(Action::OpenStep(Mode::Modes)));
    assert_eq!(key(model.under.len(), &query), Some(Role::Clear));
    assert_eq!(key(0, ""), Some(Role::Close));
    assert!(model.pop().is_none());
}

#[test]
fn refresh_keeps_only_the_exact_eligible_target() {
    let row = |host: &str| {
        Item::new("Build", Action::GoObserved { host: host.into(), session: "s".into(), tab: Some("t".into()) })
    };
    let rows = vec![row("/a.sock"), row("/b.sock"), row("/c.sock")];
    let mut model = StepModel::new(Mode::Anything, rows, 3);
    let selected = Selection::row(&model.items[0], None);
    let sessions = SessionStep::default();
    let filtered = shown(&[2, 0]);
    assert!(model.refresh_selection(selected, &filtered, None));
    assert_eq!(model.selected, 1);
    assert_eq!(model.choose(&filtered, &sessions), Some(row("/a.sock").action));

    let replaced = shown(&[1, 2]);
    assert!(!model.refresh_selection(Selection::row(&model.items[0], None), &replaced, None));
    assert_eq!(model.choose(&replaced, &sessions), None);
    assert!(!model.refresh_selection(Selection::Lost, &filtered, None));
    assert_eq!(model.choose(&filtered, &sessions), None, "refresh alone cannot re-arm Enter");
    model.select_initial(filtered.len(), false); // A query edit selects as usual.
    assert_eq!(model.choose(&filtered, &sessions), Some(row("/c.sock").action));
}

#[test]
fn listing_reply_must_belong_to_the_active_step_connection_and_search() {
    let identity = Arc::new(());
    let connection = || PathBrowserConnection { generation: 2, incarnation: 4, quick_tab: None };
    let asked = dirs::ListQuery::new("~/", "ap");
    let browse = Browse {
        identity: identity.clone(),
        request: 3,
        purpose: Purpose::Insert,
        block: "b".into(),
        start: "~/".into(),
        home: "/fixture".into(),
        listing: Some(dirs::parse_listing(
            dirs::ListQuery::new("~/", ""),
            &json!({
                "path":"/fixture", "status":"ok", "truncated":true, "entries":[]
            }),
        )),
        narrowed: None,
        asked: Some(asked.clone()),
        host: Some("/lab.sock".into()),
        session: "s".into(),
        connection: connection(),
        bound: None,
        picked: Default::default(),
    };
    let mode = Mode::Dirs(Purpose::Insert);
    let accepts = |identity: &Arc<()>, conn, request, query: &str| {
        browse.accepts_snapshot(&mode, identity, conn, request, &asked, query)
    };
    assert!(accepts(&identity, connection(), 3, "~/ap"));
    assert!(!accepts(&Arc::new(()), connection(), 3, "~/ap"));
    assert!(!accepts(&identity, PathBrowserConnection { incarnation: 5, ..connection() }, 3, "~/ap"));
    assert!(!accepts(&identity, connection(), 2, "~/ap"));
    assert!(!accepts(&identity, connection(), 3, "~/other/ap"));
    assert!(!accepts(&identity, connection(), 3, "~/app"));
    assert!(!browse.accepts_snapshot(&Mode::Commands, &identity, connection(), 3, &asked, "~/ap"));
}
