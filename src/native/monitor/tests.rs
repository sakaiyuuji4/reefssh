use super::*;

const HOST: &str = "dev@[example.com]:22";

#[test]
fn right_click_targets_the_same_process_in_all_three_views() {
    use iced::advanced::clipboard;
    use iced::{Event, Point, Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};

    let mut m = Monitor::default();
    m.receive(&sample());
    let mut manager = Monitor::default();
    manager.receive(&sample());
    manager.update(Msg::Manage);
    let mut renderer = iced::Renderer::new(crate::native::ui_font(), iced::Pixels(14.));
    for (view, width) in [
        (m.sidebar("dev", Some(crate::native::Phase::Ready)), 282.),
        (m.view(false), 1050.),
        (manager.overlay().unwrap(), 1130.),
    ] {
        let mut ui =
            UserInterface::build(view, Size::new(width, 720.), Cache::new(), &mut renderer);
        // Locate the row without tying the test to font metrics or language.
        assert!((0..720).step_by(12).any(|y| {
            let mut events = vec![];
            let _ = ui.update(
                &[Event::Mouse(mouse::Event::ButtonPressed(
                    mouse::Button::Right,
                ))],
                mouse::Cursor::Available(Point::new(64., y as f32)),
                &mut renderer,
                &mut clipboard::Null,
                &mut events,
            );
            events
                .iter()
                .any(|msg| matches!(msg, Msg::Context((120, 2, 31))))
        }));
    }
}

#[test]
fn stopping_requires_confirmation_and_preserves_the_note_editor() {
    let mut m = Monitor::default();
    m.receive(&sample());
    m.update(Msg::Manage);
    m.update(Msg::Pause);
    m.update(Msg::Edit("draft".into()));
    let id = (120, 3, 32);
    assert!(m.update(Msg::Context(id)).is_empty());
    assert!(m.update(Msg::ConfirmStop(id)).is_empty());
    assert!(m.update(Msg::AskStop(id)).is_empty());
    assert!(matches!(&m.menu, Some(ProcessMenu::Confirm(_, name)) if name == "bash"));
    assert!(m.update(Msg::Close).is_empty());
    assert!(m.menu.is_none() && m.managing());
    assert!(m.update(Msg::ConfirmStop(id)).is_empty());

    m.update(Msg::Context(id));
    m.update(Msg::AskStop(id));
    let mut next = sample();
    next["data"]["processes"].as_array_mut().unwrap().swap(0, 2);
    m.receive(&next);
    assert!(m.update(Msg::ConfirmStop((120, 2, 31))).is_empty());
    assert_eq!(
        m.update(Msg::ConfirmStop(id)),
        [json!({"op":"stopProcess","pid":3,"start":32})]
    );
    assert!(m.update(Msg::ConfirmStop(id)).is_empty());
    assert_eq!(m.current().unwrap().pid, 2);
    assert_eq!(m.drafts[&(120, 2, 31)], "draft");
    m.receive(&json!({"type":"processStop","pid":3,"start":30,"ok":true}));
    assert!(m.stop_target(id).is_none());
    m.receive(&json!({"type":"processStop","pid":3,"start":32,"ok":false}));
    assert!(m.stop_target(id).is_some());
}

#[test]
fn stop_rechecks_identity_after_refresh_pause_and_disconnect() {
    let id = (120, 2, 31);
    for change in ["exit", "reuse", "boot", "rename", "pause", "closed"] {
        let mut m = Monitor::default();
        m.receive(&sample());
        m.update(Msg::Context(id));
        m.update(Msg::AskStop(id));
        let mut next = sample();
        match change {
            "exit" => next["data"]["processes"] = json!([]),
            "reuse" => next["data"]["processes"][1]["start"] = json!(88),
            "boot" => next["data"]["boot"] = json!(999),
            "rename" => next["data"]["processes"][1]["command"] = json!("other"),
            "pause" => {
                m.update(Msg::Pause);
            }
            _ => next = json!({"type":"closed"}),
        }
        m.receive(&next);
        assert!(m.update(Msg::ConfirmStop(id)).is_empty(), "{change}");
    }
}

#[test]
fn paused_table_keeps_sidebar_stops_live_and_rejects_reused_pids() {
    let mut m = Monitor::default();
    m.receive(&sample());
    m.update(Msg::Pause);
    let summary = |start| {
        json!({"type":"metrics","data":{"summary":true,"boot":120,
            "processes":[{"pid":2,"start":start,"command":"worker"}]}})
    };
    m.receive(&summary(88));
    assert_eq!(m.frame().processes[1].command, "node");
    assert!(m.stop_target((120, 2, 31)).is_none());
    // A missing entry in a partial ranking does not mean it exited.
    assert_eq!(m.stop_target((120, 3, 32)).unwrap().command, "bash");

    let id = (120, 2, 88);
    m.update(Msg::Context(id));
    m.update(Msg::AskStop(id));
    assert!(matches!(&m.menu, Some(ProcessMenu::Confirm(_, name)) if name == "worker"));
    m.receive(&summary(89));
    assert!(m.update(Msg::ConfirmStop(id)).is_empty());

    let next = (120, 2, 89);
    m.update(Msg::Context(next));
    m.update(Msg::AskStop(next));
    assert_eq!(
        m.update(Msg::ConfirmStop(next)),
        [json!({"op":"stopProcess","pid":2,"start":89})]
    );
    assert!(m.paused());
}

#[test]
fn sidebar_stop_uses_raw_ticks_and_rejects_missing_or_protected_identities() {
    let mut m = Monitor::default();
    let ticks = 9_007_199_254_740_993_u64;
    m.receive(&json!({"type":"metrics","data":{"summary":true,"boot":120,
        "processes":[{"pid":0,"start":7},{"pid":1,"start":9},{"pid":2},
                     {"pid":3,"start":0},{"pid":4,"start":ticks,"command":"dev"}]}}));
    for id in [(120, 0, 7), (120, 1, 9), (120, 2, u64::MAX), (120, 3, 0)] {
        m.update(Msg::Context(id));
        m.update(Msg::AskStop(id));
        assert!(matches!(m.menu, Some(ProcessMenu::Actions(_))));
        assert!(m.update(Msg::ConfirmStop(id)).is_empty());
    }
    let id = (120, 4, ticks);
    m.update(Msg::Context(id));
    m.update(Msg::AskStop(id));
    assert_eq!(
        m.update(Msg::ConfirmStop(id)),
        [json!({"op":"stopProcess","pid":4,"start":ticks})]
    );
    assert!(!m.overlay_open());
}

#[test]
fn manager_reuses_order_and_revalidates_cached_selection_after_new_sample() {
    let mut m = Monitor::default();
    m.receive(&sample());
    let order = m.normal.order.as_ptr();
    assert!(m.live.totals.get().is_none());
    m.update(Msg::Manage);
    assert_eq!(m.manager.order.as_ptr(), order);
    assert_eq!(m.current().unwrap().pid, 2);
    assert_eq!(m.frame().totals(), (1, 4));
    assert_eq!(m.frame().totals.get(), Some(&(1, 4)));

    let mut next = sample();
    let rows = next["data"]["processes"].as_array_mut().unwrap();
    rows.swap(0, 1);
    rows[0]["threads"] = json!(6);
    rows[1]["state"] = json!("R");
    m.receive(&next);
    assert_eq!(m.frame().totals(), (2, 6));
    assert_eq!(m.selected_index, Some(0));
    assert_eq!(m.current().unwrap().pid, 2);
    m.update(Msg::Select((120, 3, 32)));
    m.update(Msg::Scroll(78.));
    assert_eq!(m.current().unwrap().pid, 3);
    m.dismiss();
    assert_eq!(m.normal.order, [0, 1, 2]);
    m.compact();
    assert_eq!(m.frame().totals(), (0, 0));
}

#[test]
fn filters_and_mini_rankings_use_their_own_rows() {
    let mut m = Monitor::default();
    let mut frame = sample();
    frame["data"]["top"] = json!([]);
    m.receive(&frame);
    assert_eq!(m.mini_order, [1, 0, 2]);
    m.update(Msg::MiniSort("command"));
    assert_eq!(m.mini_order, [2, 0, 1]);
    m.update(Msg::Filter("ROOT".into()));
    m.update(Msg::Manage);
    assert_eq!(m.manager.order, [1, 0, 2]);
    m.update(Msg::Filter("3".into()));
    assert_eq!(m.current().unwrap().pid, 3);
    m.dismiss();
    assert_eq!(m.normal.order, [0]);
    m.compact();
    assert!(m.mini_order.is_empty());
}

#[test]
fn paused_note_update_preserves_shared_snapshot_and_borrows_text_cells() {
    use std::borrow::Cow;
    let mut m = Monitor::default();
    m.configure(HOST, &json!({}), &json!({}));
    m.update(Msg::Manage);
    m.receive(&sample());
    m.update(Msg::Pause);
    let original = Arc::as_ptr(&m.live);
    let key = json!([HOST, 120, 2, 31]).to_string();
    m.receive(&json!({"type":"processNote","key":key,"note":"后台服务"}));
    assert_eq!(original, Arc::as_ptr(&m.live));
    assert!(Arc::ptr_eq(&m.live, m.frozen.as_ref().unwrap()));
    m.update(Msg::Filter("服务".into()));
    assert_eq!(m.manager.order, [1]);
    let p = m.current().unwrap();
    for field in ["command", "cmdline", "state", "user", "note"] {
        assert!(matches!(p.cell(field), Cow::Borrowed(_)));
    }
}

fn sample() -> Value {
    json!({
        "type":"metrics", "data":{
            "cores":4, "boot":120, "load":[0.02,0.31,0.18], "uptime":999.0,
            "memory":{"used":1024,"total":2048}, "disks":[{"path":"/","used":1,"total":10,"free":9}],
            "nets":[{"name":"lo","tx":1},{"name":"eth0","rx":1200,"txTotal":4000}],
            "summary":false, "detailed":true, "processCount":3,
            "top":[{"pid":2,"command":"node","start":31}],
            "processes":[
                {"pid":1,"start":30,"command":"init","user":"root","state":"S","cpu":1.0,"nice":6},
                {"pid":2,"start":31,"command":"node","user":"dev","state":"R","cpu":15.0,"nice":-10,
                    "cmdline":"node app.js","threads":4},
                {"pid":3,"start":32,"command":"bash","user":"guest","state":"S","cpu":0.2,"nice":null}
            ]
        }
    })
}

#[test]
fn manager_sort_filter_and_command_collection_are_scoped_to_view() {
    let mut m = Monitor::default();
    m.configure(HOST, &json!({}), &json!({}));
    m.receive(&sample());
    assert_eq!(m.normal.order, [1, 0, 2]);
    assert_eq!(m.live.processes[1].cmdline, None);
    assert_eq!(m.iface, "eth0");
    assert_eq!(m.live.nets[1].tx_total, 4000);
    m.update(Msg::Manage);
    assert!(m.detailed());
    m.receive(&sample());
    assert_eq!(m.current().unwrap().cmdline.as_deref(), Some("node app.js"));
    m.update(Msg::Filter("APP.js".into()));
    assert_eq!(m.manager.order, [1]);
    m.update(Msg::Filter(String::new()));
    m.update(Msg::State("S"));
    assert_eq!(m.manager.order, [0, 2]);
    m.update(Msg::State(""));
    m.update(Msg::Sort("nice"));
    assert_eq!(m.manager.order, [0, 1, 2]);
    m.update(Msg::Sort("nice"));
    assert_eq!(m.manager.order, [1, 0, 2]);
    m.dismiss();
    assert!(!m.detailed());
    assert!(!m.live.detailed);
    assert_eq!(m.live.processes[1].cmdline, None);
    m.compact();
    assert!(m.live.summary);
    assert_eq!(m.live.processes.len(), 1);
    assert!(m.normal.order.is_empty());
}

#[test]
fn language_switch_keeps_process_filter_and_column_ids() {
    use crate::i18n::Language;

    let mut m = Monitor::default();
    m.configure(HOST, &json!({"managerColumns":["pid","state"]}), &json!({}));
    m.update(Msg::Manage);
    m.receive(&sample());
    let state = model::STATES.iter().find(|s| s.0 == "S").unwrap();
    let column = model::FIELDS.iter().find(|s| s.0 == "state").unwrap();
    m.update(Msg::State(state.0));

    Language::English.activate();
    assert_eq!(state.to_string(), "Sleeping");
    assert_eq!(column.label(), "State");
    assert_eq!(m.current().unwrap().cell("state"), "Sleeping");
    assert_eq!(m.manager.order, [0, 2]);
    let result = m.update(Msg::Toggle("note"));
    assert_eq!(
        result[0]["options"]["managerColumns"],
        json!(["pid", "state", "note"])
    );

    Language::Chinese.activate();
    assert_eq!(state.to_string(), "休眠");
    assert_eq!(column.label(), "状态");
    assert_eq!(m.current().unwrap().cell("state"), "休眠");
    assert_eq!(m.manager.state, "S");
    assert_eq!(m.manager.order, [0, 2]);
}

#[test]
fn other_tab_column_changes_keep_notes_selection_and_pause() {
    let mut m = Monitor::default();
    m.configure(HOST, &json!({}), &json!({}));
    m.update(Msg::Manage);
    m.receive(&sample());
    m.update(Msg::Edit("worker".into()));
    m.update(Msg::Pause);
    m.sync_columns(&json!({"managerColumns":["pid","note"]}));
    assert_eq!(m.manager.columns, ["pid", "note"]);
    assert!(m.paused());
    assert_eq!(m.current().unwrap().pid, 2);
    assert!(m.dirty());
    m.sync_columns(&json!({"processColumns":["command"]}));
    assert_eq!(m.manager.columns, ["pid", "note"]);
    m.dismiss();
    assert_eq!(m.normal.columns, ["command"]);
}

#[test]
fn chooser_preserves_at_least_one_column_and_keeps_separate_preferences() {
    let mut m = Monitor::default();
    m.configure(
        HOST,
        &json!({"processColumns":["bad","pid","pid"]}),
        &json!({}),
    );
    assert_eq!(m.normal.columns, ["pid"]);
    m.update(Msg::Columns(Some("pid")));
    assert!(m.overlay_open());
    m.update(Msg::Hide("pid"));
    assert!(!m.overlay_open());
    assert_eq!(m.normal.columns, ["pid"]);
    let result = m.update(Msg::Toggle("cmdline"));
    assert_eq!(result[0]["op"], "mergeOptions");
    assert_eq!(
        result[0]["options"]["processColumns"],
        json!(["pid", "cmdline"])
    );
    assert!(m.detailed());
    m.update(Msg::Manage);
    let result = m.update(Msg::Hide("cmdline"));
    assert!(result[0]["options"]["managerColumns"].is_array());
    assert!(!m.manager.columns.contains(&"cmdline"));
    m.dismiss();
    assert!(m.normal.columns.contains(&"cmdline"));
    m.update(Msg::Reset);
    assert!(!m.detailed());
}

#[test]
fn note_bound_to_start_time_survives_pid_reuse_and_failed_save() {
    let mut m = Monitor::default();
    m.configure(HOST, &json!({}), &json!({}));
    m.update(Msg::Manage);
    m.receive(&sample());
    m.update(Msg::Edit(format!("\u{0}\n{}", "工".repeat(70))));
    let mut next = sample();
    next["data"]["processes"][1]["start"] = json!(42);
    m.receive(&next);
    assert!(m.current().is_none());
    let note = m.update(Msg::Save);
    let key = json!([HOST, 120, 2, 31]).to_string();
    assert_eq!(note[0]["key"], key);
    assert_eq!(note[0]["note"], "工".repeat(50));
    assert!(m.update(Msg::Save).is_empty());
    m.receive(&json!({"type":"noteError","key":key,"request":note[0]["request"],"text":"IO"}));
    let retried = m.update(Msg::Save);
    assert_eq!(retried[0]["key"], key);
    assert_eq!(retried[0]["note"], note[0]["note"]);
    m.receive(&json!({"type":"processNote","key":key,"request":retried[0]["request"],"note":"工".repeat(50)}));
    m.update(Msg::State("noted"));
    assert!(m.manager.order.is_empty());
    m.receive(&sample());
    assert_eq!(m.manager.order, [1]);
    assert!(m.drafts.is_empty());
}

#[test]
fn filtering_saves_the_original_process_even_if_it_exits_before_the_ack() {
    for filter in [Msg::State("S"), Msg::Filter("init".into())] {
        let mut m = Monitor::default();
        m.configure(HOST, &json!({}), &json!({}));
        m.update(Msg::Manage);
        m.receive(&sample());
        m.update(Msg::Edit("worker".into()));
        let saved = m.update(filter);
        assert_eq!(saved[0]["key"], json!([HOST, 120, 2, 31]).to_string());
        assert_eq!(m.current().unwrap().pid, 1);
        m.update(Msg::Edit("system".into()));
        let second = m.update(Msg::Close);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0]["key"], json!([HOST, 120, 1, 30]).to_string());
        let mut next = sample();
        next["data"]["processes"][1]["start"] = json!(90);
        m.receive(&next);
        for req in [second, saved] {
            let mut done = req[0].clone();
            done["type"] = json!("processNote");
            m.receive(&done);
        }
        assert!(!m.dirty());
        assert_eq!(m.notes[&(120, 2, 31)], "worker");
        assert!(!m.notes.contains_key(&(120, 2, 90)));
    }
}

#[test]
fn closing_with_an_inflight_note_flushes_newer_text_and_keeps_failures_recoverable() {
    let mut m = Monitor::default();
    m.configure(HOST, &json!({}), &json!({}));
    m.update(Msg::Manage);
    m.receive(&sample());
    m.update(Msg::Edit("old".into()));
    let mut first = m.update(Msg::Save)[0].clone();
    m.update(Msg::Edit("new".into()));
    assert!(m.update(Msg::Close).is_empty());
    first["type"] = json!("processNote");
    let mut other = first.clone();
    other["request"] = json!(0);
    assert!(m.receive(&other).is_empty());
    let mut next = m.receive(&first)[0].clone();
    assert_eq!(next["note"], "new");
    next["type"] = json!("noteError");
    next["text"] = json!("IO");
    assert_eq!(m.receive(&next)[0]["op"], "toast");
    let mut sample = sample();
    sample["data"]["processes"][1]["start"] = json!(90);
    m.receive(&sample);
    m.update(Msg::Manage);
    assert_eq!(m.selected, Some((120, 2, 31)));
    assert!(m.current().is_none());
    assert!(m.dirty());
    m.update(Msg::Discard);
    assert!(!m.dirty());
}

#[test]
fn paused_snapshot_stays_stable_and_low_load_releases_history() {
    let mut m = Monitor::default();
    m.configure(HOST, &json!({}), &json!({}));
    m.receive(&sample());
    m.update(Msg::Pause);
    m.compact();
    assert_eq!(m.frame().processes.len(), 3);
    let mut next = sample();
    next["data"]["summary"] = json!(true);
    next["data"]["cpu"] = json!(40);
    next["data"]["nets"][1]["name"] = json!("en0");
    for _ in 0..70 {
        m.receive(&next);
    }
    assert_eq!(m.frame().cpu, 0.);
    assert_eq!(m.live.cpu, 40.);
    assert_eq!(m.charts.latency.len(), 60);
    assert!(!m.charts.traffic.contains_key("eth0"));
    assert_eq!(m.charts.traffic["en0"].len(), 60);
    m.update(Msg::Pause);
    assert_eq!(m.frame().cpu, 40.);
    m.configure(HOST, &json!({"lowLoad":true}), &json!({}));
    m.receive(&sample());
    assert!(m.live.processes.is_empty());
    assert!(m.charts.traffic.is_empty());
}
