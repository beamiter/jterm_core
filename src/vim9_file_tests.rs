use super::{Vim9FileItem, Vim9SimpleQuery, Vim9Snapshot};
use serde_json::{json, Value};

fn item(kind: &str, label: &str, detail: &str, digit: char) -> Vim9FileItem {
    Vim9FileItem {
        kind: kind.into(),
        line: 4,
        column: 2,
        label: label.into(),
        detail: detail.into(),
        fingerprint: digit.to_string().repeat(64),
        actions: Vec::new(),
    }
}

fn editor() -> Vim9Snapshot {
    Vim9Snapshot {
        connected: true,
        mode: "n".into(),
        file: "/project/main.rs".into(),
        root: "/project".into(),
        window: 1001,
        buffer: 1,
        changedtick: 3,
        line: 2,
        column: 1,
        line_count: 100,
        capabilities: [
            "simple_quick_query",
            "simple_quick_query_v3",
            "simple_inspector",
            "simple_file_results",
            "simple_treesitter_pick",
        ]
        .map(str::to_owned)
        .into(),
        file_items: vec![
            item("test", "login rejects expired token", "test failed", '1'),
            item("hunk", "+3 −1", "git changes", '2'),
            item("symbol", "login", "function symbol", '3'),
            item("diagnostic", "unused variable", "error E001", '4'),
        ]
        .into(),
        ..Default::default()
    }
}

fn rows(query: &str, state: &Vim9Snapshot) -> Vec<Vim9SimpleQuery> {
    Vim9SimpleQuery::parse(query, state).unwrap().rows(state, 8)
}

fn wire(row: &Vim9SimpleQuery, state: &Vim9Snapshot) -> Value {
    serde_json::from_slice(&row.command(state).unwrap().frame(42).unwrap()).unwrap()
}

#[test]
fn file_overview_filters_and_symbol_navigation_keep_the_vim_picker() {
    let state = editor();
    assert_eq!(
        rows("[", &state).iter().filter(|r| r.is_direct()).count(),
        4
    );
    for (query, digit) in [
        ("[test login", "1"),
        ("[git", "2"),
        ("[symbol", "3"),
        ("[error", "4"),
        ("@login", "3"),
    ] {
        let choices = rows(query, &state);
        assert_eq!(choices.len(), 2, "{query}");
        assert!(choices[0].is_direct(), "{query}");
        let frame = wire(&choices[0], &state);
        assert_eq!(frame["action"], "workbench_pick");
        assert_eq!(frame["query"], query);
        assert_eq!(frame["window"], 1001);
        assert_eq!(frame["buffer"], 1);
        assert_eq!(frame["changedtick"], 3);
        assert_eq!(frame["file_item"], json!({"fingerprint": digit.repeat(64)}));
        assert!(!choices[1].is_direct());
        assert_eq!(wire(&choices[1], &state)["action"], "workbench_query");
    }
    assert_eq!(rows("@", &state).len(), 1);
}

#[test]
fn file_pick_identity_survives_reordering_but_rejects_provider_and_source_changes() {
    let state = editor();
    let chosen = rows("[test login", &state).remove(0);
    let mut reordered = state.clone();
    reordered.file_items = state
        .file_items
        .iter()
        .cloned()
        .rev()
        .collect::<Vec<_>>()
        .into();
    assert!(chosen.command(&reordered).is_ok());
    let mut changed = state.clone();
    let mut items = changed.file_items.to_vec();
    items[0].label = "login now passes".into();
    changed.file_items = items.into();
    assert!(chosen.command(&changed).is_err());
    let mut edited = state.clone();
    edited.changedtick += 1;
    assert!(chosen.command(&edited).is_err());
    let mut removed = state.clone();
    removed.file_items = vec![state.file_items[1].clone()].into();
    assert!(chosen.command(&removed).is_err());
}

#[test]
fn file_results_opt_out_and_remote_sessions_retain_only_the_vim_picker() {
    let state = editor();
    let chosen = rows("[test", &state).remove(0);
    for capability in ["simple_file_results", "simple_inspector"] {
        let mut disabled = state.clone();
        disabled.capabilities.retain(|id| id != capability);
        assert!(chosen.command(&disabled).is_err());
        if let Some(query) = Vim9SimpleQuery::parse("[test", &disabled) {
            assert!(query.rows(&disabled, 8).iter().all(|row| !row.is_direct()));
        }
    }
    let mut remote = state.clone();
    remote.workbench.remote.connected = true;
    assert!(chosen.command(&remote).is_err());
    if let Some(query) = Vim9SimpleQuery::parse("[test", &remote) {
        assert!(query.rows(&remote, 8).iter().all(|row| !row.is_direct()));
    }
}

#[test]
fn valid_file_items_share_storage_until_filtering_or_compaction_is_needed() {
    let mut state = editor();
    let original = state.file_items.clone();
    Vim9FileItem::bound_results(&mut state);
    assert!(std::sync::Arc::ptr_eq(&original, &state.file_items));

    let mut oversized = state.file_items.to_vec();
    oversized[0].detail.reserve(128 * 1024);
    state.file_items = oversized.into();
    Vim9FileItem::bound_results(&mut state);
    assert_eq!(state.file_items, original);
    assert!(state.file_items[0].detail.capacity() < 1024);

    let mut many = Vec::new();
    for i in 0..140 {
        let mut result = item("symbol", "example", "", '0');
        result.fingerprint = format!("{i:064x}");
        many.push(result);
    }
    state.file_items = many.clone().into();
    Vim9FileItem::bound_results(&mut state);
    assert_eq!(state.file_items.as_ref(), &many[..128]);

    for result in &mut many {
        result.label = "界".repeat(256);
    }
    state.file_items = many.clone().into();
    Vim9FileItem::bound_results(&mut state);
    let per_item = "symbol".len() + 3 * 256 + 64;
    assert_eq!(state.file_items.as_ref(), &many[..64 * 1024 / per_item]);
}

#[test]
fn received_file_items_require_a_local_provider_and_bounded_targets() {
    let mut state = editor();
    let mut malformed = state.file_items.to_vec();
    malformed.extend(state.file_items.iter().cloned());
    malformed.push(item("command", "build", "", 'a'));
    malformed.push(item("test", "long", &"x".repeat(81), 'b'));
    malformed.push(item("test", "bad\nlabel", "", 'c'));
    malformed.push(item("test", "invalid identity", "", 'z'));
    malformed.push(Vim9FileItem {
        line: 0,
        ..item("test", "no location", "", 'd')
    });
    state.file_items = malformed.into();
    Vim9FileItem::bound_results(&mut state);
    assert_eq!(state.file_items, editor().file_items);

    let symbol = rows("@login", &state).remove(0);
    state
        .capabilities
        .retain(|id| id != "simple_treesitter_pick");
    assert!(symbol.command(&state).is_err());
    assert_eq!(rows("@login", &state).len(), 1);
    state.workbench.remote.connected = true;
    Vim9FileItem::bound_results(&mut state);
    assert!(state.file_items.is_empty());
    assert!(!state
        .capabilities
        .iter()
        .any(|id| id == "simple_file_results"));
    assert!(Vim9SimpleQuery::parse("[", &state).is_none());
}

#[test]
fn peek_reuses_exact_row_and_cannot_degrade_to_a_jump_or_a_picker() {
    let mut state = editor();
    assert!(rows("[test", &state)[0].peek(&state).is_none());
    state
        .capabilities
        .extend(["simple_file_items".into(), "simple_file_peek".into()]);
    for input in ["[test", "@login", "[git", "[error"] {
        let choices = rows(input, &state);
        let preview = choices[0].peek(&state).unwrap();
        assert!(choices[1].peek(&state).is_none());
        let mut expected = wire(&choices[0], &state);
        assert_eq!(expected["action"], "workbench_pick");
        expected["action"] = json!("workbench_peek");
        assert_eq!(wire(&preview, &state), expected);
        for capability in [
            "simple_file_peek",
            "simple_file_items",
            "simple_inspector",
            "simple_file_results",
        ] {
            let mut changed = state.clone();
            changed.capabilities.retain(|id| id != capability);
            assert!(preview.command(&changed).is_err());
            assert!(choices[0].peek(&changed).is_none());
        }
        let mut moved = state.clone();
        moved.column += 1;
        assert!(preview.command(&moved).is_err());
        moved = state.clone();
        moved.file_items = Default::default();
        assert!(preview.command(&moved).is_err());
    }
}

#[test]
fn reserved_first_word_selects_a_group_or_phase_instead_of_a_label_substring() {
    let mut state = editor();
    state.file_items = vec![
        item("symbol", "test_login_failed", "symbol method", 'a'),
        item("test", "test_failed_name", "test done", 'b'),
        item("test", "test_login", "test failed", 'c'),
        item("diagnostic", "unexpected error", "diagnostic warning", 'd'),
    ]
    .into();
    for (query, digits) in [
        ("[test", "bc"),
        ("[test login", "c"),
        ("[failed", "c"),
        ("[done", "b"),
        ("[error", ""),
        ("[warning error", "d"),
        ("@test", "a"),
    ] {
        let ids = rows(query, &state)
            .iter()
            .filter(|row| row.is_direct())
            .map(|row| {
                wire(row, &state)["file_item"]["fingerprint"]
                    .as_str()
                    .unwrap()
                    .chars()
                    .next()
                    .unwrap()
            })
            .collect::<String>();
        assert_eq!(ids, digits, "{query}");
    }
}

fn action_editor() -> Vim9Snapshot {
    use super::Vim9FileAction::*;
    let mut state = editor();
    state.capabilities.extend(
        [
            "simple_file_items",
            "simple_file_peek",
            "simple_file_actions",
        ]
        .map(str::to_owned),
    );
    let mut items = state.file_items.to_vec();
    for item in &mut items {
        item.actions = vec![Run, Debug, Failure, Log, Diff, Fix, Code];
    }
    state.file_items = items.into();
    state
}

#[test]
fn file_action_wire_contains_typed_operation_and_opaque_item_only() {
    use super::Vim9FileAction::*;
    let state = action_editor();
    for (query, operation, name, fingerprint) in [
        ("[test", Run, "run", '1'),
        ("[test", Debug, "debug", '1'),
        ("[test", Failure, "failure", '1'),
        ("[test", Log, "log", '1'),
        ("[git", Diff, "diff", '2'),
        ("[error", Fix, "fix", '4'),
        ("[error", Code, "code", '4'),
    ] {
        let row = rows(query, &state).remove(0);
        let selected = row.file_action(operation, &state).unwrap();
        let frame = wire(&selected, &state);
        assert_eq!(frame["action"], "workbench_file_action");
        assert_eq!(frame["operation"], name);
        assert_eq!(
            frame["file_item"],
            json!({"fingerprint":fingerprint.to_string().repeat(64)})
        );
        assert!(frame.get("path").is_none());
        assert!(selected.file_actions(&state).is_empty());
        assert_eq!(
            super::Vim9FileAction::from_key(operation.key()),
            Some(operation)
        );
        assert_eq!(
            super::Vim9FileAction::from_key(operation.key().to_ascii_uppercase()),
            Some(operation)
        );
        assert!(!operation.label().is_empty());
    }
    assert_eq!(super::Vim9FileAction::from_key('z'), None);
    assert_eq!(
        rows("[test", &state)[0].file_actions(&state),
        vec![Run, Debug, Failure, Log]
    );
    assert_eq!(rows("[git", &state)[0].file_actions(&state), vec![Diff]);
    assert_eq!(
        rows("[error", &state)[0].file_actions(&state),
        vec![Fix, Code]
    );
    assert!(rows("@login", &state)[0].file_actions(&state).is_empty());
    assert!(rows("[test", &state)
        .last()
        .unwrap()
        .file_actions(&state)
        .is_empty());
}

#[test]
fn file_actions_revalidate_identity_source_and_capabilities() {
    use super::Vim9FileAction::Run;
    let state = action_editor();
    let row = rows("[test", &state).remove(0);
    let selected = row.file_action(Run, &state).unwrap();
    let mut reordered = state.clone();
    reordered.file_items = state
        .file_items
        .iter()
        .rev()
        .cloned()
        .collect::<Vec<_>>()
        .into();
    assert!(selected.command(&reordered).is_ok());
    for capability in [
        "simple_file_actions",
        "simple_file_peek",
        "simple_file_items",
        "simple_file_results",
    ] {
        let mut changed = state.clone();
        changed.capabilities.retain(|id| id != capability);
        assert!(row.file_actions(&changed).is_empty());
        assert!(selected.command(&changed).is_err());
    }
    let mut changed = state.clone();
    changed.changedtick += 1;
    assert!(selected.command(&changed).is_err());
    let mut changed = state.clone();
    changed.window += 1;
    assert!(selected.command(&changed).is_err());
    let mut changed = state.clone();
    let mut items = changed.file_items.to_vec();
    items[0].actions.clear();
    changed.file_items = items.into();
    assert!(selected.command(&changed).is_err());
    assert!(rows("[test", &editor())[0]
        .file_actions(&editor())
        .is_empty());
}

#[test]
fn unknown_provider_action_is_ignored_without_losing_known_actions() {
    let item: Vim9FileItem =
        serde_json::from_value(json!({"actions":["run", "future-action", "run", "debug"]}))
            .unwrap();
    assert_eq!(
        item.actions,
        vec![super::Vim9FileAction::Run, super::Vim9FileAction::Debug]
    );
    assert!(serde_json::from_value::<Vim9FileItem>(json!({}))
        .unwrap()
        .actions
        .is_empty());
}
