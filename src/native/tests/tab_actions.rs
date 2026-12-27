use super::*;

#[test]
fn duplicate_uses_the_clicked_profile_and_a_fresh_transport() {
    let (mut app, rx) = client();
    let first = connect(&mut app);
    let profile = app.sessions[&first].profile.clone();
    step(&mut app, Msg::Plus);
    let empty = app.active;
    app.profiles.clear();
    rx.try_iter().for_each(drop);
    step(&mut app, Msg::TabAction(first, TabAction::Duplicate));
    let new = app.active;
    assert_eq!(app.pages, [first, empty, new]);
    let cmd = rx.try_iter().find(|v| v["op"] == "connect").unwrap();
    assert_eq!(cmd["id"], new);
    assert_eq!(cmd["profile"], json!(profile));
    assert_eq!(cmd["quick"], true);
    assert_eq!(cmd["password"], "");
    assert_eq!(cmd["rememberPassword"], false);
    assert!(app.sessions[&first].phase == Phase::Ready);
    assert!(app.sessions[&new].phase == Phase::Connecting);
    assert!(!app.tab_action_enabled(empty, TabAction::Duplicate));
    assert!(!app.tab_action_enabled(new, TabAction::Connect));
}

#[test]
fn disconnect_is_terminal_for_the_old_transport() {
    let (mut app, rx) = client();
    let id = connect(&mut app);
    assert!(!app.tab_action_enabled(id, TabAction::Connect));
    step(&mut app, Msg::TabAction(id, TabAction::Connect));
    assert_eq!(app.active, id);
    step(&mut app, Msg::TabAction(id, TabAction::Disconnect));
    assert_eq!(app.pages, [id]);
    assert!(app.tab_action_enabled(id, TabAction::Connect));
    assert!(!app.tab_action_enabled(id, TabAction::Disconnect));
    for kind in [
        "hostKey",
        "needSecret",
        "ready",
        "transferTask",
        "paste",
        "closed",
    ] {
        app.receive(json!({"id":id,"type":kind,"text":"late","state":"working","direction":"upload","key":"late"}));
    }
    assert!(app.prompt.is_none());
    assert!(app.sessions[&id].phase == Phase::Closed);
    assert!(app.sessions[&id].error.is_empty());
    assert!(app.sessions[&id].transfers.pending().is_none());
    step(&mut app, Msg::Reconnect);
    let new = app.active;
    assert_eq!(app.pages, [new]);
    assert_ne!(new, id);
    app.receive(json!({"id":id,"type":"closed"}));
    assert!(app.sessions[&new].phase == Phase::Connecting);
    let commands: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        commands
            .iter()
            .filter(|v| v["op"] == "close" && v["id"] == id)
            .count(),
        1
    );
    assert_eq!(commands.iter().filter(|v| v["op"] == "connect").count(), 2);
}

#[test]
fn close_others_protects_only_the_affected_tabs_and_close_all_keeps_app_open() {
    let (mut app, rx) = client();
    let keep = connect(&mut app);
    app.receive(json!({"type":"transferTask","id":keep,"key":"one","name":"demo.txt","state":"working","direction":"download","total":500,"done":100}));
    let other = connect(&mut app);
    step(&mut app, Msg::Plus);
    step(&mut app, Msg::TabAction(keep, TabAction::CloseOthers));
    assert!(app.prompt.is_none());
    assert_eq!(app.pages, [keep]);
    assert_eq!(app.active, keep);
    assert!(!app.tab_action_enabled(keep, TabAction::CloseOthers));
    assert!(app.sessions[&keep].transfers.pending().is_some());
    let second = connect(&mut app);
    for action in [TabAction::CloseOthers, TabAction::CloseAll] {
        step(&mut app, Msg::TabAction(second, action));
        assert!(
            matches!(&app.prompt,Some(Prompt::Disconnect(_,reason)) if reason.contains("下载"))
        );
        step(&mut app, Msg::Cancel);
        assert_eq!(app.pages, [keep, second]);
    }
    step(&mut app, Msg::TabAction(second, TabAction::CloseAll));
    step(&mut app, Msg::Submit);
    assert_eq!(app.pages, [app.active]);
    assert!(app.sessions.is_empty());
    assert!(app.current().is_none());
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(sent.iter().all(|m| m["op"] != "shutdown"));
    for id in [other, keep, second] {
        assert_eq!(
            sent.iter()
                .filter(|m| m["op"] == "close" && m["id"] == id)
                .count(),
            1
        );
    }
}

#[test]
fn disconnect_and_group_close_check_foreground_before_acting() {
    let (mut app, rx) = client();
    let first = connect(&mut app);
    app.execute(first, "sleep 5", true);
    let second = connect(&mut app);
    app.execute(second, "sleep 10", true);
    step(&mut app, Msg::TabAction(second, TabAction::CloseOthers));
    let probes: Vec<_> = rx
        .try_iter()
        .filter(|m| m["op"] == "checkForeground")
        .collect();
    assert_eq!(probes.len(), 1);
    assert_eq!(probes[0]["id"], first);
    app.receive(json!({"type":"foreground","probe":probes[0]["probe"],"id":first,"running":true}));
    assert!(matches!(app.prompt,Some(Prompt::Disconnect(Close::Others(id),_)) if id==second));
    step(&mut app, Msg::Cancel);
    step(&mut app, Msg::TabAction(first, TabAction::Disconnect));
    let probe = rx
        .try_iter()
        .find(|m| m["op"] == "checkForeground")
        .unwrap();
    app.receive(json!({"type":"foreground","id":first,"probe":probe["probe"],"running":true}));
    assert!(matches!(app.prompt,Some(Prompt::Disconnect(Close::Disconnect(id),_)) if id==first));
    step(&mut app, Msg::Submit);
    assert_eq!(app.pages, [first, second]);
    assert!(app.sessions[&first].phase == Phase::Closed);
    assert_eq!(app.active, second);
    step(&mut app, Msg::TabAction(first, TabAction::Close));
    assert_eq!(app.pages, [second]);
}
