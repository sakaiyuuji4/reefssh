use super::*;

const KEY: &str = "extra-unit";

#[test]
fn picker_scrolls_only_the_component_list() {
    use iced::advanced::widget::Tree;
    let host = Plugins::default();
    let picker = host.picker();
    let tree = Tree::new(picker.as_widget());
    let list: iced::Element<'_, Msg> = iced::widget::scrollable(iced::widget::space()).into();
    let scroll = Tree::new(list.as_widget()).tag;
    let scrolling: Vec<_> = tree
        .children
        .iter()
        .map(|child| child.tag == scroll)
        .collect();
    assert_eq!(scrolling, [false, false, true, false]);
}
fn installed(view: Value) -> Plugins {
    let mut host = Plugins::default();
    host.identify(1, "a", 22);
    host.identify(2, "b", 2200);
    host.receive(0,&json!({"type":"localPlugin","meta":{"id":"unit","tab":"unit","name":"Unit","title":"Demo"},"view":view}));
    host.receive(0, &json!({"type":"init","options":{"components":[KEY]}}));
    assert_eq!(host.tabs().len(), 1);
    host
}
fn plugin(view: Value) -> Plugins {
    let mut host = installed(view);
    assert_eq!(host.tick(1, KEY)[0]["action"], "list");
    host
}
fn event(p: &mut Plugins, event: Event) -> Vec<Value> {
    p.update(1, Msg::Local(1, KEY.to_string(), event))
}
fn reply(p: &mut Plugins, action: &str, items: Value) {
    p.receive(
        1,
        &json!({"type":"component","tool":"unit","action":action,"ok":true,"items":items}),
    );
}
fn board(p: &Plugins) -> &Board {
    &p.sessions[&1][KEY]
}
fn table_rows(p: &Plugins) -> &[usize] {
    board(p).table_rows(&p.catalog[KEY].view)
}

#[test]
fn layouts_fill_the_pane_before_first_tick_without_prefetching() {
    for view in [
        json!({"columns":[{"key":"id","width":100,"title":"ID"}]}),
        json!({"reader":"content"}),
        json!({"reader":"content","blockIcons":{"http":"Box"}}),
    ] {
        let mut p = installed(view);
        let full = iced::Size::new(iced::Fill, iced::Fill);
        assert_eq!(p.view(1, KEY).as_widget().size(), full);
        assert!(p.sessions.is_empty());
        assert!(p.tick(1, "files").is_empty());
        assert_eq!(p.tick(1, KEY)[0]["action"], "list");
        assert_eq!(p.view(1, KEY).as_widget().size(), full);
        assert!(p.tick(1, KEY).is_empty());
        reply(&mut p, "list", json!([{"id":1,"content":"ready"}]));
        assert!(p.tick(1, "files").is_empty());
        assert!(p.tick(1, KEY).is_empty());
        assert_eq!(board(&p).rows[0]["id"], 1);
        assert!(!p.sessions.contains_key(&2));
    }
}

#[test]
fn table_order_tracks_filter_sort_language_and_replacement_rows() {
    use crate::i18n::Language;
    let mut p = plugin(json!({
        "columns":[{"key":"value"},{"key":"id","format":"integer"},{"key":"age","format":"time"}],
        "filters":[{"title":"Active","key":"state","values":["up"]}]
    }));
    reply(
        &mut p,
        "list",
        json!([
            {"value":2,"id":"10","state":"up"},
            {"value":10,"id":2,"state":"up","age":86400},
            {"value":"15","id":"3"},
            {"value":null,"id":"4"}
        ]),
    );
    event(&mut p, Event::Sort("value".into()));
    assert_eq!(table_rows(&p), &[3, 2, 0, 1]);
    assert!(std::ptr::eq(table_rows(&p), table_rows(&p)));
    event(&mut p, Event::Sort("id".into()));
    assert_eq!(table_rows(&p), &[1, 2, 3, 0]);
    event(&mut p, Event::Filter("Active".into()));
    assert_eq!(table_rows(&p), &[1, 0]);
    event(&mut p, Event::Sort("id".into()));
    assert_eq!(table_rows(&p), &[0, 1]);
    event(&mut p, Event::Query("天".into()));
    assert_eq!(table_rows(&p), &[1]);
    Language::English.activate();
    assert!(table_rows(&p).is_empty());
    Language::Chinese.activate();
    assert_eq!(table_rows(&p), &[1]);
    event(&mut p, Event::Refresh);
    reply(&mut p, "list", json!([{"state":"up","age":3600}]));
    assert_eq!(table_rows(&p), &[0]);
}

#[test]
fn block_save_targets_the_selected_sibling_and_refreshes_only_after_ack() {
    use iced::widget::text_editor::{Action, Edit};
    let mut p = plugin(json!({"reader":"content","blockIcons":{"server":"Server"}}));
    let source = "http {\r\n  server {listen 80;}\r\n  server {listen 80;} # two\r\n}";
    let path = "/etc/nginx/nginx.conf";
    reply(&mut p, "list", json!([{"name":path,"content":source}]));
    // A validation error is exactly when the user needs the edit button.
    p.sessions.get_mut(&1).unwrap().get_mut(KEY).unwrap().error = "validation failed".into();
    let generation = board(&p).generation;
    event(&mut p, Event::EditBlock(2, 0, generation - 1));
    assert!(board(&p).draft.is_none());
    event(&mut p, Event::EditBlock(2, 0, generation));
    assert!(board(&p).error.is_empty());
    assert!(board(&p).draft.is_some() && !p.dirty(1));
    assert!(event(&mut p, Event::Refresh).is_empty());
    event(&mut p, Event::EditText(Action::SelectAll));
    event(
        &mut p,
        Event::EditText(Action::Edit(Edit::Paste(
            "server {listen 443 ssl;}".to_owned().into(),
        ))),
    );
    assert!(event(&mut p, Event::CompareBlock).is_empty());
    assert!(
        board(&p)
            .draft
            .as_ref()
            .unwrap()
            .editor
            .comparison
            .is_some()
    );
    assert!(event(&mut p, Event::TextPage(1)).is_empty());
    let save = event(&mut p, Event::SaveBlock).pop().unwrap();
    assert_eq!(save["op"], "save");
    assert_eq!(
        save["token"],
        crate::files::version(path, source.as_bytes())
    );
    assert_eq!(
        save["text"],
        source.replace("80;} # two", "443 ssl;} # two")
    );
    assert!(event(&mut p, Event::SaveBlock).is_empty());
    event(&mut p, Event::Cancel);
    let mut ack = json!({"type":"saved","path":path,"blockEdit":0});
    p.receive(1, &ack);
    ack["blockEdit"] = save["blockEdit"].clone();
    p.receive(2, &ack);
    assert!(p.dirty(1));
    assert!(p.tick(1, KEY).is_empty());
    assert!(p.receive(1, &ack).is_empty());
    assert!(!p.dirty(1));
    assert!(p.tick(1, "files").is_empty());
    assert_eq!(p.tick(1, KEY)[0]["action"], "list");
    assert!(p.tick(1, KEY).is_empty());
}

#[test]
fn block_edit_keeps_a_failed_draft_and_never_retries_an_uncertain_write() {
    use iced::widget::text_editor::{Action, Edit};
    let mut p = plugin(json!({"reader":"content","blockIcons":{"http":"Box"}}));
    let path = "/etc/nginx/nginx.conf";
    reply(
        &mut p,
        "list",
        json!([{"name":path,"content":"user www;\nhttp {}"}]),
    );
    let generation = board(&p).generation;
    event(&mut p, Event::EditBlock(0, 0, generation));
    for input in ["http {", "user nginx;"] {
        event(&mut p, Event::EditText(Action::SelectAll));
        event(
            &mut p,
            Event::EditText(Action::Edit(Edit::Paste(input.to_owned().into()))),
        );
        if input == "http {" {
            assert!(event(&mut p, Event::SaveBlock).is_empty());
            assert!(!board(&p).error.is_empty());
        }
    }
    let save = event(&mut p, Event::SaveBlock).pop().unwrap();
    assert_eq!(save["text"], "user nginx;\nhttp {}");
    p.receive(
        1,
        &json!({"type":"fileError","path":path, "blockEdit":save["blockEdit"],
        "copyAvailable":true, "text":"copy only"}),
    );
    assert_eq!(board(&p).error, "copy only");
    let copy = event(&mut p, Event::SaveBlock).pop().unwrap();
    assert_eq!(copy["asCopy"], true);
    assert_ne!(copy["blockEdit"], save["blockEdit"]);
    p.receive(
        1,
        &json!({"type":"fileError","path":path,"blockEdit":copy["blockEdit"],
        "unconfirmed":true,"text":"unknown"}),
    );
    assert!(event(&mut p, Event::SaveBlock).is_empty());
    event(&mut p, Event::Cancel);
    assert!(p.dirty(1));
    event(&mut p, Event::Cancel);
    assert!(!p.dirty(1));
}

#[test]
fn module_navigation_keeps_the_selected_file_and_exact_source() {
    let mut client = plugin(json!({"reader":"content","blockIcons":{"server":"Server"}}));
    let source = "# sites\nhttp {server {listen 80;}\n server { listen 443 ssl; # x\n location / {return 200;} }\n}";
    let first = json!({"name":"main.conf", "main":true, "content":source});
    let second = json!({"name":"types.conf","content":"redacted"});
    reply(&mut client, "list", json!([second, first]));
    assert_eq!(board(&client).blocks.len(), 4);
    assert_eq!(board(&client).selected, 1);
    assert!(event(&mut client, Event::Block(Some(2))).is_empty());
    assert!(event(&mut client, Event::Source(true)).is_empty());
    assert_eq!(
        event(&mut client, Event::Copy)[0]["text"],
        "server { listen 443 ssl; # x\n location / {return 200;} }"
    );
    event(&mut client, Event::Block(None));
    assert!(!board(&client).source);
    assert_eq!(event(&mut client, Event::Copy)[0]["text"], source);
    event(&mut client, Event::Block(Some(1)));
    event(&mut client, Event::Select(0));
    assert!(board(&client).block.is_none() && board(&client).blocks.is_empty());
    assert_eq!(event(&mut client, Event::Copy)[0]["text"], "redacted");
    assert_eq!(event(&mut client, Event::Refresh)[0]["action"], "list");
    reply(&mut client, "list", json!([first, second]));
    assert_eq!(board(&client).selected, 1);
    assert!(board(&client).blocks.is_empty());
    let mut plain = plugin(json!({"reader":"content"}));
    reply(&mut plain, "list", json!([first]));
    assert!(board(&plain).blocks.is_empty());
}

#[test]
fn terminal_button_tracks_running_container_identity_and_row_generation() {
    let mut p = plugin(json!({
        "commands":[{"action":"terminal","result":"terminal","row":true,
            "bind":{"target":"id","name":"name"},"when":{"key":"state","values":["running"]}}]
    }));
    let id = "a0".repeat(32);
    let rows = json!([
        {"name":"web","state":"running","id":id},
        {"name":"other","state":"exited","id":"ef".repeat(32)},
        {"name":"bad","state":"running","id":"short"}
    ]);
    reply(&mut p, "list", rows.clone());
    assert!(event(&mut p, Event::Run(0, Some(1), 1)).is_empty());
    assert!(event(&mut p, Event::Run(0, Some(2), 1)).is_empty());
    let open = Event::Run(0, Some(0), 1);
    assert_eq!(
        event(&mut p, open.clone()),
        [json!({
            "op":"openTerminal","tool":"unit","action":"terminal","target":id,"name":"web"
        })]
    );
    assert!(board(&p).pending.is_none());
    event(&mut p, Event::Refresh);
    reply(&mut p, "list", rows);
    assert!(event(&mut p, open).is_empty());
}

#[test]
fn log_buttons_and_copy_use_current_row_and_unabridged_data() {
    let mut p = plugin(
        json!({"columns":[{"key":"id","title":"ID","format":"shortId","width":120}],
        "liveLogs":[{"key":"out","title":"Output"},{"key":"err","title":"Error"}]}),
    );
    let id = "fb67".repeat(16);
    reply(
        &mut p,
        "list",
        json!([{"id":id,"out":"/logs/app out.log","err":"/logs/err.log"},
        {"out":"/dev/null","err":"../test"}]),
    );
    assert_eq!(event(&mut p, Event::CopyId(0, 1))[0]["text"], id);
    assert_eq!(
        event(&mut p, Event::Log(0, 0, 1))[0],
        json!({"op":"previewLog","path":"/logs/app out.log"})
    );
    assert_eq!(
        event(&mut p, Event::Log(0, 1, 1))[0]["path"],
        "/logs/err.log"
    );
    for e in [
        Event::CopyId(0, 0),
        Event::Log(0, 0, 0),
        Event::Log(1, 0, 1),
        Event::Log(1, 1, 1),
    ] {
        assert!(event(&mut p, e).is_empty());
    }
}

#[test]
fn sampling_is_manual_single_flight_and_retains_metadata_until_hidden() {
    let mut p = plugin(
        json!({"rows":"points","sampleKey":"key","preserve":["class","single"],"retain":"single",
            "selector":"zone","choices":"zones","commands":[{"action":"sample","result":"sample"}]}),
    );
    reply(
        &mut p,
        "list",
        json!([{"zone":"demo","points":[
            {"key":"A","class":"open"},{"key":"B","single":"B","class":"open"}
        ]}]),
    );
    assert!(p.tick(1, KEY).is_empty());
    assert_eq!(table_rows(&p), &[0, 1]);
    let sample = event(&mut p, Event::Run(0, None, 1));
    assert_eq!(sample[0]["zone"], "demo");
    assert_eq!(sample[0]["action"], "sample");
    assert!(p.tick(1, KEY).is_empty());
    reply(
        &mut p,
        "sample",
        json!([{"points":[{"key":"A","rx":4,"tx":9,"process":"svc (23)"}]}]),
    );
    assert_eq!(board(&p).rows.len(), 2);
    assert_eq!(board(&p).rows[0]["class"], "open");
    assert_eq!(board(&p).rows[0]["process"], "svc (23)");
    assert_eq!(board(&p).rows[0]["rx"], 4);
    assert!(board(&p).visible.iter().all(|cell| cell.get().is_none()));
    assert_eq!(board(&p).rows[0]["tx"], 9);
    assert_eq!(p.tick(1, KEY)[0]["action"], "sample");
    p.tick(0, "");
    reply(&mut p, "sample", json!([{"points":[]}]));
    assert_eq!(board(&p).rows.len(), 2);
    assert!(p.tick(1, KEY).is_empty());
}

#[test]
fn row_detail_keeps_identity_and_late_output_cannot_reopen_a_closed_reader() {
    let mut p = plugin(
        json!({"commands":[{"action":"read","row":true,"rightClick":true,"result":"text",
            "bind":{"target":"id","name":"name"},"fields":[{"key":"lines","default":"200","number":true,"choices":["50","200"]}]}]}),
    );
    reply(&mut p, "list", json!([{"id":"x","name":"sample"}]));
    assert!(
        p.update(2, Msg::Local(1, KEY.to_string(), Event::Run(0, Some(0), 1)))
            .is_empty()
    );
    assert!(event(&mut p, Event::Run(0, Some(0), 0)).is_empty());
    let cmd = event(&mut p, Event::Run(0, Some(0), 1));
    assert_eq!(
        cmd[0],
        json!({"action":"read","target":"x","name":"sample","op":"component","tool":"unit","lines":200})
    );
    event(&mut p, Event::Cancel);
    reply(&mut p, "read", json!([{"message":"secret"}]));
    assert!(board(&p).editor.is_none());
    assert_eq!(board(&p).rows[0]["name"], "sample");
}

#[test]
fn writes_require_confirming_the_current_preview_and_switches_retain_draft() {
    let mut p = plugin(
        json!({"reader":"content","commands":[{"action":"write","result":"refresh","preview":"plan",
            "confirm":"Apply?","fields":[{"key":"key","title":"Key"}]}]}),
    );
    reply(
        &mut p,
        "list",
        json!([{"main":true,"name":"main","content":"v"}]),
    );
    event(&mut p, Event::Run(0, None, 1));
    event(&mut p, Event::Field(0, "alpha".into()));
    assert_eq!(event(&mut p, Event::Submit)[0]["action"], "plan");
    reply(
        &mut p,
        "plan",
        json!([{"name":"1","content":"body","token":"first"}]),
    );
    p.tick(0, "");
    assert!(p.dirty(1));
    event(&mut p, Event::Field(0, "beta".into()));
    assert!(event(&mut p, Event::Confirm).is_empty());
    event(&mut p, Event::Submit);
    reply(
        &mut p,
        "plan",
        json!([{"name":"2","content":"body","token":"second"}]),
    );
    let cmd = event(&mut p, Event::Confirm);
    assert_eq!(cmd[0]["action"], "write");
    assert_eq!(cmd[0]["key"], "beta");
    assert_eq!(cmd[0]["token"], "second");
    reply(&mut p, "write", json!([{"message":"ok"}]));
    assert!(!p.dirty(1));
    assert_eq!(p.tick(1, KEY)[0]["action"], "list");
}
