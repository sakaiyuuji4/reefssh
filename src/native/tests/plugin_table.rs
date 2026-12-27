use super::*;
use plugins::Event as Action;

fn containers() -> Value {
    json!([
        {
            "name":"edge-web", "state":"running", "image":"nginx:1.27-alpine",
            "ports":"0.0.0.0:80->80/tcp, 0.0.0.0:443->443/tcp, [::]:443->443/tcp",
            "detail":"Up 3 days (healthy)", "id":"a8ce5174b2903d6f".repeat(4)
        },
        {
            "name":"orders-api", "state":"running",
            "image":format!("registry.example.org/services/orders-api@sha256:{}", "d42fa5613c8eb079".repeat(4)),
            "ports":"0.0.0.0:8080->8000/tcp", "detail":"Up 42 minutes",
            "id":format!("{}7f290b14c3a861de", "b1e2d463ad17c928".repeat(3))
        },
        {
            "name":"daily-backup", "state":"exited", "image":"postgres:16-alpine",
            "ports":"", "detail":"Exited (0) 2 hours ago", "id":"c7d1a3948b2e650f".repeat(4)
        },
        {
            "name":"report-worker", "state":"dead", "image":"reports/worker:2.4.1",
            "ports":"", "detail":"Dead", "id":"6ea4138f28c790bd".repeat(4)
        },
        {
            "name":"session-cache", "state":"paused", "image":"redis:7-alpine",
            "ports":"6379/tcp", "detail":"Up 4 hours (Paused)", "id":"d0ec9f267451ab38".repeat(4)
        }
    ])
}

// Find the first visible row by right-clicking in the name column. Avoid
// assuming a particular toolbar height or testing only the backing data.
fn first_context_action(app: &App, renderer: &mut iced::Renderer) -> Msg {
    let mut ui = UserInterface::build(app.view(), app.size, Cache::new(), renderer);
    let top = app.size.height - app.bottom_height();
    for offset in (50..app.bottom_height() as usize).step_by(12) {
        let position = Point::new(app.side_width() + 65., top + offset as f32);
        let mut out = Vec::new();
        let _ = ui.update(
            &[
                Event::Window(window::Event::RedrawRequested(Instant::now())),
                Event::Mouse(mouse::Event::CursorMoved { position }),
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Right)),
            ],
            mouse::Cursor::Available(position),
            renderer,
            &mut clipboard::Null,
            &mut out,
        );
        if let Some(msg) = out.into_iter().find(|m| {
            matches!(
                m,
                Msg::Plugin(_, plugins::Msg::Local(_, _, Action::Run(..)))
            )
        }) {
            return msg;
        }
    }
    panic!("No container log action on the filtered row");
}

#[test]
#[ignore = "requires REEFSSH_TEST_PORTABLE with the pinned companion plugins"]
fn portable_docker_table_keeps_full_ids_for_search_logs_and_restart() -> anyhow::Result<()> {
    let docker = portable_manifest("docker")?;
    let shell = docker["view"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["action"] == "terminal");
    let (mut app, rx) = client();
    let restart = docker["view"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["action"] == "restart")
        .unwrap();
    app.receive(docker);
    let id = connect(&mut app);
    let key = "extra-docker";
    let local = |event| Msg::Plugin(id, plugins::Msg::Local(id, key.into(), event));
    let request = || rx.try_iter().find(|m| m["op"] == "component").unwrap();
    step(&mut app, Msg::Plugin(id, plugins::Msg::Enable(key.into())));
    step(&mut app, Msg::Tick);
    assert_eq!(request()["action"], "list");
    let rows = containers();
    app.receive(
        json!({"type":"component","id":id,"tool":"docker","action":"list","ok":true,"items":rows}),
    );
    app.receive(json!({"type":"output","id":id,"text":"\u{1b}[1;32mops@build\u{1b}[0m:\u{1b}[1;34m~/services\u{1b}[0m$ "}));
    app.receive(json!({"type":"metrics","id":id,"data":{
        "uptime":345678,"cores":4,"cpu":12.6,"load":[0.24,0.18,0.14],
        "memory":{"used":2717908992u64,"total":8589934592u64},"swap":{"used":0,"total":2147483648u64},
        "nets":[{"name":"eth0","rx":8140,"tx":3220}],"latency":24,
        "processes":[{"pid":812,"command":"dockerd","cpu":2.4,"rss":80609280,"state":"S"}],
        "processCount":127,"disks":[{"path":"/","used":17179869184u64,"total":68719476736u64}]
    }}));
    let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    let mut cache = Cache::new();
    for (width, height, tag) in [(1440., 908., "docker-wide"), (900., 598., "docker-narrow")] {
        app.size = Size::new(width, height);
        draw(&mut app, &mut renderer, &mut cache, tag);
    }

    // Also exercise the new action from the real plugin. The previous
    // portable collection remains supported with logs only.
    if let Some(index) = shell {
        app.size = Size::new(1440., 908.);
        step(&mut app, local(Action::Run(index, Some(2), 1)));
        assert!(app.plugin_terminal.is_none());
        step(&mut app, local(Action::Run(index, Some(0), 1)));
        let terminal_id = app.plugin_terminal.as_ref().unwrap().id;
        draw(&mut app, &mut renderer, &mut cache, "docker-shell");
        let dialog = |m| Msg::PluginTerminal(terminal_id, m);
        step(&mut app, dialog(plugin_terminal::Msg::Start));
        let open = rx
            .try_iter()
            .find(|m| m["op"] == "componentTerminal")
            .unwrap();
        assert_eq!(open["target"], rows[0]["id"]);
        assert_eq!(open["root"], 0);
        app.receive(json!({"type":"terminalReady","id":id,"terminalId":terminal_id}));
        app.receive(
            json!({"type":"terminalData","id":id,"terminalId":terminal_id,
            "text":"web@edge-web:/app$ pwd\r\n/app\r\nweb@edge-web:/app$ "}),
        );
        draw(&mut app, &mut renderer, &mut cache, "docker-pty");
        step(&mut app, dialog(plugin_terminal::Msg::Close));
        assert!(
            rx.try_iter()
                .any(|m| m["op"] == "terminalClose" && m["terminalId"] == terminal_id)
        );
        app.size = Size::new(900., 598.);
    }

    // Only the second container has this suffix, outside the short ID.
    step(&mut app, local(Action::Query("7f290b14c3a861de".into())));
    layout_frame(&mut app, &mut renderer, &mut cache);
    let logs = first_context_action(&app, &mut renderer);
    step(&mut app, logs);
    let log_request = rx
        .try_iter()
        .find(|m| m["op"] == "componentStream")
        .expect("right-click starts a live preview");
    assert_eq!(log_request["tool"], "docker");
    assert_eq!(log_request["lines"], 200);
    assert_eq!(log_request["action"], "logs");
    assert_eq!(log_request["target"], rows[1]["id"]);
    assert_eq!(log_request["name"], rows[1]["name"]);
    let stream = log_request["streamId"].as_u64().unwrap();
    app.receive(
        json!({"type":"streamData","id":id,"streamId":stream,"text":"ready\n","done":false}),
    );
    assert!(app.current().unwrap().files.overlay().is_some());
    assert!(
        rx.try_iter()
            .any(|m| m["op"] == "streamAck" && m["streamId"] == stream)
    );
    draw(&mut app, &mut renderer, &mut cache, "docker-live");
    step(&mut app, Msg::Cancel);
    assert!(
        rx.try_iter()
            .any(|m| m["op"] == "stopStream" && m["streamId"] == stream)
    );
    app.receive(json!({"type":"streamData","id":id,"streamId":stream,"text":"late","done":true}));
    assert!(app.current().unwrap().files.overlay().is_none());
    step(&mut app, local(Action::Run(restart, Some(1), 1)));
    assert!(rx.try_iter().all(|m| m["op"] != "component"));
    step(&mut app, local(Action::Confirm));
    let restart_request = request();
    assert_eq!(restart_request["action"], "restart");
    assert_eq!(restart_request["target"], rows[1]["id"]);
    assert_eq!(restart_request["name"], rows[1]["name"]);
    Ok(())
}

pub(super) fn portable_manifest(name: &str) -> anyhow::Result<Value> {
    let exe = std::env::var_os("REEFSSH_TEST_PORTABLE").expect("set REEFSSH_TEST_PORTABLE");
    let dir = std::env::temp_dir().join(format!("reef-plugin-{}", getrandom::u64().unwrap()));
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
    Ok(events
        .try_iter()
        .find(|v| v["meta"]["id"] == name)
        .expect("plugin manifest"))
}

#[test]
#[ignore = "requires REEFSSH_TEST_PORTABLE with the pinned companion plugins"]
fn portable_firewalld_table_shows_zone_rules_and_live_rates() -> anyhow::Result<()> {
    let firewall = portable_manifest("firewalld")?;
    let monitor = firewall["view"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["action"] == "monitor")
        .unwrap();
    let (mut app, rx) = client();
    app.receive(firewall);
    let id = connect(&mut app);
    let key = "extra-firewalld";
    let local = |event| Msg::Plugin(id, plugins::Msg::Local(id, key.into(), event));
    let request = || rx.try_iter().find(|m| m["op"] == "component").unwrap();
    step(&mut app, Msg::Plugin(id, plugins::Msg::Enable(key.into())));
    step(&mut app, Msg::Tick);
    assert_eq!(request()["action"], "list");
    let ports = json!([
        {"key":"22/tcp","port":22,"protocol":"tcp","rule":"protected"},
        {"key":"53/udp","port":53,"protocol":"udp","rule":"none"},
        {"key":"80/tcp","port":80,"protocol":"tcp","rule":"single","single":"80/tcp"},
        {"key":"443/tcp","port":443,"protocol":"tcp","rule":"single","single":"443/tcp"},
        {"key":"8080/tcp","port":8080,"protocol":"tcp","rule":"range"},
        {"key":"9000/tcp","port":9000,"protocol":"tcp","rule":"single","single":"9000/tcp"}
    ]);
    app.receive(json!({"type":"component","id":id,"tool":"firewalld","action":"list","ok":true,"items":[{
        "zone":"public","zones":["public","internal","trusted","work","dmz"],
        "rules":["80/tcp","443/tcp","8080-8099/tcp","9000/tcp","32000-32767/udp","49000-49999/tcp"],
        "services":["ssh","dhcpv6-client","http","https","mdns","cockpit","prometheus-node-exporter"],
        "ports":ports
    }]}));
    step(&mut app, local(Action::Run(monitor, None, 1)));
    let poll = request();
    assert_eq!(poll["action"], "monitor");
    assert_eq!(poll["zone"], "public");
    app.receive(json!({"type":"component","id":id,"tool":"firewalld","action":"monitor","ok":true,"items":[{
        "note":"本机 TCP / UDP，约 2 秒 IP 层采样，含协议头。转发、虚拟接口和短连接可能产生误差。",
        "ports":[
            {"key":"22/tcp","listening":true,"process":"sshd (871)","rx":1856,"tx":19664},
            {"key":"53/udp","listening":true,"process":"systemd-resolved (520)","rx":132,"tx":424},
            {"key":"80/tcp","listening":true,"process":"nginx (950)、nginx (951)、nginx (952)、nginx (953)、nginx (954)","rx":9235,"tx":67440},
            {"key":"443/tcp","listening":true,"process":"caddy (2198)","rx":99428,"tx":2465416},
            {"key":"8080/tcp","listening":true,"process":"docker-proxy (3252)","rx":0,"tx":0}
        ]
    }]}));
    app.receive(json!({"type":"output","id":id,"text":"\u{1b}[1;32mops@build\u{1b}[0m:\u{1b}[1;34m~\u{1b}[0m$ "}));
    let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    let mut cache = Cache::new();
    app.bottom = 422.;
    for (w, h, name) in [
        (1440., 908., "firewall-wide"),
        (900., 598., "firewall-narrow"),
    ] {
        app.size = Size::new(w, h);
        draw(&mut app, &mut renderer, &mut cache, name);
    }
    step(&mut app, local(Action::Stop));
    step(&mut app, local(Action::Scope("internal".into())));
    let refresh = request();
    assert_eq!(refresh["action"], "list");
    assert_eq!(refresh["zone"], "internal");
    Ok(())
}

#[test]
#[ignore = "requires REEFSSH_TEST_PORTABLE with the pinned companion plugins"]
fn portable_pm2_opens_both_log_sources_as_live_file_previews() -> anyhow::Result<()> {
    let pm2 = portable_manifest("pm2")?;
    let (mut app, rx) = client();
    let key = format!("extra-{}", pm2["meta"]["tab"].as_str().unwrap());
    app.receive(pm2);
    let id = connect(&mut app);
    step(&mut app, Msg::Plugin(id, plugins::Msg::Enable(key.clone())));
    step(&mut app, Msg::Tick);
    let request = rx.try_iter().find(|cmd| cmd["op"] == "component").unwrap();
    assert_eq!(request["tool"], "pm2");
    assert_eq!(request["action"], "list");
    let projects = json!([
        {"id":"0","name":"api-gateway","state":"online","detail":"cluster_mode",
         "image":"/srv/services/gateway/current/dist/server.js","pid":3216,"cpu":2.4,"rss":134217728,
         "uptime":197640,"restarts":1,"outLog":"/home/ops/.pm2/logs/api-gateway-out.log",
         "errLog":"/home/ops/.pm2/logs/api-gateway-error.log"},
        {"id":"1","name":"sync-worker","state":"online","detail":"fork_mode",
         "image":"/srv/services/sync.js","pid":4092,"cpu":0.6,"rss":62451712,"uptime":88400,"restarts":0,
         "outLog":"/var/log/worker/sync out.log","errLog":"/var/log/worker/sync error.log"},
        {"id":"2","name":"report-daily","state":"stopped","detail":"fork_mode",
         "image":"/srv/report/index.js","pid":0,"cpu":0,"rss":0,"uptime":0,"restarts":4,
         "outLog":"/var/log/report/out.log","errLog":"/var/log/report/error.log"},
        {"id":"3","name":"mail-queue","state":"errored","detail":"fork_mode",
         "image":"/srv/jobs/mail/queue.js","pid":0,"cpu":0,"rss":0,"uptime":0,"restarts":16,
         "outLog":"/var/log/mail/out.log","errLog":"/var/log/mail/error.log"}
    ]);
    app.receive(
        json!({"type":"component","id":id,"tool":"pm2","action":"list","ok":true,"items":projects}),
    );
    app.receive(json!({"type":"output","id":id,"text":"\u{1b}[1;32mops@build\u{1b}[0m:\u{1b}[1;34m~/services\u{1b}[0m$ "}));
    app.size = Size::new(1440., 908.);
    app.bottom = 366.;
    let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    draw(&mut app, &mut renderer, &mut Cache::new(), "pm2-wide");
    for (source, field) in [(0, "outLog"), (1, "errLog")] {
        step(
            &mut app,
            Msg::Plugin(
                id,
                plugins::Msg::Local(id, key.clone(), Action::Log(1, source, 1)),
            ),
        );
        let preview = rx.try_iter().find(|cmd| cmd["op"] == "preview").unwrap();
        assert_eq!(preview["path"], projects[1][field]);
        assert_eq!(preview["mode"], "live");
        assert_eq!(preview["start"], true);
        assert_eq!(app.sessions[&id].pane, key);
        assert!(app.sessions[&id].files.following());
        app.receive(
            json!({"id":id,"type":"preview","path":preview["path"],"mode":"live",
            "token":preview["token"],"text":"line\n","more":false}),
        );
        step(&mut app, Msg::Tick);
        let next = rx.try_iter().find(|cmd| cmd["op"] == "preview").unwrap();
        assert_eq!(next["path"], preview["path"]);
        assert_eq!(next["start"], false);
        step(&mut app, Msg::Files(id, files::Msg::Cancel));
        assert!(!app.sessions[&id].files.following());
        assert_eq!(app.sessions[&id].pane, key);
    }
    Ok(())
}
