use super::*;

#[test]
fn removing_a_profile_clears_history_in_existing_tabs_and_after_readding_it() {
    let (mut app, _rx) = client();
    let profile = app.profiles[0].clone();
    let key = profile.id();
    let first = connect(&mut app);
    app.receive(json!({"type":"historyEntry","key":key,"command":"pwd"}));
    step(&mut app, Msg::Plus);
    let second = connect(&mut app);
    let has_history = |app: &mut App, id| {
        !app.sessions
            .get_mut(&id)
            .unwrap()
            .commands
            .update(commands::Msg::Fill(0))
            .is_empty()
    };
    assert!(has_history(&mut app, first));
    assert!(has_history(&mut app, second));
    app.receive(json!({"type":"profiles","profiles":[],"savedPasswords":[]}));
    app.receive(json!({"type":"historyCleared","key":key}));
    assert!(!has_history(&mut app, first));
    assert!(!has_history(&mut app, second));
    assert_eq!(app.init["commands"][&key], json!([]));
    app.receive(json!({"type":"profiles","profiles":[profile],"savedPasswords":[]}));
    step(&mut app, Msg::Plus);
    let third = connect(&mut app);
    assert!(!has_history(&mut app, third));
}

#[test]
fn reconnect_exposes_a_failed_note_even_if_the_process_exited() {
    let (mut app, rx) = client();
    let id = connect(&mut app);
    step(
        &mut app,
        Msg::Monitor(id, monitor::Msg::Select((120, 2, 31))),
    );
    step(
        &mut app,
        Msg::Monitor(id, monitor::Msg::Edit("pending".into())),
    );
    step(&mut app, Msg::Monitor(id, monitor::Msg::Close));
    let mut error = rx.try_iter().find(|m| m["op"] == "processNote").unwrap();
    error["type"] = json!("noteError");
    error["text"] = json!("IO");
    app.receive(error);
    app.receive(json!({"type":"closed","id":id}));
    step(&mut app, Msg::TabAction(id, TabAction::Connect));
    assert!(app.sessions[&id].monitor.managing());
    step(&mut app, Msg::Monitor(id, monitor::Msg::Discard));
    step(&mut app, Msg::Monitor(id, monitor::Msg::Close));
    step(&mut app, Msg::TabAction(id, TabAction::Connect));
    assert_ne!(app.active, id);
    assert!(!app.sessions.contains_key(&id));
}
