use super::*;

const KEY: &str = "extra-unit";
fn plugin(view: Value) -> Plugins {
    let mut host = Plugins::default();
    host.identify(1, "a", 22);
    host.identify(2, "b", 2200);
    host.receive(0,&json!({"type":"localPlugin","meta":{"id":"unit","tab":"unit","name":"Unit","title":"Demo"},"view":view}));
    host.receive(0, &json!({"type":"init","options":{"components":[KEY]}}));
    assert_eq!(host.tabs().len(), 1);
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
