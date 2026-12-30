use super::*;

#[test]
fn directory_usage_is_explicit_and_ignores_stale_results() {
    let mut f = files();
    f.context = Some(Target::folder("/srv/目标".into()));
    let req = f.update(Msg::Action("directoryUsage"));
    assert_eq!(req[0]["path"], "/srv/目标");
    assert_eq!(f.update(Msg::Cancel)[0]["op"], "cancelUsage");
    f.context = Some(Target::folder("/srv/目标".into()));
    let next = f.update(Msg::Action("directoryUsage"));
    let mut reply =
        json!({"type":"directoryUsage","path":"/srv/目标","bytes":2048,"token":req[0]["token"]});
    f.receive(&reply);
    assert!(matches!(f.dialog, Some(Dialog::Usage { result: None, .. })));
    reply["token"] = next[0]["token"].clone();
    f.receive(&reply);
    assert!(matches!(f.dialog,Some(Dialog::Usage {result:Some(ref s),..}) if s=="2.0 KiB"));
}

fn files() -> Files {
    let mut f = Files::default();
    f.receive(&json!({"type":"files","path":"/srv","entries":[
        {"name":"file.log","size":42},{"name":"目标","dir":true},{"name":"第二个.txt","size":1024}
    ]}));
    f
}

#[test]
fn favorites_name_and_jump_use_the_selected_path() {
    let mut f = files();
    f.update(Msg::BlankContext);
    assert_eq!(f.update(Msg::Action("bookmark"))[0]["path"], "/srv");
    f.set_bookmarks(&json!(["/srv/目标"]));
    f.update(Msg::ToggleBookmarks);
    assert!(f.bookmarks_open);
    f.update(Msg::NameBookmark("/srv/目标".into()));
    f.update(Msg::EditName("项目".into()));
    assert_eq!(
        f.update(Msg::ApplyName),
        [json!({"op":"directoryBookmark","path":"/srv/目标","name":"项目","saved":true})]
    );
    f.update(Msg::Context(Target::folder("/srv/目标".into())));
    assert_eq!(
        f.update(Msg::Action("terminalCd")),
        [json!({"op":"terminalCd","path":"/srv/目标"})]
    );
    assert!(!f.bookmarks_open);
}

#[test]
fn terminal_jump_clears_input_and_quotes_the_directory() {
    use crate::native::{App, Phase, Session};
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new(tx);
    let profile = serde_json::from_value(json!({"host":"host","user":"dev","port":22})).unwrap();
    let mut s = Session::new(profile, &app.init);
    s.phase = Phase::Ready;
    s.line = "unfinished".into();
    app.sessions.insert(1, s);
    app.active = 1;
    for path in ["/a\nb", "relative", "/a\r"] {
        app.dispatch(1, vec![json!({"op":"terminalCd","path":path})]);
    }
    assert!(rx.try_recv().is_err());
    assert_eq!(app.sessions[&1].line, "unfinished");
    let jump = json!({"op":"terminalCd","path":"/srv/it's $(pwd)"});
    app.dispatch(1, vec![jump.clone()]);
    assert_eq!(
        rx.try_recv().unwrap()["data"],
        "\x05\x15cd '/srv/it'\\''s $(pwd)'\r"
    );
    assert!(app.sessions[&1].line.is_empty());
    app.dispatch(1, vec![jump]);
    assert!(rx.try_recv().is_err());
}

#[test]
fn directory_bookmarks_jump_directly_and_update_only_matching_tabs() {
    use crate::native::{App, Session};
    use crate::store::Profile;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new(tx);
    let key = "dev@[host]:22";
    app.init["directoryBookmarks"][key] = json!(["/srv"]);
    for (id, port) in [(1, 22), (2, 22), (3, 2222)] {
        let profile: Profile =
            serde_json::from_value(json!({"host":"host","user":"dev","port":port})).unwrap();
        app.sessions.insert(id, Session::new(profile, &app.init));
    }
    assert_eq!(app.sessions[&1].files.bookmarks, ["/srv"]);
    app.receive(json!({"type":"directoryBookmarks","key":key,"paths":["/srv/目标","/srv"]}));
    assert!(rx.try_recv().is_err());
    assert_eq!(app.sessions[&1].files.bookmarks, ["/srv/目标", "/srv"]);
    assert_eq!(app.sessions[&2].files.bookmarks, ["/srv/目标", "/srv"]);
    assert!(app.sessions[&3].files.bookmarks.is_empty());
    let mut f = files();
    f.update(Msg::Context(Target::folder("/srv/目标".into())));
    assert_eq!(
        f.update(Msg::Action("bookmark")),
        [json!({"op":"directoryBookmark","path":"/srv/目标","saved":true})]
    );
    assert!(f.bookmarks.is_empty());
    f.set_bookmarks(&app.init["directoryBookmarks"][key]);
    assert_eq!(
        f.update(Msg::Navigate(f.bookmarks[0].clone())),
        [json!({"op":"list","path":"/srv/目标"})]
    );
    assert_eq!(
        f.update(Msg::SetBookmark("/gone".into(), false)),
        [json!({"op":"directoryBookmark","path":"/gone","saved":false})]
    );
}

fn open_preview(mode: &'static str, raw: &str, offset: u64, more: bool) -> (Files, u64) {
    let mut f = files();
    let token = f.start_preview("/srv/file.log".into(), mode)[0]["token"]
        .as_u64()
        .unwrap();
    f.receive(
        &json!({"type":"preview","path":"/srv/file.log","mode":mode,"token":token,
        "offset":offset,"text":raw,"editable":true,"more":more}),
    );
    (f, token)
}

fn exported(f: &mut Files) -> String {
    assert_eq!(f.update(Msg::Export), [json!({"op":"exportPreview"})]);
    f.export_preview().unwrap().text()
}

#[test]
fn live_log_filters_are_local_and_export_only_displayed_matches() {
    let (mut f, _) = open_preview(
        "live",
        concat!(
            "[INFO] error in message · API\n",
            "\x1b[31m[ERROR]\x1b[0m API 失败\n",
            "{\"level\":\"warn\",\"msg\":\"api slow\"}\n",
            "错误：启动失败\n"
        ),
        0,
        false,
    );
    for msg in [
        Msg::LogQuery("api".into()),
        Msg::LogLevel(log::Level::Error),
    ] {
        let out = f.update(msg);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["op"], "fileScroll");
    }
    assert_eq!(exported(&mut f), "[ERROR] API 失败");
    assert!(f.export_preview().unwrap().name.contains("筛选"));
    f.update(Msg::LogLevel(log::Level::Warn));
    assert_eq!(exported(&mut f), r#"{"level":"warn","msg":"api slow"}"#);
    f.update(Msg::LogQuery("失败".into()));
    assert!(f.export_preview().is_none());
    f.update(Msg::LogLevel(log::Level::All));
    assert_eq!(exported(&mut f), "[ERROR] API 失败\n错误：启动失败");
    f.update(Msg::LogQuery(String::new()));
    assert_eq!(exported(&mut f).lines().count(), 4);
    let (mut head, _) = open_preview("head", "plain\n", 0, false);
    assert!(head.update(Msg::LogLevel(log::Level::Warn)).is_empty());
    assert_eq!(exported(&mut head), "plain");
}

#[test]
fn live_log_filters_track_partial_rows_eviction_and_rotation() {
    let (mut f, token) = open_preview("live", "[WARN] old\n[WA", 0, false);
    f.update(Msg::LogLevel(log::Level::Warn));
    let page = |f: &mut Files, text: &str, reset: bool| {
        f.tick();
        f.receive(
            &json!({"type":"preview","path":"/srv/file.log","mode":"live",
            "token":token,"text":text,"reset":reset}),
        );
    };
    page(&mut f, "RN] new", false);
    page(&mut f, "!\n", false);
    assert_eq!(exported(&mut f), "[WARN] old\n[WARN] new!");
    page(&mut f, &"debug\n".repeat(1999), false);
    assert_eq!(exported(&mut f), "[WARN] new!");
    page(&mut f, &"warn: match\n".repeat(2100), false);
    assert_eq!(exported(&mut f).lines().count(), 2000);
    page(&mut f, "INFO fresh\n", true);
    assert!(f.export_preview().is_none());
    page(&mut f, "WARN fresh\n", false);
    assert_eq!(exported(&mut f), "WARN fresh");
}

#[test]
fn docker_stream_keeps_local_log_filters_after_restart() {
    let mut f = files();
    let request = json!({"op":"componentStream","tool":"docker","action":"logs",
        "name":"app","target":"a".repeat(64),"lines":200});
    let started = f.preview_stream(request);
    f.update(Msg::LogQuery("disk".into()));
    f.update(Msg::LogLevel(log::Level::Error));
    for restart in [false, true] {
        let start = if restart {
            f.update(Msg::StreamLines(500))
        } else {
            started.clone()
        };
        let id = &start[0]["streamId"];
        let out = f.receive(&json!({"type":"streamData","streamId":id,
            "text":"WARN disk\nERROR disk\nERROR other\n","done":false}));
        assert!(out.iter().any(|cmd| cmd["op"] == "streamAck"));
        assert_eq!(exported(&mut f), "ERROR disk");
    }
}

#[test]
fn export_threshold_counts_displayed_unicode_including_newlines() {
    let exact = format!("\x1b[32m{}\x1b[0m\n🙂", "中".repeat(9998));
    let (mut f, _) = open_preview("head", &exact, 0, false);
    let text = exported(&mut f);
    assert_eq!(text.chars().count(), 10_000);
    assert!(export::Snapshot::fits_clipboard(&text));
    assert!(!export::Snapshot::fits_clipboard(&format!("{text}界")));
    let (empty, _) = open_preview("tail", "", 0, false);
    assert!(empty.export_preview().is_none());
}

#[test]
fn preview_export_is_local_single_flight_and_cancel_is_silent() {
    use crate::native::{App, Msg as AppMsg, Session};
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new(tx);
    let profile =
        serde_json::from_value(json!({"host":"example.org","port":22,"user":"admin"})).unwrap();
    let mut session = Session::new(profile, &app.init);
    let (mut preview, _) = open_preview("head", &"a".repeat(10_001), 0, false);
    let out = preview.update(Msg::Export);
    session.files = preview;
    app.sessions.insert(app.active, session);
    // Leave the native task unpolled and simulate the picker's cancellation.
    app.dispatch(app.active, out.clone());
    app.dispatch(app.active, out);
    assert_eq!(app.tasks.len(), 1);
    assert!(app.exporting && rx.try_recv().is_err());
    app.tasks.clear();
    let _ = app.update(AppMsg::PreviewExported(None));
    assert!(!app.exporting && app.toast.is_none());
}

#[test]
fn export_names_describe_retained_lines_and_preserve_the_snapshot() {
    let rows = "content\n".repeat(2003);
    for (mode, suffix) in [
        ("head", "第4-2003行"),
        ("tail", "倒数第4-2003行"),
        ("live", "已加载第4-2003行"),
    ] {
        let (mut f, token) = open_preview(mode, &rows, 0, false);
        let snapshot = f.export_preview().unwrap();
        assert_eq!(snapshot.name, format!("file-{suffix}.log"));
        if mode == "live" {
            f.tick();
            f.receive(
                &json!({"type":"preview","path":"/srv/file.log","mode":"live",
                "token":token,"reset":true,"text":"new\n"}),
            );
            assert_eq!(f.export_preview().unwrap().name, "file-已加载第1-1行.log");
        }
        assert_eq!(snapshot.text().lines().count(), 2000);
    }
}

#[test]
fn streamed_logs_reuse_the_live_reader_without_file_io() {
    let mut f = files();
    let request = json!({"op":"componentStream","tool":"docker","action":"logs",
        "name":"app","target":"a".repeat(64),"lines":200});
    let started = f.preview_stream(request.clone());
    assert_eq!(started[0]["op"], "componentStream");
    let id = started[0]["streamId"].as_u64().unwrap();
    assert!(matches!(&f.dialog, Some(Dialog::Preview(p)) if p.path == "Docker · app" && p.pending));
    assert!(f.overlay().is_some() && !f.checking_preview() && !f.following());
    assert!(f.tick().is_empty());
    for msg in [
        Msg::Preview("head"),
        Msg::Preview("tail"),
        Msg::EditSegment,
        Msg::EditExternal,
        Msg::Save,
        Msg::StreamLines(0),
        Msg::Navigate("/".into()),
    ] {
        assert!(f.update(msg).is_empty());
    }
    let chunk = |text: &str| json!({"type":"streamData","streamId":id,"text":text,"done":false});
    assert!(
        f.receive(&chunk(""))
            .iter()
            .any(|cmd| cmd["op"] == "streamAck")
    );
    assert!(matches!(&f.dialog, Some(Dialog::Preview(p)) if !p.pending && p.rows.is_empty()));
    f.receive(&chunk("ab"));
    f.receive(&chunk("c\r\n\x1b[32mgreen\x1b[0m\n"));
    assert_eq!(exported(&mut f), "abc\ngreen");
    assert_eq!(
        f.export_preview().unwrap().name,
        "Docker · app-已加载第1-2行.log"
    );
    f.receive(&chunk(&"row\n".repeat(2100)));
    assert!(matches!(&f.dialog, Some(Dialog::Preview(p)) if p.rows.len()==2000 && p.offset > 0.));
    f.update(Msg::PreviewScroll {
        x: 0.,
        y: 500.,
        rest: 300.,
        width: 0.,
    });
    f.receive(&chunk("new\n"));
    assert!(matches!(&f.dialog, Some(Dialog::Preview(p)) if !p.follow && p.offset < 500.));
    assert_eq!(f.update(Msg::Follow)[0]["op"], "fileScroll");
    assert_eq!(
        f.update(Msg::More),
        [json!({"op":"stopStream","streamId":id})]
    );
    assert!(f.pause_stream().is_empty());
    let paused = exported(&mut f);
    assert_eq!(
        f.receive(&chunk("late")),
        [json!({"op":"stopStream","streamId":id})]
    );
    assert_eq!(exported(&mut f), paused);
    let mut current = id;
    for msg in [Msg::More, Msg::Preview("live"), Msg::StreamLines(500)] {
        let next = f.update(msg);
        assert_eq!(next[0]["op"], "componentStream");
        assert_eq!(next[0]["target"], request["target"]);
        assert!(next[0]["streamId"].as_u64().unwrap() > current);
        current = next[0]["streamId"].as_u64().unwrap();
    }
    assert!(
        matches!(&f.dialog, Some(Dialog::Preview(p)) if p.stream.as_ref().unwrap()["lines"]==500)
    );
    assert_eq!(
        f.receive(&chunk("stale")),
        [json!({"op":"stopStream","streamId":id})]
    );
    f.receive(&json!({"type":"streamData","streamId":current,"text":"latest","done":false}));
    assert_eq!(exported(&mut f), "latest");
    assert!(f.tick().is_empty());
    let stop = f.key(keyboard::Event::KeyPressed {
        key: Key::Named(Named::Escape),
        modified_key: Key::Named(Named::Escape),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: Modifiers::default(),
        text: None,
        repeat: false,
    });
    assert_eq!(stop, [json!({"op":"stopStream","streamId":current})]);
    assert!(!f.overlay_open());
}

#[test]
fn dense_live_bursts_keep_only_visible_history_and_join_partial_lines() {
    for ending in ["", "\n"] {
        let mut p = Preview::new("/logs".into(), 1, "live");
        p.append(&json!({"text":"unfinished"}));
        p.follow = false;
        p.offset = 400.;
        let burst = format!(
            "{}first\n{}last{ending}",
            "\n".repeat(32_000),
            "中\n".repeat(1998)
        );
        p.append(&json!({"text":burst}));
        assert_eq!(p.rows.len(), 2000);
        assert_eq!(p.dropped_rows, 32_000);
        assert!(p.rows.capacity() < 32_000);
        assert_eq!(p.rows.front().map(String::as_str), Some("first"));
        assert_eq!(p.rows.back().map(String::as_str), Some("last"));
        assert_eq!(p.offset, 0.);
        p.append(&json!({"text":"!\n"}));
        let last = if ending.is_empty() { "last!" } else { "!" };
        assert_eq!(p.rows.back().map(String::as_str), Some(last));
    }
}

#[test]
fn docker_log_controls_are_decoded_after_joining_frames() {
    let mut f = files();
    let request = json!({"op":"componentStream","tool":"docker","action":"logs","name":"api"});
    let id = f.preview_stream(request)[0]["streamId"].clone();
    let frame = |s: &str| json!({"type":"streamData","streamId":id,"text":s,"done":false});
    for part in [
        "\x1b",
        "[3",
        "2m启动",
        "\x1b[0",
        "m\t",
        "\x1b]52;c;dGVzdA==",
    ] {
        f.receive(&frame(part));
    }
    assert_eq!(exported(&mut f), "启动\t");
    f.receive(&frame("\x07ok\u{202e}!\nplain\x00line\n"));
    assert_eq!(exported(&mut f), "启动\tok !\nplain line");
    let Some(Dialog::Preview(p)) = &f.dialog else {
        panic!("missing live preview");
    };
    assert_eq!(dialogs::displayed_line(&p.rows[0]), "启动\tok !");
    assert_eq!(dialogs::displayed_line(&p.rows[1]), "plain line");
}

#[test]
fn stream_errors_stop_delivery_and_refresh_can_retry() {
    let mut f = files();
    let request = json!({"op":"componentStream","tool":"docker","action":"logs","name":"api"});
    let first = f.preview_stream(request);
    assert_eq!(first[0]["lines"], 200);
    let id = &first[0]["streamId"];
    f.receive(
        &json!({"type":"streamData","streamId":id,"text":"last","done":true,"error":"failed"}),
    );
    f.receive(&json!({"type":"streamData","streamId":id,"text":"late"}));
    assert_eq!(f.error, "failed");
    assert_eq!(exported(&mut f), "last");
    let next = f.update(Msg::Preview("live"));
    assert!(f.error.is_empty());
    assert_eq!(
        f.pause_stream(),
        [json!({"op":"stopStream","streamId":next[0]["streamId"]})]
    );
    let resumed = f.update(Msg::More);
    assert_eq!(
        f.update(Msg::Cancel),
        [json!({"op":"stopStream","streamId":resumed[0]["streamId"]})]
    );
    assert!(!f.overlay_open());
}

#[test]
fn wheel_continues_at_the_boundary_only_and_waits_for_the_reply() {
    let raw = "x\n".repeat(20);
    let (mut f, token) = open_preview("head", &raw, 0, true);
    assert!(f.update(Msg::PreviewWheel(-1.)).is_empty());
    let out = f.update(Msg::PreviewScroll {
        x: 0.,
        y: 63.,
        rest: 0.,
        width: 0.,
    });
    assert_eq!(out[0]["start"], false);
    assert!(f.update(Msg::PreviewWheel(-1.)).is_empty());
    f.receive(
        &json!({"type":"preview","path":"/srv/file.log","mode":"head","token":token,
        "text":raw,"offset":40,"editable":true,"more":true}),
    );
    assert!(f.update(Msg::PreviewWheel(-1.)).is_empty());
    let (mut short, _) = open_preview("head", "short\n", 0, true);
    assert!(short.update(Msg::PreviewWheel(1.)).is_empty());
    assert_eq!(short.update(Msg::PreviewWheel(-1.))[0]["op"], "preview");
    let (mut tail, _) = open_preview("tail", "last\n", 50, true);
    assert!(tail.update(Msg::PreviewWheel(-1.)).is_empty());
    assert_eq!(tail.update(Msg::PreviewWheel(1.))[0]["op"], "preview");
    let (mut end, _) = open_preview("head", "done\n", 0, false);
    assert!(end.update(Msg::PreviewWheel(-1.)).is_empty());
}

#[test]
fn only_log_files_color_levels_after_removing_ansi() {
    use iced::{Size, advanced::renderer::Style, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};
    use iced_tiny_skia::graphics::Text;

    let mut r = iced::Renderer::new(crate::native::ui_font(), iced::Pixels(14.));
    let raw = "\x1b[32m[ERROR]\x1b[0m 连接失败\n[WARN] retry\nplain\n";
    for (mode, path, stream, colored) in [
        ("head", "/srv/api.log", false, true),
        ("tail", "/srv/API.LOG", false, true),
        ("live", "/srv/api.log", false, true),
        ("live", "Docker · api.log", true, false),
        ("head", "/srv/api.log.1", false, false),
        ("live", "/srv/api.log/config.txt", false, false),
    ] {
        let (mut f, _) = open_preview(mode, raw, 0, false);
        let Some(Dialog::Preview(p)) = &mut f.dialog else {
            unreachable!()
        };
        p.path = path.into();
        p.stream = stream.then(|| json!({"lines":200}));
        let mut ui = UserInterface::build(
            f.overlay().unwrap(),
            Size::new(900., 598.),
            Cache::new(),
            &mut r,
        );
        ui.draw(
            &mut r,
            &iced::Theme::Light,
            &Style::default(),
            mouse::Cursor::Unavailable,
        );
        let mut color_of = |line: &str| {
            r.layers()
                .iter()
                .flat_map(|l| &l.text)
                .flat_map(|g| g.as_slice())
                .find_map(|item| {
                    let Text::Paragraph {
                        paragraph, color, ..
                    } = item
                    else {
                        return None;
                    };
                    (paragraph.upgrade()?.buffer().lines[0].text() == line).then_some(*color)
                })
                .expect("visible log row")
        };
        for line in ["[ERROR] 连接失败", "[WARN] retry"] {
            let expected = if colored {
                log::line_color(line).unwrap()
            } else {
                color_of("plain")
            };
            assert_eq!(color_of(line), expected, "{path}");
        }
        drop(ui);
        assert_eq!(exported(&mut f), "[ERROR] 连接失败\n[WARN] retry\nplain");
    }
}

#[test]
fn visible_log_rows_refresh_on_scroll_partial_append_and_rotation() {
    use iced::{Size, advanced::renderer::Style, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};
    use iced_tiny_skia::graphics::Text;

    let visible = |f: &Files, expected: &str| {
        let mut renderer = iced::Renderer::new(crate::native::ui_font(), iced::Pixels(14.));
        let mut ui = UserInterface::build(
            f.overlay().unwrap(),
            Size::new(900., 598.),
            Cache::new(),
            &mut renderer,
        );
        ui.draw(
            &mut renderer,
            &iced::Theme::Light,
            &Style::default(),
            mouse::Cursor::Unavailable,
        );
        let color = renderer
            .layers()
            .iter()
            .flat_map(|l| &l.text)
            .flat_map(|g| g.as_slice())
            .find_map(|item| {
                let Text::Paragraph {
                    paragraph, color, ..
                } = item
                else {
                    return None;
                };
                (paragraph.upgrade()?.buffer().lines[0].text() == expected).then_some(*color)
            });
        assert_eq!(color, log::line_color(expected), "{expected}");
    };
    let (mut f, token) = open_preview("live", "\x1b[32m[INFO] old\x1b[0m\n\x1b[31m[ER", 0, false);
    visible(&f, "[INFO] old");
    let page = |text: &str, reset| {
        json!({"type":"preview","path":"/srv/file.log",
        "mode":"live","token":token,"text":text,"reset":reset})
    };
    f.tick();
    f.receive(&page("ROR] new\x1b[0m\n", false));
    visible(&f, "[ERROR] new");
    f.tick();
    f.receive(&page(&"\x1b[32m[INFO] batch\n".repeat(80), false));
    drop(f.overlay());
    f.update(Msg::PreviewScroll {
        x: 0.,
        y: 0.,
        rest: 1000.,
        width: 600.,
    });
    visible(&f, "[INFO] old");
    f.tick();
    f.receive(&page("\x1b[33m[WARN] rotated\n", true));
    visible(&f, "[WARN] rotated");
}

#[test]
fn live_append_preserves_horizontal_scroll_even_when_long_rows_leave_the_view() {
    use iced::{
        Event, Size,
        advanced::{
            clipboard,
            widget::operation::scrollable::{AbsoluteOffset, scroll_to},
        },
        futures::{FutureExt, StreamExt},
        mouse, window,
    };
    use iced_runtime::{
        Action, task,
        user_interface::{Cache, UserInterface},
    };

    let (mut f, token) = open_preview("live", &format!("{}\n", "wide ".repeat(100)), 0, false);
    let mut app = crate::native::App::new(std::sync::mpsc::channel().0);
    let mut renderer = iced::Renderer::new(crate::native::ui_font(), iced::Pixels(14.));
    let mut cache = Cache::new();
    for batch in [
        "",
        &"short\n".repeat(60),
        &"even wider ".repeat(100),
        "rotated\n",
    ] {
        if !batch.is_empty() {
            f.tick();
            let effects = f.receive(&json!({
                "type":"preview","path":"/srv/file.log","mode":"live","token":token,"text":batch,
                "reset":batch == "rotated\n"
            }));
            app.dispatch(app.active, effects);
        }
        let mut ui = UserInterface::build(
            f.overlay().unwrap(),
            Size::new(900., 598.),
            cache,
            &mut renderer,
        );
        if batch.is_empty() {
            ui.operate(
                &renderer,
                &mut scroll_to(
                    PREVIEW.into(),
                    AbsoluteOffset {
                        x: Some(350.),
                        y: None,
                    },
                ),
            );
        } else {
            let mut effects = task::into_stream(app.tasks.pop().unwrap()).unwrap();
            let Some(Some(Action::Widget(mut op))) = effects.next().now_or_never() else {
                panic!("missing follow scroll");
            };
            ui.operate(&renderer, op.as_mut());
        }
        let mut messages = vec![];
        let _ = ui.update(
            &[Event::Window(
                window::Event::RedrawRequested(Instant::now()),
            )],
            mouse::Cursor::Unavailable,
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        cache = ui.into_cache();
        let scroll = messages
            .into_iter()
            .find(|m| matches!(m, Msg::PreviewScroll { .. }))
            .unwrap();
        assert!(
            matches!(
                scroll,
                Msg::PreviewScroll {
                    x: 350.,
                    rest: 0.,
                    ..
                }
            ),
            "{scroll:?}"
        );
        f.update(scroll);
    }
    let refresh = f.update(Msg::Preview("live"));
    assert_eq!(refresh[1]["verticalOnly"], true);
    assert!(matches!(&f.dialog, Some(Dialog::Preview(p)) if p.min_width > 900.));
    f.dismiss();
    let open = f.preview_log("/srv/other.log".into());
    assert_ne!(open[1]["verticalOnly"], true);
    assert!(matches!(&f.dialog, Some(Dialog::Preview(p)) if p.min_width == 0.));
}

#[test]
fn live_preview_keeps_the_final_line_clear_of_both_scrollbars() {
    use iced::advanced::widget::operation::scrollable::{RelativeOffset, snap_to};
    use iced::{Rectangle, Size, advanced::renderer::Style, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};
    use iced_tiny_skia::graphics::Text;

    let last = format!("{}END", "日志 gy ".repeat(60));
    let (f, _) = open_preview(
        "live",
        &format!("{}{last}\n", "line\n".repeat(253)),
        0,
        false,
    );
    let mut r = iced::Renderer::new(crate::native::ui_font(), iced::Pixels(14.));
    let mut ui = UserInterface::build(
        f.overlay().unwrap(),
        Size::new(876., 574.),
        Cache::new(),
        &mut r,
    );
    ui.operate(
        &r,
        &mut snap_to(
            PREVIEW.into(),
            RelativeOffset {
                x: Some(1.),
                y: Some(1.),
            },
        ),
    );
    ui.draw(
        &mut r,
        &iced::Theme::Light,
        &Style::default(),
        mouse::Cursor::Unavailable,
    );

    for layer in r.layers() {
        for item in layer.text.iter().flat_map(|g| g.as_slice()) {
            let Text::Paragraph {
                paragraph,
                position,
                transformation,
                clip_bounds,
                ..
            } = item
            else {
                continue;
            };
            if paragraph.upgrade().unwrap().buffer().lines[0].text() != last {
                continue;
            }
            let row = Rectangle::new(*position, paragraph.min_bounds) * *transformation;
            let visible = *clip_bounds * *transformation;
            // Scroll offsets round to logical pixels, while text widths can be fractional.
            assert!((row.y + row.height - visible.y - visible.height).abs() < 1.);
            assert!((row.x + row.width - visible.x - visible.width).abs() < 1.);
            assert!(visible.y + visible.height <= layer.bounds.y + layer.bounds.height - 9.);
            assert!(visible.x + visible.width <= layer.bounds.x + layer.bounds.width - 9.);
            return;
        }
    }
    panic!("last log line was not rendered");
}

#[test]
fn preview_native_wheel_requests_one_page_even_without_a_scrollbar() {
    use iced::{
        Event, Size,
        advanced::{clipboard, renderer::Style},
        mouse, window,
    };
    use iced_runtime::user_interface::{Cache, UserInterface};
    let mut renderer = iced::Renderer::new(crate::native::ui_font(), iced::Pixels(14.));
    let cursor = mouse::Cursor::Available(Point::new(140., 160.));
    for (mode, count, y) in [
        ("head", 3, -1.),
        ("head", 10, -1.),
        ("tail", 3, 1.),
        ("tail", 10, 1.),
    ] {
        let wheel = Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0., y },
        });
        let raw = (1..=count)
            .map(|i| format!("item {i}\n"))
            .collect::<String>();
        let (mut f, _) = open_preview(mode, &raw, 0, true);
        let mut ui = UserInterface::build(
            f.overlay().unwrap(),
            Size::new(900., 598.),
            Cache::new(),
            &mut renderer,
        );
        let mut messages = vec![];
        let _ = ui.update(
            &[
                Event::Window(window::Event::RedrawRequested(Instant::now())),
                wheel.clone(),
                wheel.clone(),
            ],
            cursor,
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        ui.draw(
            &mut renderer,
            &iced::Theme::Light,
            &Style::default(),
            cursor,
        );
        drop(ui);
        let requests = messages
            .into_iter()
            .flat_map(|m| f.update(m))
            .filter(|v| v["op"] == "preview")
            .count();
        assert_eq!(requests, 1, "{mode} wheel at {count} lines");
    }
}

#[test]
fn segment_comparison_is_read_only_and_preserves_the_exact_patch() {
    let raw = "\u{feff}a\r\nb\r\n";
    let (mut f, token) = open_preview("head", raw, 0, false);
    f.update(Msg::EditSegment);
    let insert = || Msg::Edit(text_editor::Action::Edit(text_editor::Edit::Insert('新')));
    f.update(insert());
    assert!(f.update(Msg::Compare).is_empty());
    assert!(f.overlay().is_some());
    assert!(
        f.dialog
            .as_ref()
            .unwrap()
            .editor()
            .unwrap()
            .comparison
            .is_some()
    );
    f.update(insert());
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], "新a\r\nb\r\n");
    assert_eq!(f.update(Msg::Compare)[0]["op"], "fileFocus");
    assert!(
        f.dialog
            .as_ref()
            .unwrap()
            .editor()
            .unwrap()
            .comparison
            .is_none()
    );
    f.update(Msg::Compare);
    assert_eq!(
        f.update(Msg::Save),
        [json!({"op":"saveSegment","path":"/srv/file.log",
        "token":token,"offset":0,"original":raw,"text":"新a\r\nb\r\n","progress":true})]
    );
}

#[test]
fn file_comparison_resets_on_confirmed_save_and_keeps_failed_drafts() {
    let mut f = files();
    f.select("file.log", false, false);
    let id = f.update(Msg::Action("open"))[0]["openId"].clone();
    f.receive(
        &json!({"type":"editor","path":"/srv/file.log","openId":id,"token":"one","text":"a"}),
    );
    f.update(Msg::Edit(text_editor::Action::Edit(
        text_editor::Edit::Insert('x'),
    )));
    assert!(f.update(Msg::Compare).is_empty());
    assert_eq!(f.update(Msg::Save)[0]["text"], "xa");
    f.receive(&json!({"type":"fileError","op":"save","path":"/srv/file.log","token":"one","text":"failed"}));
    assert!(
        f.dialog
            .as_ref()
            .unwrap()
            .editor()
            .unwrap()
            .comparison
            .is_some()
    );
    assert_eq!(f.update(Msg::Save)[0]["token"], "one");
    f.receive(&json!({"type":"saved","path":"/srv/file.log","token":"two"}));
    let ed = f.dialog.as_ref().unwrap().editor().unwrap();
    assert!(ed.comparison.is_none() && !ed.changed);
    assert_eq!(ed.token, "two");
}

#[test]
fn edit_selection_keeps_utf8_offsets_crlf_and_hidden_lines_out_of_the_patch() {
    let prefix = "\u{feff}甲\r\n乙\r\n";
    let middle = "可见\r\n".repeat(17);
    let raw = format!("{prefix}{middle}不可见\n");
    let (mut f, token) = open_preview("head", &raw, 0, false);
    f.update(Msg::PreviewScroll {
        x: 0.,
        y: 42.,
        rest: 33.,
        width: 0.,
    });
    assert_eq!(f.update(Msg::EditSegment)[0]["op"], "fileFocus");
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], middle);
    f.update(Msg::Edit(text_editor::Action::Edit(
        text_editor::Edit::Insert('新'),
    )));
    assert!(f.dirty());
    assert!(f.update(Msg::Preview("tail")).is_empty());
    assert_eq!(f.update(Msg::EditExternal)[0]["op"], "toast");
    let out = f.update(Msg::Save);
    assert_eq!(
        out[0],
        json!({"op":"saveSegment","path":"/srv/file.log","token":token,"progress":true,
        "offset":prefix.len(),"original":middle,"text":format!("新{middle}")})
    );
    assert!(f.saving());
    f.receive(&json!({"type":"segmentProgress","path":"/srv/file.log","token":token,"phase":"committing"}));
    assert!(f.update(Msg::CancelSegment).is_empty());
    f.dismiss();
    f.update(Msg::Discard);
    assert!(f.saving());
    f.receive(&json!({"type":"segmentSaved","token":token+1,"path":"/srv/file.log"}));
    assert!(f.saving());
    let next = f.receive(&json!({"type":"segmentSaved","path":"/srv/file.log","token":token}));
    assert_eq!(next[0]["op"], "preview");
    assert_eq!(next[0]["start"], true);
    assert_ne!(next[0]["token"], token);
    assert!(!f.dirty());
}

#[test]
fn preview_draft_survives_conflicts_and_reverse_pages_keep_original_boundaries() {
    let (mut f, token) = open_preview("tail", "后\r\n", 8, true);
    assert_eq!(f.update(Msg::More)[0]["op"], "preview");
    f.receive(
        &json!({"type":"preview","path":"/srv/file.log","mode":"tail","token":token,
        "offset":0,"text":"\u{feff}首\r\n","editable":true,"more":false}),
    );
    f.update(Msg::EditSegment);
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], "首\r\n后\r\n");
    f.update(Msg::Edit(text_editor::Action::Edit(
        text_editor::Edit::Insert('新'),
    )));
    let out = f.update(Msg::Save);
    assert_eq!(out[0]["offset"], 0);
    assert_eq!(out[0]["original"], "\u{feff}首\r\n后\r\n");
    assert_eq!(out[0]["text"], "新首\r\n后\r\n");
    f.receive(
        &json!({"type":"fileError","op":"saveSegment","path":"/srv/file.log","token":token,
        "text":"version conflict","unconfirmed":true}),
    );
    assert!(f.dirty() && !f.saving());
    assert!(f.update(Msg::Save).is_empty());
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], out[0]["text"]);
    f.update(Msg::Cancel);
    assert!(f.dirty());
    f.update(Msg::Discard);
    assert!(f.overlay_open() && !f.dirty());
}

#[test]
fn external_sync_requires_confirmation_and_stays_open_while_saving() {
    let (mut f, token) = open_preview("head", "abc", 0, false);
    f.update(Msg::EditSegment);
    assert_eq!(f.update(Msg::EditExternal)[0]["op"], "externalEdit");
    assert!(f.dirty() && f.external_editing());
    assert!(f.update(Msg::EditSegment).is_empty());
    assert!(f.update(Msg::Preview("live")).is_empty());
    let state = |name: &str| json!({"type":"externalEdit","token":token,"path":"/srv/file.log","status":name});
    f.receive(&state("watching"));
    f.update(Msg::Cancel);
    assert!(matches!(&f.dialog, Some(Dialog::Preview(p)) if p.confirm_close));
    f.update(Msg::KeepExternal);
    f.receive(&state("saving"));
    f.dismiss();
    assert!(f.saving() && f.update(Msg::StopExternal).is_empty());
    f.receive(&state("saved"));
    f.dismiss();
    assert_eq!(f.update(Msg::StopExternal)[0]["op"], "externalStop");
    assert!(f.saving());
    f.receive(&state("stopped"));
    assert!(!f.overlay_open() && !f.dirty());
}

#[test]
fn external_disconnect_reports_the_recovery_path_and_does_not_drop_pending_edits() {
    let (mut f, token) = open_preview("live", "abc", 0, false);
    f.update(Msg::EditExternal);
    assert!(!f.following() && f.tick().is_empty());
    f.receive(
        &json!({"type":"externalEdit","path":"/srv/file.log","token":token,
        "status":"watching","localPath":"/user/tmp/file.log"}),
    );
    f.receive(&json!({"type":"closed"}));
    assert!(f.error.contains("/user/tmp/file.log"));
    assert!(!f.external_editing());
}

#[test]
fn log_preview_strips_ansi_but_preserves_raw_bytes_and_rejects_binary() {
    let raw = "\x1b[1;34m中文\x1b[0m\tok\n";
    let (mut f, _) = open_preview("head", raw, 0, false);
    assert_eq!(exported(&mut f), "中文\tok");
    assert!(matches!(&f.dialog, Some(Dialog::Preview(p)) if p.rows.front().unwrap() == raw));
    assert!(f.update(Msg::EditSegment).is_empty());
    f.dismiss();
    let task = f.preview_log("/srv/file.log".into());
    assert_eq!(task[0]["mode"], "live");
    assert!(f.checking_preview() && f.overlay().is_none());
    let mut err = json!({"type":"fileError","op":"preview","token":0,
        "path":"/srv/file.log","binary":true,"text":"binary file"});
    assert!(f.receive(&err).is_empty() && f.overlay_open());
    err["token"] = task[0]["token"].clone();
    assert_eq!(
        f.receive(&err)[0],
        json!({"op":"toast","text":"binary file"})
    );
    assert!(!f.overlay_open() && f.tick().is_empty());
}

#[test]
fn changing_file_type_labels_preserves_selection_and_remote_paths() {
    use crate::i18n::Language;

    let mut f = files();
    f.select("第二个.txt", false, false);
    Language::English.activate();
    let labels = || {
        f.list
            .iter()
            .map(|entry| entry.kind().label())
            .collect::<Vec<_>>()
    };
    assert_eq!(labels(), ["Text file", "Folder", "Text file"]);
    assert_eq!(f.selected_paths().unwrap(), ["/srv/第二个.txt"]);
    Language::Chinese.activate();
    assert_eq!(labels(), ["文本文件", "文件夹", "文本文件"]);
    assert_eq!(f.selected_paths().unwrap(), ["/srv/第二个.txt"]);
}

#[test]
fn address_editor_keeps_the_original_path_until_navigation_succeeds() {
    let mut f = files();
    let focus = f.update(Msg::EditPath);
    assert!(f.editing_path && focus[0]["widget"] == ADDRESS);
    f.update(Msg::Address("/etc/nginx".into()));
    assert_eq!(f.update(Msg::Go)[0]["path"], "/etc/nginx");
    assert_eq!(f.path(), "/srv");
    assert!(f.cancel_path());
    assert_eq!(f.address, "/srv");
    f.update(Msg::EditPath);
    f.receive(&json!({"type":"files","path":"/etc/nginx","entries":[]}));
    assert!(!f.editing_path);
    assert_eq!(f.path(), "/etc/nginx");
}

#[test]
fn browser_holds_first_page_then_sorts_all_and_prunes_hidden_selection() {
    let mut f = Files::default();
    let init = f.receive(&json!({"type":"fileBatch","path":"/srv","first":true,
        "entries":[{"name":"a.log","size":42},{"name":"empty","dir":true}]}));
    assert!(
        init.iter()
            .any(|cmd| cmd["op"] == "tree" && cmd["path"] == "/")
    );
    assert_eq!(f.order.len(), 2);
    f.receive(&json!({"type":"fileBatch","path":"/srv","first":false,
        "entries":[{"name":"中.log","size":99}]}));
    assert_eq!(f.order.len(), 2);
    f.receive(&json!({"type":"files","path":"/srv","first":false,
        "entries":[{"name":"deep","dir":true}]}));
    assert_eq!(f.order.len(), 4);
    f.update(Msg::Sort(1));
    assert!(f.list[f.order[0]].dir);
    assert_eq!(f.list[f.order[2]].name, "中.log");
    f.select("deep", false, false);
    f.select("中.log", true, false);
    f.update(Msg::Filter("log".into()));
    assert_eq!(f.selected_paths().unwrap(), ["/srv/中.log"]);
    let download = f.update(Msg::Action("download"));
    assert_eq!(download[0]["paths"], json!(["/srv/中.log"]));
    assert!(!f.tree.iter().any(|n| n.path == "/srv/deep"));
}

#[test]
fn cross_pane_move_needs_confirmation_and_stops_on_unknown_result() {
    let mut f = files();
    f.select("file.log", false, false);
    f.select("第二个.txt", true, false);
    let source = f.chosen().unwrap();
    let dest = Target::folder("/srv/目标".into());
    f.update(Msg::Press(source.clone()));
    assert!(f.update(Msg::Release(dest.clone())).is_empty());
    assert!(f.overlay_open() && !f.moving());
    f.dismiss();
    assert!(f.update(Msg::ConfirmMove).is_empty());
    f.update(Msg::Press(source));
    f.update(Msg::Release(dest.clone()));
    let out = f.update(Msg::ConfirmMove);
    assert!(f.moving());
    assert_eq!(out.len(), 1);
    assert_eq!(
        out[0],
        json!({"op":"move","path":"/srv/file.log","target":dest.path})
    );
    assert!(f.update(Msg::ConfirmMove).is_empty());
    let out = f.receive(
        &json!({"type":"fileError","op":"move","path":"/srv/file.log",
        "text":"移动结果未知","unconfirmed":true}),
    );
    assert!(!f.moving());
    assert!(
        out.iter()
            .any(|cmd| cmd["op"] == "list" && cmd["path"] == "/srv")
    );
    assert!(out.iter().all(|cmd| cmd["op"] != "move"));
    f.update(Msg::Press(dest));
    let out = f.update(Msg::Release(Target::folder("/srv/目标/x".to_owned())));
    assert_eq!(out[0]["op"], "toast");
    assert!(!f.overlay_open());
}

#[test]
fn renaming_ancestor_keeps_current_directory_and_history_valid() {
    let mut f = files();
    f.receive(&json!({"type":"files","path":"/srv/project","entries":[]}));
    f.update(Msg::Context(Target::folder("/srv".to_owned())));
    f.update(Msg::Action("rename"));
    f.update(Msg::EditName("../escape".into()));
    assert_eq!(f.update(Msg::ApplyName)[0]["op"], "toast");
    f.update(Msg::EditName("home".into()));
    assert_eq!(
        f.update(Msg::ApplyName)[0],
        json!({"op":"rename","path":"/srv","name":"home"})
    );
    let effects = f.receive(&json!({"type":"renamed","path":"/srv","destination":"/home"}));
    assert_eq!(f.path(), "/home/project");
    assert_eq!(f.history[0], "/home");
    assert!(
        effects
            .iter()
            .any(|cmd| cmd["op"] == "list" && cmd["path"] == "/home/project")
    );
}

fn slow_name_click(f: &mut Files, item: &Target) -> Instant {
    f.update(Msg::PressName(item.clone()));
    assert!(f.update(Msg::Release(item.clone())).is_empty());
    f.click.as_mut().unwrap().released = Instant::now() - Duration::from_secs(1);
    f.update(Msg::PressName(item.clone()));
    assert!(f.update(Msg::Release(item.clone())).is_empty());
    assert!(f.rename.is_none());
    f.rename_deadline().unwrap()
}

#[test]
fn double_click_opens_files_and_folders_even_after_slow_selection() {
    for (index, op) in [(0, "open"), (1, "list")] {
        let mut f = files();
        let item = f.list[index].target(f.path());
        let deadline = slow_name_click(&mut f, &item);
        f.update(Msg::PressName(item.clone()));
        // The button can still be held down when the old timer fires.
        assert!(f.rename_after(deadline).is_empty());
        let out = f.update(Msg::Release(item.clone()));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["op"], op);
        assert_eq!(out[0]["path"], item.path);
        assert!(f.rename.is_none() && f.rename_deadline().is_none());
    }
}

#[test]
fn slow_name_click_renames_only_after_the_double_click_window() {
    let mut f = files();
    let item = f.list[0].target(f.path());
    let deadline = slow_name_click(&mut f, &item);
    assert!(f.rename_after(deadline - Duration::from_secs(1)).is_empty());
    assert_eq!(f.rename_after(deadline), [focus(NAME)]);
    assert_eq!(f.rename.as_ref().unwrap().1, "file.log");
    assert!(f.rename_after(deadline).is_empty());
    f.update(Msg::EditName("new.log".into()));
    assert_eq!(
        f.update(Msg::ApplyName),
        [json!({"op":"rename","path":"/srv/file.log","name":"new.log"})]
    );
}

#[test]
fn slow_row_click_never_renames_but_still_starts_a_double_click() {
    let mut f = files();
    let item = f.list[0].target(f.path());
    f.update(Msg::PressName(item.clone()));
    f.update(Msg::Release(item.clone()));
    f.click.as_mut().unwrap().released = Instant::now() - Duration::from_secs(1);
    f.update(Msg::Press(item.clone()));
    assert!(f.update(Msg::Release(item.clone())).is_empty());
    assert!(f.rename_deadline().is_none() && f.rename.is_none());
    f.update(Msg::Press(item.clone()));
    assert_eq!(f.update(Msg::Release(item))[0]["op"], "open");
}

#[test]
fn deferred_rename_is_cancelled_by_other_actions_and_cannot_steal_focus() {
    for msg in [
        Msg::Reset,
        Msg::Cancel,
        Msg::EditPath,
        Msg::Scroll(20., 100.),
        Msg::Action("refresh"),
        Msg::Navigate("/srv/目标".into()),
    ] {
        let mut f = files();
        let item = f.list[0].target(f.path());
        let deadline = slow_name_click(&mut f, &item);
        f.update(msg);
        assert!(f.rename_after(deadline).is_empty() && f.rename.is_none());
    }
    let mut f = files();
    let item = f.list[0].target(f.path());
    let other = f.list[2].target(f.path());
    let deadline = slow_name_click(&mut f, &item);
    f.update(Msg::PressName(other.clone()));
    f.update(Msg::Release(other));
    assert!(f.rename_after(deadline).is_empty());
    assert_eq!(f.current, "第二个.txt");
    assert_eq!(f.update(Msg::Action("rename")), [focus(NAME)]);
}

#[test]
fn double_click_can_turn_into_a_drag_without_opening_or_renaming() {
    let mut f = files();
    let item = f.list[0].target(f.path());
    let dir = f.list[1].target(f.path());
    let deadline = slow_name_click(&mut f, &item);
    f.update(Msg::PressName(item));
    assert!(f.update(Msg::Release(dir)).is_empty());
    assert!(matches!(f.dialog, Some(Dialog::Move(_))));
    assert!(f.rename_after(deadline).is_empty() && f.rename.is_none());
}

#[tokio::test]
async fn file_name_mouse_events_only_schedule_one_rename_and_double_click_wins() {
    use crate::native::{App, Msg as AppMsg, Phase, Session, ui_font};
    use iced::{Event, Size, advanced::clipboard, futures::StreamExt, mouse, window};
    use iced_runtime::{
        Action, task,
        user_interface::{Cache, UserInterface},
    };

    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new(tx);
    let id = app.active;
    let profile =
        serde_json::from_value(json!({"host":"example.org","port":22,"user":"dev"})).unwrap();
    let mut session = Session::new(profile, &app.init);
    session.phase = Phase::Ready;
    session.files = files();
    app.sessions.insert(id, session);
    let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    // Second visible row, in the name column. Include the enclosing list's
    // release message to exercise the same event routing as the desktop.
    let point = Point::new(260., 109.);
    let mut click = |app: &mut App| {
        let mut ui = UserInterface::build(
            app.sessions[&id].files.view(),
            Size::new(1200., 400.),
            Cache::new(),
            &mut renderer,
        );
        let mut messages = vec![];
        let _ = ui.update(
            &[
                Event::Window(window::Event::RedrawRequested(Instant::now())),
                Event::Mouse(mouse::Event::CursorMoved { position: point }),
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            ],
            mouse::Cursor::Available(point),
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        drop(ui);
        let mut tasks = vec![];
        for msg in messages {
            let result = app.update(AppMsg::Files(id, msg));
            if result.units() > 0 {
                tasks.push(task::into_stream(result).unwrap());
            }
        }
        tasks
    };
    for double in [false, true] {
        assert!(click(&mut app).is_empty());
        let f = &mut app.sessions.get_mut(&id).unwrap().files;
        assert_eq!(f.current, "file.log");
        f.click.as_mut().unwrap().released = Instant::now() - Duration::from_secs(1);
        let mut timers = click(&mut app);
        assert_eq!(timers.len(), 1);
        assert!(app.sessions[&id].files.rename.is_none());
        if double {
            assert!(click(&mut app).is_empty());
        }
        let Some(Action::Output(msg)) = timers[0].next().await else {
            panic!("missing timer")
        };
        let _ = app.update(msg);
        assert_eq!(app.sessions[&id].files.rename.is_some(), !double);
        let _ = app.update(AppMsg::Files(id, Msg::Cancel));
    }
    assert_eq!(rx.try_iter().filter(|cmd| cmd["op"] == "open").count(), 1);
}

#[test]
fn chmod_checks_previous_owner_and_preserves_special_bits() {
    let mut f = files();
    f.select("file.log", false, false);
    let req = f.update(Msg::Action("permissions"));
    assert_eq!(req[0]["op"], "permissions");
    f.receive(&json!({"type":"permissions","path":"/srv/file.log","mode":0o4644,"kind":"file","uid":11,"gid":20}));
    f.update(Msg::Mode("0777".into()));
    assert!(f.update(Msg::ApplyMode).is_empty());
    f.update(Msg::Mode("640".into()));
    let out = f.update(Msg::ApplyMode);
    assert_eq!(
        out[0],
        json!({"op":"chmod","path":"/srv/file.log","mode":0o4640,
        "kind":"file","uid":11,"gid":20,"previous":0o4644})
    );
}

#[test]
fn preview_keeps_only_the_current_cursor_and_stops_following_when_closed() {
    let mut f = files();
    f.select("file.log", false, false);
    let old = f.update(Msg::Action("preview"))[0]["token"].clone();
    let new = f.update(Msg::Preview("tail"))[0]["token"].clone();
    f.receive(&json!({"type":"preview","path":"/srv/file.log","mode":"head","token":old,"text":"wrong\n"}));
    f.receive(&json!({"type":"preview","path":"/srv/file.log","mode":"tail","token":new,"text":"3\n4\n","more":true}));
    assert_eq!(f.update(Msg::More)[0]["start"], false);
    assert!(f.update(Msg::More).is_empty());
    f.receive(&json!({"type":"preview","path":"/srv/file.log","mode":"tail","token":new,"text":"1\n2\n","more":false}));
    assert_eq!(exported(&mut f), "1\n2\n3\n4");
    let token = f.update(Msg::Preview("live"))[0]["token"].clone();
    assert!(f.following() && f.tick().is_empty());
    f.receive(
        &json!({"type":"preview","path":"/srv/file.log","mode":"live","token":token,"text":"abc"}),
    );
    assert_eq!(f.tick()[0]["op"], "preview");
    f.receive(&json!({"type":"preview","path":"/srv/file.log","mode":"live","token":token,"text":"def\n"}));
    assert_eq!(exported(&mut f), "abcdef");
    f.update(Msg::More);
    assert!(!f.following());
    f.update(Msg::More);
    f.receive(&json!({"type":"preview","path":"/srv/file.log","mode":"live","token":token,"text":"new\n","reset":true}));
    assert_eq!(exported(&mut f), "new");
    f.dismiss();
    assert!(!f.following());
    assert!(f.tick().is_empty());
}

#[test]
fn refresh_retries_initial_failure_and_skipped_names_are_reported() {
    let mut f = Files::default();
    f.receive(&json!({"type":"fileError","op":"init","text":"refused"}));
    assert_eq!(
        f.update(Msg::Action("refresh"))[0],
        json!({"op":"list","path":"."})
    );
    let effects = f.receive(
        &json!({"type":"files","path":"/srv","partial":true,"invalidEncoding":true,
        "entries":[{"name":"a�.log","size":123}]}),
    );
    assert!(
        effects
            .iter()
            .any(|m| m["op"] == "toast" && field(m, "text").contains("UTF-8"))
    );
    assert_eq!(f.list.len(), 1);
    assert_eq!(f.list[0].name, "a�.log");
    assert!(f.listing_error.is_empty());
}

#[test]
fn directory_link_completion_releases_log_preview_only_for_the_current_open() {
    let mut f = files();
    f.receive(&json!({"type":"files","path":"/srv","entries":[{"name":"link","link":true}]}));
    f.select("link", false, false);
    let old = f.update(Msg::Action("open"))[0]["openId"].clone();
    let current = f.update(Msg::Action("open"))[0]["openId"].clone();
    assert_ne!(old, current);
    f.receive(
        &json!({"type":"fileError","op":"open","openId":old,"path":"/srv/link","text":"stale"}),
    );
    f.receive(&json!({"type":"files","openId":old,"path":"/target","entries":[]}));
    f.receive(&json!({"type":"files","path":"/srv","entries":[]}));
    f.receive(
        &json!({"type":"fileBatch","openId":current,"path":"/target","first":true,"entries":[]}),
    );
    assert!(f.open_pending.is_some());
    f.receive(
        &json!({"type":"files","openId":current,"path":"/target","first":false,"entries":[]}),
    );
    assert!(f.open_pending.is_none());
    assert_eq!(f.path(), "/target");
    assert_eq!(f.preview_log("/tmp/log".into())[0]["mode"], "live");
}

#[test]
fn file_tail_suspends_polling_keeps_horizontal_scroll_and_ignores_stale_frames() {
    let mut f = files();
    let token = f.preview_log("/srv/file.log".into())[0]["token"].clone();
    let page = |text| {
        json!({"type":"preview","token":token,"mode":"live",
        "path":"/srv/file.log","text":text,"tailReady":true})
    };
    assert!(f.sync_tail(true).is_empty());
    f.receive(&page("开始\n"));
    let start = f.sync_tail(true);
    let id = start[0]["streamId"].clone();
    assert_eq!(start[0]["action"], "start");
    assert!(f.sync_tail(true).is_empty());
    assert!(f.live_interval().is_none() && f.tick().is_empty());
    f.update(Msg::PreviewScroll {
        x: 150.,
        y: 0.,
        rest: 0.,
        width: 1500.,
    });
    let event = json!({"type":"fileTail","streamId":id,"token":token,"text":"[ERROR] 内容\n"});
    let out = f.receive(&event);
    assert_eq!(out[0]["verticalOnly"], true);
    assert_eq!(out[1]["action"], "ack");
    assert!(
        matches!(&f.dialog, Some(Dialog::Preview(p)) if p.min_width == 1500.
        && dialogs::preview_status(p) == tr("实时", "Live"))
    );
    assert!(f.update(Msg::More).is_empty());
    assert_eq!(f.sync_tail(true)[0]["action"], "stop");
    assert!(f.receive(&event).is_empty());
    assert_eq!(f.update(Msg::More)[0]["op"], "preview");
    assert!(f.sync_tail(true).is_empty());
    f.receive(&page("暂停时写入\n"));
    let resumed = f.sync_tail(true);
    assert_ne!(resumed[0]["streamId"], id);
    assert_eq!(f.sync_tail(false)[0]["action"], "stop");
    let restarted = f.sync_tail(true);
    assert_eq!(restarted[0]["action"], "start");
    assert!(f.receive(&event).is_empty());
    assert_eq!(exported(&mut f), "开始\n[ERROR] 内容\n暂停时写入");
    f.dismiss();
    assert_eq!(f.sync_tail(true)[0]["action"], "stop");
    assert!(f.sync_tail(true).is_empty());
}

#[test]
fn paused_live_reader_holds_the_inflight_page_until_resume() {
    for reset in [false, true] {
        let (mut f, token) = open_preview("live", "before\n", 0, false);
        assert_eq!(f.tick()[0]["op"], "preview");
        assert!(f.update(Msg::More).is_empty());
        let page = json!({"type":"preview","path":"/srv/file.log","mode":"live",
            "token":token,"text":"after\n","reset":reset,"tailReady":true});
        assert!(f.receive(&page).is_empty());
        assert_eq!(exported(&mut f), "before");
        assert!(f.sync_tail(true).is_empty() && f.tick().is_empty());
        f.update(Msg::More);
        let expected = if reset { "after" } else { "before\nafter" };
        assert_eq!(exported(&mut f), expected);
        assert_eq!(f.sync_tail(true)[0]["action"], "start");
        assert!(f.receive(&page).is_empty());
        assert_eq!(exported(&mut f), expected);
    }
}

#[test]
fn full_live_window_only_restores_scroll_after_switching_tabs() {
    let (mut f, token) = open_preview("live", &"line\n".repeat(2000), 0, false);
    assert_eq!(f.tick()[0]["op"], "preview");
    let page = json!({"type":"preview","path":"/srv/file.log","mode":"live",
        "token":token,"text":"next\n","tailReady":true});
    assert!(f.receive(&page).is_empty());
    let start = f.sync_tail(true);
    let event = json!({"type":"fileTail","streamId":start[0]["streamId"],
        "token":token,"text":"latest\n"});
    let out = f.receive(&event);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["action"], "ack");
    assert!(exported(&mut f).ends_with("next\nlatest"));
    assert_eq!(f.sync_tail(false)[0]["action"], "stop");
    let restored = f.sync_tail(true);
    assert_eq!(restored[0]["action"], "start");
    assert_eq!(restored[1]["op"], "fileScroll");
    assert!(restored[1]["y"].as_f64().unwrap() > 0.);
    assert!(f.sync_tail(true).is_empty());
}

#[test]
fn file_tail_failure_switches_to_adaptive_sftp_without_repeated_exec() {
    let mut f = files();
    let token = f.preview_log("/srv/file.log".into())[0]["token"].clone();
    let mut page = json!({"type":"preview","token":token,"mode":"live",
        "path":"/srv/file.log","text":"old","tailReady":true});
    f.receive(&page);
    let start = f.sync_tail(true);
    let done = json!({"type":"fileTail","streamId":start[0]["streamId"],"token":token,"done":true});
    let resume = f.receive(&done);
    assert_eq!(resume[0]["op"], "preview");
    assert_eq!(resume[0]["start"], false);
    assert!(f.receive(&done).is_empty());
    page["tailReady"] = Value::Null;
    page["text"] = " and new\n".into();
    f.receive(&page);
    assert_eq!(exported(&mut f), "old and new");
    assert!(f.sync_tail(true).is_empty());
    assert_eq!(f.live_interval(), Some(Duration::from_millis(250)));
    assert_eq!(f.tick()[0]["op"], "preview");
    page["text"] = "".into();
    f.receive(&page);
    assert_eq!(f.live_interval(), Some(Duration::from_secs(1)));
    assert!(f.sync_tail(true).is_empty());
}

#[test]
fn live_preview_paces_reads_without_flashing_and_can_jump_to_the_remote_tail() {
    let (mut f, token) = open_preview("live", "initial\n", 0, false);
    let status = |f: &Files| {
        let Some(Dialog::Preview(p)) = &f.dialog else {
            panic!("no preview")
        };
        dialogs::preview_status(p)
    };
    let live = tr("实时", "Live");
    assert_eq!(status(&f), live);
    assert_eq!(f.live_interval(), Some(Duration::from_millis(250)));
    f.tick();
    assert_eq!(status(&f), live);
    f.receive(&json!({"type":"preview","path":"/srv/file.log","mode":"live","token":token,"more":false,"text":""}));
    assert_eq!(status(&f), live);
    assert_eq!(f.live_interval(), Some(Duration::from_secs(1)));
    assert_eq!(f.tick()[0]["op"], "preview");
    let page = json!({"type":"preview","path":"/srv/file.log","token":token,"mode":"live","more":true,"text":"more\n"});
    for _ in 0..6 {
        assert!(f.tick().is_empty());
        f.receive(&page);
        assert_eq!(f.live_interval(), Some(Duration::from_millis(100)));
        assert_eq!(status(&f), live);
        assert_eq!(f.tick()[0]["op"], "preview");
    }
    f.update(Msg::More);
    f.receive(&page);
    assert_eq!(f.live_interval(), None);
    assert_eq!(status(&f), tr("已暂停", "Paused"));
    assert!(f.tick().is_empty());
    let jump = f.update(Msg::Follow);
    assert_eq!(jump[0]["start"], true);
    assert_eq!(jump[0]["mode"], "live");
    assert_ne!(jump[0]["token"], token);
    assert!(jump.iter().any(|v| v["op"] == "toast"));
    f.receive(&page);
    assert_eq!(status(&f), live);
    f.receive(&json!({"type":"preview","path":"/srv/file.log","token":jump[0]["token"],"mode":"live","more":false,"text":"latest\n"}));
    assert_eq!(exported(&mut f), "latest");
}

#[test]
fn refresh_and_stale_replies_cannot_steal_the_next_editor() {
    let mut f = files();
    f.select("file.log", false, false);
    let old = f.update(Msg::Action("open"))[0]["openId"].clone();
    f.select("第二个.txt", false, false);
    let new = f.update(Msg::Action("open"))[0]["openId"].clone();
    f.receive(&json!({"type":"files","path":"/srv","entries":[]}));
    f.receive(&json!({"type":"editor","path":"/srv/file.log","openId":old,"token":"old","text":"unwanted"}));
    assert!(!f.overlay_open());
    f.receive(&json!({"type":"editor","path":"/srv/第二个.txt","openId":new,"token":"new","text":"wanted"}));
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], "wanted");
}

#[test]
fn excessive_line_count_uses_paged_preview_without_allocating_an_editor() {
    let mut f = files();
    f.select("file.log", false, false);
    let id = f.update(Msg::Action("open"))[0]["openId"].clone();
    let out = f.receive(
        &json!({"type":"editor","path":"/srv/file.log","openId":id,"text":"\n".repeat(120_000)}),
    );
    assert_eq!(out[0]["op"], "preview");
    assert_eq!(out[0]["mode"], "head");
    assert!(f.update(Msg::Save).is_empty());
}

#[test]
fn unconfirmed_save_keeps_the_draft_until_explicit_discard() {
    let mut f = files();
    f.select("file.log", false, false);
    let id = f.update(Msg::Action("open"))[0]["openId"].clone();
    f.receive(&json!({"type":"editor","path":"/srv/file.log","openId":id,"token":"rev1","text":"initial"}));
    f.update(Msg::Edit(text_editor::Action::Edit(
        text_editor::Edit::Insert('新'),
    )));
    assert!(f.dirty());
    let out = f.update(Msg::Save);
    assert_eq!(out[0]["token"], "rev1");
    assert!(f.update(Msg::Save).is_empty());
    f.receive(
        &json!({"type":"fileError","op":"save","path":"/srv/file.log",
        "unconfirmed":true,"text":"保存结果未知"}),
    );
    assert!(f.update(Msg::Save).is_empty());
    f.dismiss();
    assert!(f.dirty());
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], out[0]["text"]);
    f.update(Msg::Discard);
    assert!(!f.dirty() && !f.overlay_open());
}

#[test]
fn copy_fallback_requires_an_explicit_save_and_a_matching_reply() {
    for segment in [false, true] {
        let mut f = if segment {
            let (mut f, _) = open_preview("head", "initial", 0, false);
            f.update(Msg::EditSegment);
            f
        } else {
            let mut f = files();
            f.select("file.log", false, false);
            let id = f.update(Msg::Action("open"))[0]["openId"].clone();
            f.receive(&json!({"type":"editor","path":"/srv/file.log","openId":id,
                "token":"rev1","text":"initial"}));
            f
        };
        f.update(Msg::Edit(text_editor::Action::Edit(
            text_editor::Edit::Insert('新'),
        )));
        let mut expected = f.update(Msg::Save).remove(0);
        assert!(expected.get("asCopy").is_none());
        let error = json!({"type":"fileError","op":expected["op"],"path":expected["path"],
            "token":expected["token"],"copyAvailable":true,"text":"copy only"});
        let reply = json!({"type":"savedCopy","op":expected["op"],"path":expected["path"],
            "token":expected["token"],"copyPath":"/srv/new.log"});
        assert!(f.receive(&reply).is_empty() && f.saving());
        assert!(f.receive(&error).is_empty());
        assert!(f.dirty() && !f.saving() && f.overlay().is_some());
        expected["asCopy"] = json!(true);
        let shortcut = keyboard::Event::KeyPressed {
            key: Key::Character("s".into()),
            modified_key: Key::Character("s".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyS),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::COMMAND,
            text: None,
            repeat: false,
        };
        assert_eq!(f.key(shortcut), [expected.clone()]);
        assert!(f.update(Msg::Save).is_empty());
        for field in ["token", "op", "path"] {
            let mut stale = reply.clone();
            stale[field] = json!("old");
            assert!(f.receive(&stale).is_empty() && f.saving());
        }
        let mut stale = reply.clone();
        stale["type"] = json!(if segment { "segmentSaved" } else { "saved" });
        assert!(f.receive(&stale).is_empty() && f.saving());
        let mut retry = error;
        retry["copyAvailable"] = json!(false);
        f.receive(&retry);
        assert_eq!(f.update(Msg::Save), [expected]);
        let out = f.receive(&reply);
        assert!(!f.dirty() && !f.overlay_open());
        assert_eq!(out[0], json!({"op":"list","path":"/srv"}));
        assert_eq!(out[1]["op"], "toast");
        assert!(field(&out[1], "text").contains("/srv/new.log"));
    }
}

#[test]
fn unconfirmed_copy_is_blocked_and_cancel_only_applies_before_commit() {
    let (mut f, token) = open_preview("head", "ab", 0, false);
    f.update(Msg::EditSegment);
    f.update(Msg::Edit(text_editor::Action::Edit(
        text_editor::Edit::Insert('新'),
    )));
    f.update(Msg::Save);
    let mut error = json!({"type":"fileError","op":"saveSegment","path":"/srv/file.log",
        "token":token,"copyAvailable":true,"text":"copy only"});
    f.receive(&error);
    assert_eq!(f.update(Msg::Save)[0]["asCopy"], true);
    assert_eq!(f.update(Msg::CancelSegment)[0]["op"], "cancelSegment");
    assert!(f.update(Msg::CancelSegment).is_empty());
    error["unconfirmed"] = json!(true);
    error["text"] = json!("unknown");
    f.receive(&error);
    assert!(f.update(Msg::Save).is_empty());
    assert_eq!(f.error, "unknown");
    assert!(f.dirty() && !f.saving());
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], "新ab");
}
