use super::*;
use plugin_table::portable_manifest;
use plugins::Event as Action;

const MAIN: &str = r#"user www www;
worker_processes auto;
error_log /www/wwwlogs/nginx_error.log crit;
pid /www/server/nginx/logs/nginx.pid;
worker_rlimit_nofile 51200;

stream {
    log_format tcp_format '$remote_addr [$time_local] $protocol $status $bytes_sent';
    access_log /www/wwwlogs/tcp-access.log tcp_format;
    error_log /www/wwwlogs/tcp-error.log;
    include /www/server/panel/vhost/nginx/tcp/*.conf;
}
events
{
    use epoll;
    worker_connections 51200;
    multi_accept on;
}
http {
    include mime.types;
    include proxy.conf;
    default_type application/octet-stream;
    sendfile on;
    keepalive_timeout 65;
    gzip on;
    include /www/server/panel/vhost/nginx/*.conf;

    upstream api_pool {
        least_conn;
        server 127.0.0.1:8100;
        server 127.0.0.1:8101;
        keepalive 32;
    }
    server {
        listen 80;
        server_name api.example.org;
        root /srv/www/public;
        index index.html;
        access_log /www/wwwlogs/api.example.org.log;
        client_max_body_size 16m;
        location /api/ {
            proxy_pass http://api_pool;
            proxy_http_version 1.1;
            proxy_set_header Host $host;
            proxy_set_header X-Real-IP $remote_addr;
        }
        location /assets/ {
            expires 30d;
            access_log off;
            try_files $uri =404;
        }
    }
}
"#;

fn files() -> Value {
    let entries = [
        ("nginx.conf", MAIN),
        (
            "mime.types",
            "types {\n    text/html html htm;\n    text/css css;\n    image/png png;\n}\n",
        ),
        (
            "proxy.conf",
            "proxy_connect_timeout 15s;\nproxy_read_timeout 60s;\n",
        ),
        (
            "enable-php.conf",
            "location ~ \\.php$ { fastcgi_pass 127.0.0.1:9000; }\n",
        ),
        (
            "fastcgi.conf",
            "fastcgi_param QUERY_STRING $query_string;\n",
        ),
        (
            "cache.conf",
            "proxy_cache_path /var/cache/nginx keys_zone=cache:10m;\n",
        ),
        (
            "websocket.conf",
            "map $http_upgrade $connection_upgrade { default upgrade; '' close; }\n",
        ),
        (
            "static.example.org.conf",
            "server { listen 80; server_name static.example.org; }\n",
        ),
        ("status.conf", "location /status { stub_status; }\n"),
    ];
    Value::Array(entries.iter().map(|(name, text)| {
        json!({"name":format!("/www/server/nginx/conf/{name}"),"main":*name=="nginx.conf","content":text})
    }).collect())
}

// Hit the actual card, without binding the test to the exact panel or toolbar height.
fn click_first_card(app: &App, renderer: &mut iced::Renderer, edit: bool) -> Msg {
    let mut ui = UserInterface::build(app.view(), app.size, Cache::new(), renderer);
    let top = app.size.height - app.bottom_height();
    let xs = if edit {
        (420..680).step_by(9)
    } else {
        (300..420).step_by(30)
    };
    for x in xs {
        for y in (80..210).step_by(9) {
            let position = Point::new(app.side_width() + x as f32, top + y as f32);
            let mut out = Vec::new();
            let _ = ui.update(
                &[
                    Event::Window(window::Event::RedrawRequested(Instant::now())),
                    Event::Mouse(mouse::Event::CursorMoved { position }),
                    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                ],
                mouse::Cursor::Available(position),
                renderer,
                &mut clipboard::Null,
                &mut out,
            );
            if let Some(msg) = out.into_iter().find(|m| {
                matches!(
                    (edit, m),
                    (
                        false,
                        Msg::Plugin(_, plugins::Msg::Local(_, _, Action::Block(Some(0))))
                    ) | (
                        true,
                        Msg::Plugin(_, plugins::Msg::Local(_, _, Action::EditBlock(0, 0, _)))
                    )
                )
            }) {
                return msg;
            }
        }
    }
    panic!("No clickable global settings card (edit = {edit})");
}

#[test]
#[ignore = "requires REEFSSH_TEST_PORTABLE with the pinned companion plugins"]
fn portable_nginx_cards_open_details_and_switch_files_without_server_requests() -> anyhow::Result<()>
{
    let nginx = portable_manifest("nginx")?;
    for language in [Language::Chinese, Language::English] {
        let (mut app, rx) = client_in(language);
        app.receive(nginx.clone());
        let id = connect(&mut app);
        let key = "extra-nginx";
        let local = |action| plugins::Msg::Local(id, key.into(), action);
        let action = |event| Msg::Plugin(id, local(event));
        step(&mut app, Msg::Plugin(id, plugins::Msg::Enable(key.into())));
        step(&mut app, Msg::Tick);
        let request = rx.try_iter().find(|cmd| cmd["op"] == "component").unwrap();
        assert_eq!(request["tool"], "nginx");
        assert_eq!(request["action"], "list");
        let rows = files();
        app.receive(json!({"type":"component","id":id,"tool":"nginx","action":"list","ok":true,"items":rows}));
        app.receive(json!({"type":"output","id":id,"text":"\u{1b}[1;32mops@build\u{1b}[0m:\u{1b}[1;34m~/services\u{1b}[0m$ "}));
        let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
        let mut cache = Cache::new();
        if language == Language::English {
            app.size = Size::new(1440., 908.);
            app.bottom = 480.;
            draw(&mut app, &mut renderer, &mut cache, "nginx-english");
            continue;
        }
        app.size = Size::new(1675., 1068.);
        app.bottom = 646.;
        draw(&mut app, &mut renderer, &mut cache, "nginx-wide");
        let edit = click_first_card(&app, &mut renderer, true);
        step(&mut app, edit);
        draw(&mut app, &mut renderer, &mut cache, "nginx-edit");
        use iced::widget::text_editor;
        step(
            &mut app,
            action(Action::EditText(text_editor::Action::Edit(
                text_editor::Edit::Insert(' '),
            ))),
        );
        assert!(app.plugins.dirty(id));
        step(&mut app, action(Action::Cancel));
        step(&mut app, action(Action::Cancel));
        assert!(!app.plugins.dirty(id));
        let click = click_first_card(&app, &mut renderer, false);
        step(&mut app, click);
        step(&mut app, action(Action::Block(None)));
        step(&mut app, action(Action::Block(Some(5))));
        draw(&mut app, &mut renderer, &mut cache, "nginx-detail");
        step(&mut app, action(Action::Source(true)));
        layout_frame(&mut app, &mut renderer, &mut cache);
        step(&mut app, action(Action::Block(None)));
        step(&mut app, action(Action::Select(1)));
        layout_frame(&mut app, &mut renderer, &mut cache);
        let copied = app.plugins.update(id, local(Action::Copy));
        assert_eq!(copied[0]["text"], rows[1]["content"]);
        step(&mut app, action(Action::Select(0)));
        app.size = Size::new(900., 598.);
        app.bottom = 364.;
        draw(&mut app, &mut renderer, &mut cache, "nginx-narrow");
        assert!(rx.try_iter().all(|m| m["op"] != "component"));
    }
    Ok(())
}
