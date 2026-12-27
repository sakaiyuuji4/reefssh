use super::*;

fn files() -> Files {
    let mut f = Files::default();
    f.receive(&json!({"type":"files","path":"/srv","entries":[
        {"name":"file.log","size":42},{"name":"目标","dir":true},{"name":"第二个.txt","size":1024}
    ]}));
    f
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

#[test]
fn slow_click_renames_and_double_click_opens() {
    let mut f = files();
    let src = f.list[0].target(f.path());
    f.update(Msg::Press(src.clone()));
    assert!(f.update(Msg::Release(src.clone())).is_empty());
    f.click.as_mut().unwrap().1 = Instant::now() - Duration::from_secs(1);
    f.update(Msg::Press(src.clone()));
    assert_eq!(f.update(Msg::Release(src.clone()))[0]["op"], "fileFocus");
    assert_eq!(f.rename.as_ref().unwrap().1, "file.log");
    f.dismiss();
    f.update(Msg::Press(src.clone()));
    f.update(Msg::Release(src.clone()));
    f.update(Msg::Press(src.clone()));
    assert_eq!(f.update(Msg::Release(src))[0]["op"], "open");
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
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], "1\n2\n3\n4");
    let token = f.update(Msg::Preview("live"))[0]["token"].clone();
    assert!(f.following() && f.tick().is_empty());
    f.receive(
        &json!({"type":"preview","path":"/srv/file.log","mode":"live","token":token,"text":"abc"}),
    );
    assert_eq!(f.tick()[0]["op"], "preview");
    f.receive(&json!({"type":"preview","path":"/srv/file.log","mode":"live","token":token,"text":"def\n"}));
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], "abcdef");
    f.update(Msg::More);
    assert!(!f.following());
    f.update(Msg::More);
    f.receive(&json!({"type":"preview","path":"/srv/file.log","mode":"live","token":token,"text":"new\n","reset":true}));
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], "new");
    f.dismiss();
    assert!(!f.following());
    assert!(f.tick().is_empty());
}

#[test]
fn refresh_and_stale_replies_cannot_steal_the_next_editor() {
    let mut f = files();
    f.select("file.log", false, false);
    f.update(Msg::Action("open"));
    f.select("第二个.txt", false, false);
    f.update(Msg::Action("open"));
    f.receive(&json!({"type":"files","path":"/srv","entries":[]}));
    f.receive(&json!({"type":"editor","path":"/srv/file.log","token":"old","text":"unwanted"}));
    assert!(!f.overlay_open());
    f.receive(&json!({"type":"editor","path":"/srv/第二个.txt","token":"new","text":"wanted"}));
    assert_eq!(f.update(Msg::CopyDraft)[0]["text"], "wanted");
}

#[test]
fn excessive_line_count_uses_paged_preview_without_allocating_an_editor() {
    let mut f = files();
    f.select("file.log", false, false);
    f.update(Msg::Action("open"));
    let out =
        f.receive(&json!({"type":"editor","path":"/srv/file.log","text":"\n".repeat(120_000)}));
    assert_eq!(out[0]["op"], "preview");
    assert_eq!(out[0]["mode"], "head");
    assert!(f.update(Msg::Save).is_empty());
}

#[test]
fn unconfirmed_save_keeps_the_draft_until_explicit_discard() {
    let mut f = files();
    f.select("file.log", false, false);
    f.update(Msg::Action("open"));
    f.receive(&json!({"type":"editor","path":"/srv/file.log","token":"rev1","text":"initial"}));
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
