use super::*;
use plugin_terminal::Msg as Action;
use terminal::Msg as Screen;

fn choose(app: &mut App) -> u64 {
    app.dispatch(
        app.active,
        vec![json!({
            "op":"openTerminal","action":"terminal","tool":"docker",
            "target":"a".repeat(64),"name":"web"
        })],
    );
    app.plugin_terminal.as_ref().unwrap().id
}

fn terminal(app: &mut App, token: u64, action: Action) {
    step(app, Msg::PluginTerminal(token, action));
}

#[test]
fn low_load_closes_the_container_without_closing_ssh() {
    let (mut app, rx) = client();
    let host = connect(&mut app);
    let token = choose(&mut app);
    terminal(&mut app, token, Action::Start);
    step(&mut app, Msg::Switch(Toggle::Low, true));
    assert!(app.plugin_terminal.is_none());
    let events: Vec<_> = rx.try_iter().collect();
    assert!(
        events
            .iter()
            .any(|m| { m["op"] == "terminalClose" && m["id"] == host && m["terminalId"] == token })
    );
    assert!(events.iter().all(|m| m["op"] != "close"));
}

#[test]
fn closing_a_fullscreen_program_requires_confirmation() {
    let (mut app, rx) = client();
    let host = connect(&mut app);
    let token = choose(&mut app);
    terminal(&mut app, token, Action::Start);
    app.receive(json!({"type":"terminalReady","id":host,"terminalId":token}));
    app.receive(json!({"type":"terminalData","id":host,"terminalId":token,"text":"\u{1b}[?1049h"}));
    step(&mut app, Msg::Quit);
    terminal(&mut app, token, Action::ConfirmClose(false));
    assert!(app.plugin_terminal.is_some());
    terminal(&mut app, token, Action::Close);
    assert!(rx.try_iter().all(|m| m["op"] != "terminalClose"));
    terminal(&mut app, token, Action::ConfirmClose(true));
    assert_eq!(rx.try_recv().unwrap()["op"], "terminalClose");
    assert!(app.sessions[&host].phase == Phase::Ready);
}

#[test]
fn a_background_login_waits_for_the_container_terminal_to_close() {
    let (mut app, rx) = client();
    let other = connect(&mut app);
    step(&mut app, Msg::Plus);
    let host = connect(&mut app);
    let token = choose(&mut app);
    terminal(&mut app, token, Action::Start);
    app.receive(json!({"type":"terminalReady","id":host,"terminalId":token}));
    app.receive(json!({"type":"needSecret","id":other}));
    assert!(app.prompt.is_none());
    assert_eq!(app.active, host);
    assert!(rx.try_iter().all(|m| m["op"] != "terminalClose"));
    terminal(&mut app, token, Action::Close);
    assert!(matches!(app.prompt,Some(Prompt::Password(id,_)) if id==other));
    assert_eq!(app.active, other);
}

#[test]
fn container_terminal_routes_every_input_reply_and_ack_to_the_container() {
    let (mut app, rx) = client();
    let host = connect(&mut app);
    rx.try_iter().for_each(drop);
    let token = choose(&mut app);
    assert!(rx.try_recv().is_err());
    terminal(&mut app, token, Action::Shell("sh"));
    terminal(&mut app, token, Action::Root(true));
    terminal(&mut app, token, Action::Start);
    let start = rx.try_recv().unwrap();
    assert_eq!(start["op"], "componentTerminal");
    assert_eq!(start["shell"], "sh");
    assert_eq!(start["root"], 1);
    assert_eq!(start["terminalId"], token);
    terminal(&mut app, token, Action::Start);
    app.receive(json!({"type":"terminalReady","id":host,"terminalId":token}));
    terminal(&mut app, token, Action::Screen(Screen::Resize(84, 24)));
    app.receive(
        json!({"type":"terminalData","id":host,"terminalId":token,"ack":true,"text":"inside"}),
    );
    app.receive(
        json!({"type":"terminalData","id":host,"terminalId":token,"ack":true,
        "base64":STANDARD.encode(b"\x1b[6n")}),
    );
    let escape = keyboard::Key::Named(keyboard::key::Named::Escape);
    step(
        &mut app,
        Msg::Key(
            keyboard::Event::KeyPressed {
                key: escape.clone(),
                modified_key: escape,
                physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::default(),
                text: None,
                repeat: false,
            },
            false,
        ),
    );
    terminal(
        &mut app,
        token,
        Action::Screen(Screen::Commit("输入".into())),
    );
    step(
        &mut app,
        Msg::Terminal(host, Screen::Commit("stale".into())),
    );
    app.receive(json!({"type":"paste","id":host,"text":"stale paste"}));
    let events: Vec<_> = rx.try_iter().collect();
    assert!(
        events
            .iter()
            .all(|m| m["id"] == host && m["terminalId"] == token)
    );
    assert_eq!(
        events.iter().filter(|m| m["op"] == "terminalAck").count(),
        2
    );
    assert!(
        events
            .iter()
            .any(|m| m["op"] == "terminalResize" && m["cols"] == 84)
    );
    let inputs: Vec<_> = events
        .iter()
        .filter(|m| m["op"] == "terminalInput")
        .map(|m| m["data"].as_str().unwrap())
        .collect();
    assert_eq!(inputs, ["\x1b[1;7R", "\x1b", "输入"]);
    terminal(&mut app, token, Action::Screen(Screen::SelectAll));
    terminal(&mut app, token, Action::Screen(Screen::Copy));
    let copy = rx.try_recv().unwrap();
    assert_eq!(copy["op"], "copy");
    assert_eq!(copy["text"].as_str().unwrap().trim(), "inside");
    terminal(
        &mut app,
        token,
        Action::Clipboard(Some("echo a\necho b".into())),
    );
    assert!(rx.try_recv().is_err());
    terminal(&mut app, token, Action::ConfirmPaste(true));
    let paste = rx.try_recv().unwrap();
    assert_eq!(paste["op"], "terminalInput");
    assert_eq!(paste["data"], "echo a\recho b");
    terminal(&mut app, token, Action::Close);
    // The first pasted command was submitted and its prompt has not returned.
    assert!(rx.try_recv().is_err());
    terminal(&mut app, token, Action::ConfirmClose(true));
    assert_eq!(rx.try_recv().unwrap()["op"], "terminalClose");
    assert!(app.sessions[&host].phase == Phase::Ready);
    assert!(!app.term_focus);
}

#[test]
fn stale_container_events_never_reach_a_new_terminal_or_the_host() {
    let (mut app, rx) = client_in(Language::English);
    let host = connect(&mut app);
    let canceled = choose(&mut app);
    terminal(&mut app, canceled, Action::Close);
    assert!(rx.try_iter().all(|m| m["op"] != "componentTerminal"));
    let stale = choose(&mut app);
    terminal(&mut app, stale, Action::Start);
    let start = rx.try_recv().unwrap();
    assert_eq!(start["root"], 0);
    assert_eq!(start["shell"], "bash");
    step(&mut app, Msg::Plus);
    assert!(app.plugin_terminal.is_none());
    let close = rx.try_recv().unwrap();
    assert_eq!(close["op"], "terminalClose");
    assert_eq!(close["terminalId"], stale);
    step(&mut app, Msg::Tab(host));
    let token = choose(&mut app);
    assert_ne!(token, stale);
    app.size = Size::new(900., 598.);
    let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    let mut cache = Cache::new();
    draw(&mut app, &mut renderer, &mut cache, "container-options");
    terminal(&mut app, token, Action::Start);
    app.receive(json!({"type":"terminalReady","id":host,"terminalId":token}));
    terminal(&mut app, token, Action::Zoom(1));
    draw(&mut app, &mut renderer, &mut cache, "container-terminal");
    rx.try_iter().for_each(drop);
    terminal(&mut app, stale, Action::Clipboard(Some("stale".into())));
    app.receive(json!({"type":"terminalClosed","id":host,"terminalId":stale}));
    terminal(&mut app, token, Action::Clipboard(Some("live".into())));
    assert_eq!(rx.try_recv().unwrap()["data"], "live");
    app.receive(
        json!({"type":"terminalClosed","id":host,"terminalId":token,"error":"shell unavailable"}),
    );
    terminal(
        &mut app,
        token,
        Action::Clipboard(Some("after exit".into())),
    );
    assert!(rx.try_recv().is_err());
    draw(&mut app, &mut renderer, &mut cache, "container-error");
    app.receive(json!({"type":"closed","id":host}));
    assert!(app.plugin_terminal.is_none());
}
