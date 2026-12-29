use super::*;
use iced::{
    Event, Point,
    advanced::{
        clipboard,
        renderer::{self, Headless},
    },
};
use iced_runtime::user_interface::{Cache, UserInterface};

fn client() -> (App, mpsc::Receiver<Value>) {
    client_in(Language::Chinese)
}
fn client_in(language: Language) -> (App, mpsc::Receiver<Value>) {
    let (tx, rx) = mpsc::channel();
    let mut app = App::new(tx);
    let name = match language {
        Language::Chinese => "开发环境",
        Language::English => "Development",
    };
    let options = match language {
        Language::Chinese => json!({}),
        Language::English => json!({"language":"en"}),
    };
    app.receive(json!({"type":"init","options":options,"profiles":[{"host":"build.example.org","port":22,"name":name,"user":"ops"}]}));
    (app, rx)
}
fn step(app: &mut App, msg: Msg) {
    let _ = app.update(msg);
}
fn connect(app: &mut App) -> u64 {
    step(app, Msg::Quick(0));
    let id = app.active;
    app.receive(json!({"id":id,"type":"ready"}));
    app.sampling();
    id
}
#[test]
fn disconnected_dispatcher_still_allows_exit() {
    let (mut app, rx) = client();
    drop(rx);
    step(&mut app, Msg::Quit);
    assert!(matches!(app.prompt, Some(Prompt::Flush(_))));
    step(&mut app, Msg::Submit);
    assert!(app.prompt.is_none());
}

#[tokio::test]
async fn dispatcher_boots_with_no_sample_profiles_and_flushes_on_exit() {
    let dir = std::env::temp_dir().join(format!(
        "reefssh-init-{}-{}",
        std::process::id(),
        getrandom::u64().unwrap()
    ));
    std::fs::create_dir_all(dir.join("settings")).unwrap();
    let mut db = crate::store::Store::load(dir.join("settings/connections.json")).unwrap();
    db.data.download_dir = Some(dir.join("downloads"));
    let (tx, mut rx) = backend(Arc::new(Mutex::new(db)), Handle::current()).unwrap();
    let mut app = App::new(tx);
    app.send(0, json!({"op":"init"}));
    tokio::time::timeout(Duration::from_secs(4), async {
        let init = rx.recv().await.unwrap();
        assert_eq!(init["type"], "init");
        app.receive(init);
        assert!(app.profiles.is_empty() && app.sessions.is_empty());
        app.send(0, json!({"op":"prepareUpdateExit","request":17}));
        assert_eq!(
            rx.recv().await.unwrap(),
            json!({"type":"updateExitReady","request":17})
        );
        // A canceled or failed launch leaves the dispatcher fully operational.
        app.send(0, json!({"op":"init"}));
        assert_eq!(rx.recv().await.unwrap()["type"], "init");
        step(&mut app, Msg::Quit);
        assert_eq!(rx.recv().await.unwrap()["type"], "shutdownReady");
        assert!(rx.recv().await.is_none());
    })
    .await
    .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn current_tab_and_prompt_identity_are_preserved() {
    let (mut app, rx) = client();
    let first = connect(&mut app);
    assert_eq!(app.pages.len(), 1);
    step(&mut app, Msg::Plus);
    let other = connect(&mut app);
    assert_eq!(app.pages, [first, other]);
    assert_eq!(app.sessions[&first].sampling.0, "background");
    assert_eq!(app.sessions[&other].sampling.0, "summary");
    app.receive(json!({"type":"hostKey","id":first,"fingerprint":"SHA256:example"}));
    assert_eq!(app.active, first);
    app.receive(json!({"type":"needSecret","id":other}));
    assert!(matches!(app.prompt,Some(Prompt::Trust(i,_)) if i==first));
    step(&mut app, Msg::Submit);
    assert_eq!(app.active, other);
    step(&mut app, Msg::Field(Field::Secret, "private".to_owned()));
    step(&mut app, Msg::Submit);
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(
        sent.iter()
            .any(|m| m["op"] == "trust" && m["id"] == first && m["accept"] == true)
    );
    assert!(
        sent.iter().any(|m| m["op"] == "provideSecret"
            && m["id"] == other
            && m["rememberPassword"] == false)
    );
    assert!(app.login.secret.is_empty());
    step(&mut app, Msg::Close(other));
    assert_eq!(app.active, first);
    step(&mut app, Msg::Close(first));
    assert!(app.sessions.is_empty() && app.pages.len() == 1);
}
#[test]
fn terminal_clipboard_and_fullscreen_guards() {
    let (mut a, rx) = client();
    let id = connect(&mut a);
    a.receive(json!({"type":"paste","id":id,"text":"one\ntwo"}));
    assert!(matches!(a.prompt, Some(Prompt::Paste(..))));
    step(&mut a, Msg::Cancel);
    a.receive(json!({"type":"output","id":id,"text":"\u{1b}[?1049h","ack":true}));
    assert!(a.current().unwrap().term.alternate());
    a.execute(id, "pwd", true);
    a.execute(id, "pwd", false);
    step(&mut a, Msg::Close(id));
    assert!(matches!(a.prompt, Some(Prompt::Disconnect(..))));
    assert!(
        rx.try_iter()
            .all(|m| m["op"] != "input" && m["op"] != "command" && m["op"] != "close")
    );
}
#[test]
fn cd_follows_a_prompt_flushed_after_scrollback_fills() {
    let (mut app, rx) = client();
    let id = connect(&mut app);
    app.receive(json!({"id":id,"type":"files","path":"/root","entries":[]}));
    let output = |text: &str| json!({"id":id,"type":"output","text":text});
    app.receive(output(&"log\r\n".repeat(3100)));
    app.receive(output("root@host:~# "));
    app.execute(id, "cd /data", true);
    let sent = rx.try_iter().find(|c| c["op"] == "command").unwrap();
    let token = sent["follow"].as_u64().unwrap();
    app.receive(json!({"id":id,"type":"cdOrigin","token":token,"path":"/root","pid":123}));
    app.receive(output("\x1b[?2026hcd /data\r\nroot@host:/data# "));
    assert!(app.current().unwrap().term.busy());
    assert!(!rx.try_iter().any(|c| c["op"] == "checkDirectory"));
    step(&mut app, Msg::Terminal(id, terminal::Msg::FlushSync));
    assert!(!app.current().unwrap().term.busy());
    app.receive(output("\x1b[0m"));
    let checks: Vec<_> = rx
        .try_iter()
        .filter(|c| c["op"] == "checkDirectory")
        .collect();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0]["token"], token);
    assert_eq!(checks[0]["pid"], 123);
}

#[test]
fn cd_follows_only_a_matching_directory_and_respects_manual_navigation() {
    let (mut app, rx) = client();
    let id = connect(&mut app);
    let list = |path: &str| json!({"id":id,"type":"files","path":path,"entries":[]});
    app.receive(list("/root"));
    let run = |app: &mut App, line: &str, origin: &str| {
        step(app, Msg::Line(line.into()));
        step(app, Msg::Execute);
        let sent = rx.try_iter().find(|c| c["op"] == "command").unwrap();
        assert_eq!(sent["command"], line);
        let token = sent["follow"].as_u64().unwrap();
        app.receive(json!({"id":id,"type":"cdOrigin","token":token,"path":origin,"pid":123}));
        app.receive(json!({"id":id,"type":"output","text":"cd x\r\n"}));
        assert!(!rx.try_iter().any(|c| c["op"] == "checkDirectory"));
        app.receive(json!({"id":id,"type":"output","text":"[root@server data]# "}));
        token
    };
    run(&mut app, "cd /data", "/tmp");
    assert!(!rx.try_iter().any(|c| c["op"] == "checkDirectory"));
    let target = |t| json!({"id":id,"type":"cdTarget","token":t,"from":"/root","path":"/data"});
    let first = run(&mut app, "cd /data/", "/root");
    assert!(
        rx.try_iter()
            .any(|c| c["op"] == "checkDirectory" && c["token"] == first)
    );
    step(
        &mut app,
        Msg::Files(id, files::Msg::Navigate("/var".into())),
    );
    app.receive(target(first));
    let requests: Vec<_> = rx.try_iter().filter(|c| c["op"] == "list").collect();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["path"], "/var");
    app.receive(list("/var"));
    app.receive(list("/root"));
    let second = run(&mut app, " cd '../data'", "/root");
    app.receive(target(first));
    app.receive(target(second));
    let requests: Vec<_> = rx.try_iter().filter(|c| c["op"] == "list").collect();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["path"], "/data");
    app.receive(list("/data"));
    assert_eq!(app.current().unwrap().files.path(), "/data");
    step(&mut app, Msg::Files(id, files::Msg::History(-1)));
    assert!(
        rx.try_iter()
            .any(|c| c["op"] == "list" && c["path"] == "/root")
    );
}

#[test]
fn passwords_and_invalid_lines_never_reach_command_bar() {
    let (mut app, rx) = client();
    let id = connect(&mut app);
    let line = "pwd\u{2028}date";
    step(&mut app, Msg::Line(line.into()));
    step(&mut app, Msg::Execute);
    assert_eq!(app.sessions[&id].line, line);
    step(&mut app, Msg::New);
    step(&mut app, Msg::Field(Field::Secret, "private".to_owned()));
    app.receive(json!({"type":"paste","id":id,"text":"private"}));
    step(&mut app, Msg::Line("private".into()));
    step(&mut app, Msg::Execute);
    assert_eq!(app.sessions[&id].line, line);
    step(&mut app, Msg::Cancel);
    assert!(app.login.secret.is_empty());
    assert!(
        rx.try_iter()
            .all(|m| m["op"] != "command" && m["op"] != "input")
    );
}
#[test]
fn delayed_foreground_replies_cannot_close_a_new_command() {
    let (mut app, rx) = client();
    let id = connect(&mut app);
    app.execute(id, "sleep 5", true);
    step(&mut app, Msg::Close(id));
    let first = rx
        .try_iter()
        .find(|m| m["op"] == "checkForeground")
        .unwrap()["probe"]
        .clone();
    app.dispatch(id, vec![json!({"op":"input","data":"x"})]);
    assert!(app.checking.is_none());
    step(&mut app, Msg::Close(id));
    let second = rx
        .try_iter()
        .find(|m| m["op"] == "checkForeground")
        .unwrap()["probe"]
        .clone();
    assert_ne!(first, second);
    app.receive(json!({"type":"foreground","id":id,"probe":first,"running":false}));
    assert!(app.sessions.contains_key(&id) && app.checking.is_some());
    app.receive(json!({"type":"foreground","id":id,"probe":second,"running":true}));
    assert!(matches!(app.prompt, Some(Prompt::Disconnect(..))));
}
#[test]
fn stale_background_frames_are_acknowledged() {
    let (mut a, rx) = client();
    let id = connect(&mut a);
    step(&mut a, Msg::Plus);
    a.receive(json!({"type":"metrics","id":id,"monitor":"full","frame":7}));
    a.receive(json!({"type":"output","base64":"Cg==","id":id,"ack":true}));
    assert_eq!(
        rx.try_iter()
            .filter(|v| v["op"] == "ack" && v["id"] == id)
            .count(),
        2
    );
    assert!(a.current().is_none());
}

#[test]
fn home_and_server_actions_hit_the_visible_controls() {
    let (mut app, rx) = client();
    app.size = Size::new(1440., 908.);
    let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    let mut cache = Cache::new();
    let mut click = |app: &mut App, point: Point, button: mouse::Button| {
        let mut ui = UserInterface::build(
            app.view(),
            app.size,
            std::mem::replace(&mut cache, Cache::new()),
            &mut renderer,
        );
        let mut out = Vec::new();
        let _ = ui.update(
            &[
                Event::Window(window::Event::RedrawRequested(Instant::now())),
                Event::Mouse(mouse::Event::CursorMoved { position: point }),
                Event::Mouse(mouse::Event::ButtonPressed(button)),
                Event::Mouse(mouse::Event::ButtonReleased(button)),
            ],
            mouse::Cursor::Available(point),
            &mut renderer,
            &mut clipboard::Null,
            &mut out,
        );
        cache = ui.into_cache();
        for msg in out {
            step(app, msg);
        }
    };
    let profiles = std::mem::take(&mut app.profiles);
    assert!(!app.left_visible());
    click(&mut app, Point::new(720., 538.), mouse::Button::Left);
    assert!(matches!(app.prompt, Some(Prompt::Login)));
    step(&mut app, Msg::Cancel);
    app.profiles = profiles;
    assert!(app.left_visible());
    click(&mut app, Point::new(1220., 22.), mouse::Button::Left);
    assert!(app.prompt.is_none());
    click(&mut app, Point::new(1280., 188.), mouse::Button::Left);
    assert!(matches!(app.prompt, Some(Prompt::Login)));
    assert!(app.login.host.is_empty() && app.sessions.is_empty());
    step(&mut app, Msg::Cancel);
    let server = Point::new(566., 275.);
    click(&mut app, server, mouse::Button::Right);
    assert!(matches!(app.panel, Some(Panel::Profile(0))));
    // Dismissing an overlay must not also connect to the row behind it.
    click(&mut app, server, mouse::Button::Left);
    assert!(app.panel.is_none() && app.sessions.is_empty());
    click(&mut app, server, mouse::Button::Left);
    assert_eq!(rx.try_iter().filter(|m| m["op"] == "connect").count(), 1);
    let first = app.active;
    let tab = Point::new(398., 22.);
    click(&mut app, tab, mouse::Button::Right);
    assert!(matches!(app.panel, Some(Panel::Tab(id)) if id == first));
    assert_eq!(app.cursor, tab);
    click(&mut app, Point::new(432., 41.), mouse::Button::Left);
    assert_eq!(app.pages.len(), 2);
    let second = app.active;
    click(&mut app, tab, mouse::Button::Right);
    assert_eq!(app.active, second);
    // The disabled Connect button must not dismiss or click through the menu.
    click(&mut app, Point::new(432., 106.), mouse::Button::Left);
    assert_eq!(app.pages, [first, second]);
    assert!(matches!(app.panel, Some(Panel::Tab(id)) if id == first));
    click(&mut app, Point::new(432., 78.), mouse::Button::Left);
    assert_eq!(app.active, second);
    assert!(app.sessions[&first].phase == Phase::Closed);
    assert!(app.sessions[&second].phase == Phase::Connecting);
    click(&mut app, tab, mouse::Button::Right);
    click(&mut app, Point::new(432., 106.), mouse::Button::Left);
    assert!(!app.sessions.contains_key(&first));
    assert_eq!(app.pages, [app.active, second]);
    assert!(app.current().unwrap().phase == Phase::Connecting);
}

fn layout_frame(app: &mut App, r: &mut iced::Renderer, cache: &mut Cache) {
    let size = app.size;
    let mut interface =
        UserInterface::build(app.view(), size, std::mem::replace(cache, Cache::new()), r);
    let mut out = vec![];
    let cursor = mouse::Cursor::Unavailable;
    let _ = interface.update(
        &[Event::Window(
            window::Event::RedrawRequested(Instant::now()),
        )],
        cursor,
        r,
        &mut clipboard::Null,
        &mut out,
    );
    interface.draw(r, &app.theme, &renderer::Style::default(), cursor);
    *cache = interface.into_cache();
    for msg in out {
        step(app, msg)
    }
}

fn draw(app: &mut App, r: &mut iced::Renderer, cache: &mut Cache, tag: &str) {
    layout_frame(app, r, cache);
    let size = app.size;
    if let Some(path) = std::env::var_os("REEFSSH_RENDER_DIR") {
        let rgba = r.screenshot(
            Size::new(size.width as u32, size.height as u32),
            1.,
            iced::Color::WHITE,
        );
        let locale = if english() { ".en" } else { "" };
        let file = std::path::PathBuf::from(path).join(format!("{tag}{locale}.rgba"));
        assert_eq!(rgba.len(), 4 * size.width as usize * size.height as usize);
        std::fs::write(file, &rgba).unwrap();
        eprintln!("RENDERED {tag}");
        std::thread::sleep(Duration::from_millis(550));
        drop(rgba);
    }
}
#[test]
fn frp_detects_once_when_each_server_panel_becomes_visible() {
    let (mut app, rx) = client();
    let other = connect(&mut app);
    step(&mut app, Msg::Plus);
    let id = connect(&mut app);
    step(&mut app, Msg::Tick);
    assert!(!rx.try_iter().any(|v| v["op"] == "frp"));
    step(
        &mut app,
        Msg::Plugin(id, plugins::Msg::Enable(frp::TAB.into())),
    );
    assert_eq!(app.current().unwrap().pane, frp::TAB);
    let detections = || {
        rx.try_iter()
            .filter(|v| v["action"] == "detect")
            .map(|v| v["id"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(detections(), [id]);
    step(&mut app, Msg::Tab(other));
    assert!(detections().is_empty());
    step(&mut app, Msg::Pane(frp::TAB.into()));
    assert_eq!(detections(), [other]);
    step(&mut app, Msg::Tab(id));
    let changes: Vec<_> = rx.try_iter().filter(|v| v["op"] == "frp").collect();
    assert_eq!(changes.len(), 2);
    for (sid, shown) in [(id, true), (other, false)] {
        assert!(
            changes
                .iter()
                .any(|v| v["action"] == "observe" && v["id"] == sid && v["visible"] == shown)
        );
    }
    for _ in 0..3 {
        step(&mut app, Msg::Tick);
    }
    assert!(!rx.try_iter().any(|v| v["op"] == "frp"));
    step(
        &mut app,
        Msg::Plugin(id, plugins::Msg::Remove(frp::TAB.into())),
    );
    assert!(
        rx.try_iter()
            .any(|v| v["op"] == "frp" && v["action"] == "stopAll")
    );
    assert_eq!(app.current().unwrap().pane, "files");
}

#[test]
fn binary_log_stays_closed_and_shows_a_notice_without_retrying() {
    let (mut app, rx) = client();
    let id = connect(&mut app);
    let path = "/srv/services/archive.zst";
    let request = app
        .sessions
        .get_mut(&id)
        .unwrap()
        .files
        .preview_log(path.into());
    let message = "二进制文件无法预览";
    app.receive(
        json!({"id":id,"type":"fileError","op":"preview","path":path,
        "token":request[0]["token"],"binary":true,"text":message}),
    );
    assert!(!app.sessions[&id].files.overlay_open());
    assert_eq!(app.toast.as_ref().unwrap().0, message);
    step(&mut app, Msg::Tick);
    assert!(!rx.try_iter().any(|cmd| cmd["op"] == "preview"));
    app.size = Size::new(1440., 908.);
    let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    draw(&mut app, &mut renderer, &mut Cache::new(), "binary-notice");
}
#[test]
fn file_tail_is_active_only_in_the_foreground_session() {
    let (mut app, rx) = client();
    let id = connect(&mut app);
    let path = "/srv/service.log";
    let cmd = app
        .sessions
        .get_mut(&id)
        .unwrap()
        .files
        .preview_log(path.into());
    let token = &cmd[0]["token"];
    let batch = |event| Msg::Events(Arc::new(vec![event]));
    step(
        &mut app,
        batch(json!({"id":id,"type":"preview","mode":"live","path":path,
        "token":token,"text":"first\n","tailReady":true})),
    );
    let action = || rx.try_iter().find(|cmd| cmd["op"] == "fileTail").unwrap();
    let start = action();
    assert_eq!(start["action"], "start");
    step(&mut app, Msg::Tick);
    assert!(!rx.try_iter().any(|cmd| cmd["op"] == "preview"));
    step(
        &mut app,
        batch(json!({"id":id,"type":"fileTail","token":token,
        "streamId":start["streamId"],"text":"second\n"})),
    );
    assert_eq!(action()["action"], "ack");
    step(&mut app, Msg::Plus);
    assert_eq!(action()["action"], "stop");
    step(&mut app, Msg::Tab(id));
    let restart = action();
    assert_eq!(restart["action"], "start");
    assert_ne!(restart["streamId"], start["streamId"]);
    app.panel = Some(Panel::Transfers);
    step(&mut app, Msg::Tick);
    assert_eq!(action()["action"], "stop");
    step(&mut app, Msg::Tick);
    assert!(
        !rx.try_iter()
            .any(|v| v["op"] == "preview" || v["op"] == "fileTail")
    );
    app.panel = None;
    step(&mut app, Msg::Tick);
    assert_eq!(action()["action"], "start");
    step(&mut app, Msg::Files(id, files::Msg::Cancel));
    assert_eq!(action()["action"], "stop");
}

#[test]
fn preview_layout_without_window() {
    let (mut app, _rx) = client();
    let id = connect(&mut app);
    app.size = Size::new(1440., 908.);
    let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    let mut cache = Cache::new();
    let path = "/srv/services/config.yaml";
    let f = &mut app.sessions.get_mut(&id).unwrap().files;
    f.preview_log(path.into());
    let request = f.update(files::Msg::Preview("head"));
    let token = &request[0]["token"];
    assert!(f.checking_preview() && f.overlay().is_none());
    let content = "services:\n  gateway:\n    image: nginx:alpine\n    ports:\n      - 8080:80\n    restart: unless-stopped\n  redis:\n    image: redis:7\n    volumes:\n      - cache:/data\n";
    app.receive(json!({"type":"preview","token":token,"mode":"head","id":id,"path":path,"offset":0,"editable":true,"text":content,"more":true}));
    draw(&mut app, &mut renderer, &mut cache, "preview-read");
    step(&mut app, Msg::Files(id, files::Msg::EditSegment));
    draw(&mut app, &mut renderer, &mut cache, "preview-edit");
}
mod auth;
mod config_cards;
mod container_terminal;
mod history;
mod plugin_table;
mod redraw;
mod tab_actions;
mod update_flow;

// Optional test with a real external directory. Use a fresh store and capture
// the SSH-bound requests in memory without opening a network connection.
#[test]
#[ignore = "requires REEFSSH_TEST_PORTABLE with the pinned companion plugins"]
fn portable_plugins_are_registered_before_init_and_run_only_on_demand() -> anyhow::Result<()> {
    let exe = std::env::var_os("REEFSSH_TEST_PORTABLE").expect("set REEFSSH_TEST_PORTABLE");
    let dir = std::env::temp_dir().join(format!("reef-registry-{}", getrandom::u64().unwrap()));
    std::fs::create_dir(&dir)?;
    let db = Arc::new(Mutex::new(crate::store::Store::load(
        dir.join("connections.json"),
    )?));
    let registry = crate::components::Registry::default();
    let (out, events) = mpsc::channel();
    let emit: crate::connection::Emit = Arc::new(move |v| out.send(v).unwrap());
    let restored = registry.restore_from(&db, &emit, std::path::Path::new(&exe));
    drop(db);
    std::fs::remove_dir_all(dir)?;
    restored?;
    let (tx, rx) = mpsc::channel();
    let mut app = App::new(tx);
    let mut keys = Vec::new();
    for event in events.try_iter() {
        if event["type"] == "localPlugin" {
            assert!(event.get("remoteSource").is_none());
            keys.push((
                format!("extra-{}", event["meta"]["tab"].as_str().unwrap()),
                event["meta"]["id"].clone(),
            ));
        }
        app.receive(event);
    }
    assert_eq!(keys.len(), 5);
    app.receive(json!({"type":"init","options":{},"profiles":[{"host":"build.example.org","port":22,"name":"开发环境","user":"ops"}]}));
    assert!(app.plugins.tabs().is_empty());
    let id = connect(&mut app);
    step(&mut app, Msg::Panel(Panel::Plugins));
    step(&mut app, Msg::Tick);
    assert!(rx.try_iter().all(|v| v["op"] != "component"));
    if std::env::var_os("REEFSSH_RENDER_DIR").is_some() {
        app.size = Size::new(1440., 908.);
        let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
        draw(&mut app, &mut renderer, &mut Cache::new(), "plugins-ready");
    }
    step(&mut app, Msg::HidePanel);
    for (key, tool) in keys {
        step(&mut app, Msg::Plugin(id, plugins::Msg::Enable(key)));
        step(&mut app, Msg::Tick);
        let mut request = rx
            .try_iter()
            .find(|m| m["op"] == "component")
            .expect("plugin list request");
        assert_eq!(request["tool"], tool);
        assert_eq!(request["action"], "list");
        registry.authorize(&mut request)?;
        let (command, source) = crate::components::command(&request)?;
        assert!(!source.is_empty());
        let expected = match tool.as_str().unwrap() {
            "docker" => "sh -s -- list",
            "pm2" => "node - ",
            _ => "python3 -I -B - ",
        };
        assert!(command.lines().nth(1).unwrap().starts_with(expected));
    }
    assert_eq!(app.plugins.tabs().len(), 5);
    Ok(())
}

#[test]
fn native_layout_without_window() {
    render_workspace(Language::Chinese);
}

#[test]
fn english_layout_without_window() {
    render_workspace(Language::English);
    Language::Chinese.activate();
}

#[test]
fn settings_language_is_applied_on_save_and_preserves_the_session() {
    let (mut a, rx) = client();
    let id = connect(&mut a);
    let name = a.sessions[&id].profile.name.clone();
    assert!(!english());
    step(&mut a, Msg::Prefs);
    step(&mut a, Msg::SetLanguage(Language::English));
    step(&mut a, Msg::Cancel);
    assert!(!english());
    step(&mut a, Msg::Prefs);
    assert_eq!(a.settings.language, Language::Chinese);
    step(&mut a, Msg::SetLanguage(Language::English));
    step(&mut a, Msg::Field(Field::Font, "0".into()));
    step(&mut a, Msg::Submit);
    assert!(!english());
    step(&mut a, Msg::Field(Field::Font, "15".into()));
    step(&mut a, Msg::Submit);
    assert!(english());
    assert_eq!(a.active, id);
    assert_eq!(a.sessions[&id].profile.name, name);
    assert_eq!(a.sessions[&id].phase.label(), "Connected");
    let opts = rx.try_iter().find(|cmd| cmd["op"] == "options").unwrap();
    assert_eq!(opts["options"]["language"], "en");
    step(&mut a, Msg::Prefs);
    assert_eq!(a.settings.language, Language::English);
    step(&mut a, Msg::SetLanguage(Language::Chinese));
    step(&mut a, Msg::Submit);
    assert_eq!(a.sessions[&id].phase.label(), "已连接");
}

fn render_workspace(language: Language) {
    let (mut a, _rx) = client_in(language);
    assert_eq!(english(), language == Language::English);
    a.size = Size::new(1440., 908.);
    let mut r = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    let mut cache = Cache::new();
    let profiles = std::mem::take(&mut a.profiles);
    draw(&mut a, &mut r, &mut cache, "home");
    a.profiles = profiles;
    draw(&mut a, &mut r, &mut cache, "servers");
    step(&mut a, Msg::New);
    draw(&mut a, &mut r, &mut cache, "login");
    step(&mut a, Msg::Cancel);
    let id = connect(&mut a);
    draw(&mut a, &mut r, &mut cache, "single");
    a.receive(json!({"type":"output","id":id,"text":"\u{1b}[1;32mops@build\u{1b}[0m:\u{1b}[1;34m~/services\u{1b}[0m$ ls -l\r\ntotal 16\r\ndrwxr-xr-x  3 ops ops 4096 Jan 20 12:12 logs\r\ndrwxr-xr-x  3 ops ops 4096 Jan 21 09:45 public\r\n-rw-r--r--  1 ops ops  128 Jan 21 09:45 README.md\r\n\u{1b}[1;32mops@build\u{1b}[0m:\u{1b}[1;34m~/services\u{1b}[0m$ "}));
    a.receive(json!({"type":"files","id":id,"path":"/home/ops/services","entries":[{"name":"logs","dir":true,"uid":1000,"gid":1000,"mode":"drwxr-xr-x","mtime":1777113000},{"name":"public","dir":true,"mode":"drwxr-xr-x","mtime":1777113000},{"name":"README.md","size":128,"mode":"-rw-r--r--","mtime":1777113000}]}));
    let processes = json!([
        {"pid":692,"command":"nginx","cpu":4.1,"rss":32000000,"user":"www","state":"S"},
        {"pid":756,"command":"sshd","cpu":1.1,"rss":15200000,"user":"ops","state":"R"}
    ]);
    for i in 0..12 {
        a.receive(json!({"type":"metrics","id":id,"data":{"uptime":183600,"load":[0.14,0.09,0.17],"cpu":18.4,"cores":4,
            "memory":{"used":2941100032u64,"total":8589934592u64},"swap":{"used":0,"total":2147483648u64},
            "nets":[{"name":"eth0","rx":4000+(i*719)%1500,"tx":3100+(i*314)%1100}],"latency":21,
            "disks":[{"path":"/","used":4294967296u64,"total":17394100212u64}],
            "processes":processes,"top":processes,"processCount":2}}));
    }
    draw(&mut a, &mut r, &mut cache, "workspace");
    step(&mut a, Msg::Plus);
    let empty = a.active;
    step(&mut a, Msg::Tab(id));
    step(&mut a, Msg::Cursor(Point::new(396., 30.)));
    step(&mut a, Msg::Panel(Panel::Tab(id)));
    draw(&mut a, &mut r, &mut cache, "tab-menu");
    step(&mut a, Msg::HidePanel);
    step(&mut a, Msg::Close(empty));
    step(&mut a, Msg::Panel(Panel::Transfers));
    draw(&mut a, &mut r, &mut cache, "transfers");
    step(&mut a, Msg::HidePanel);
    for (p, tag) in [(Panel::Servers, "picker"), (Panel::Plugins, "plugins")] {
        step(&mut a, Msg::Panel(p));
        draw(&mut a, &mut r, &mut cache, tag);
        step(&mut a, Msg::HidePanel);
    }
    step(&mut a, Msg::Prefs);
    draw(&mut a, &mut r, &mut cache, "settings");
    step(&mut a, Msg::Cancel);
    a.size = Size::new(900., 598.);
    for pane in ["processes", "network", "commands", "files"] {
        step(&mut a, Msg::Pane(pane.into()));
        draw(&mut a, &mut r, &mut cache, pane);
    }
    step(&mut a, Msg::TabAction(id, TabAction::Disconnect));
    assert!(a.current().unwrap().phase == Phase::Closed);
    step(&mut a, Msg::Panel(Panel::Tab(id)));
    draw(&mut a, &mut r, &mut cache, "tab-offline");
    step(&mut a, Msg::HidePanel);
    let mut ui = UserInterface::build(a.view(), a.size, cache, &mut r);
    let mut out = vec![];
    let _ = ui.update(
        &[
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ],
        mouse::Cursor::Available(Point::new(4., 4.)),
        &mut r,
        &mut clipboard::Null,
        &mut out,
    );
}
