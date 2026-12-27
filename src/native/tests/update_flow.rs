use super::*;
use crate::update::{Asset, Installer, Release};
use updates::{Msg as Update, Package, Stage, Updates};

fn release(delta: bool) -> Arc<Release> {
    let asset = |size| Asset {
        name: "test".into(),
        sha256: [0; 32],
        size,
    };
    Arc::new(Release {
        version: "1.2.3".into(),
        notes: "Release notes\n更新说明\n".repeat(12),
        full: asset(2 * 1024 * 1024),
        delta: delta.then(|| asset(1024)),
    })
}

fn ready(app: &mut App) {
    app.updates = Updates::Offer(release(false), Stage::Preparing(Package::Full));
    step(
        app,
        Msg::Update(Update::Prepared(Ok(Arc::new(Installer::for_test())))),
    );
    step(app, Msg::Prefs);
}

#[test]
fn update_checks_survive_settings_and_delta_failure_requires_explicit_full_download() {
    let (mut app, rx) = client();
    let update = |app: &mut App, action| app.update(Msg::Update(action)).units();
    assert_eq!(update(&mut app, Update::Check), 0);
    step(&mut app, Msg::Prefs);
    assert!(matches!(app.updates, Updates::Idle));
    assert_eq!(update(&mut app, Update::Check), 1);
    assert_eq!(update(&mut app, Update::Check), 0);
    step(&mut app, Msg::Cancel);
    let latest = release(true);
    assert_eq!(updates::package_size(&latest, Package::Delta), "1.0 KiB");
    assert_eq!(updates::package_size(&latest, Package::Full), "2.0 MiB");
    update(&mut app, Update::Checked(Ok(Some(latest)), true));
    assert!(app.prompt.is_none());
    step(&mut app, Msg::Prefs);
    assert!(app.portable);
    let delta = Update::Download(Package::Delta);
    let full = Update::Download(Package::Full);
    assert_eq!(update(&mut app, full.clone()), 0);
    assert_eq!(update(&mut app, delta.clone()), 1);
    assert_eq!(update(&mut app, delta.clone()), 0);
    assert_eq!(update(&mut app, Update::Check), 0);
    assert_eq!(update(&mut app, Update::Prepared(Err("test".into()))), 0);
    assert_eq!(update(&mut app, delta), 0);
    assert_eq!(update(&mut app, full), 1);
    step(&mut app, Msg::Cancel);
    update(
        &mut app,
        Update::Prepared(Ok(Arc::new(Installer::for_test()))),
    );
    assert!(matches!(
        app.updates,
        Updates::Offer(_, Stage::Ready { .. })
    ));
    assert!(app.prompt.is_none());
    assert!(rx.try_recv().is_err());
}

#[test]
fn check_can_retry_and_offers_the_full_installer_without_a_matching_delta() {
    let (mut app, _rx) = client();
    step(&mut app, Msg::Prefs);
    step(&mut app, Msg::Update(Update::Check));
    step(
        &mut app,
        Msg::Update(Update::Checked(Err("offline".into()), false)),
    );
    assert!(matches!(app.updates, Updates::CheckFailed(_)));
    step(&mut app, Msg::Update(Update::Check));
    step(&mut app, Msg::Update(Update::Checked(Ok(None), false)));
    assert!(matches!(app.updates, Updates::Current));
    step(&mut app, Msg::Update(Update::Check));
    step(
        &mut app,
        Msg::Update(Update::Checked(Ok(Some(release(false))), false)),
    );
    assert!(matches!(app.updates.package(), Some(Package::Full)));
    assert!(!app.portable);
    step(&mut app, Msg::Update(Update::Download(Package::Full)));
    assert!(matches!(
        app.updates,
        Updates::Offer(_, Stage::Preparing(Package::Full))
    ));
}

#[test]
fn install_checks_sessions_and_cancel_does_not_turn_quit_into_install() {
    let (mut app, rx) = client();
    let id = connect(&mut app);
    app.execute(id, "sleep 10", true);
    ready(&mut app);
    step(&mut app, Msg::Field(Field::Font, "17".into()));
    step(&mut app, Msg::Update(Update::Install));
    assert!(app.checking.is_none() && !app.error.is_empty());
    step(&mut app, Msg::Field(Field::Font, "15".into()));
    step(&mut app, Msg::Update(Update::Install));
    let probe = rx
        .try_iter()
        .find(|v| v["op"] == "checkForeground")
        .unwrap();
    app.receive(json!({"id":id,"type":"foreground","probe":probe["probe"],"running":true}));
    assert!(
        matches!(&app.prompt, Some(Prompt::Disconnect(Close::Install, reason)) if !reason.is_empty())
    );
    step(&mut app, Msg::Cancel);
    assert!(matches!(app.prompt, Some(Prompt::Prefs)));
    assert!(app.sessions[&id].phase == Phase::Ready);
    step(&mut app, Msg::Update(Update::Install));
    let probe = rx
        .try_iter()
        .find(|v| v["op"] == "checkForeground")
        .unwrap();
    step(&mut app, Msg::Cancel);
    app.receive(json!({"id":id,"type":"foreground","probe":probe["probe"],"running":false}));
    assert!(app.prompt.is_none());
    app.receive(json!({"id":id,"type":"output","text":"\r\n$ "}));
    step(&mut app, Msg::Quit);
    assert_eq!(rx.try_recv().unwrap()["op"], "shutdown");
    assert!(rx.try_recv().is_err());
}

#[test]
fn install_requires_matching_flush_and_retries_failures_without_closing_sessions() {
    let (mut app, rx) = client();
    let id = connect(&mut app);
    ready(&mut app);
    rx.try_iter().for_each(drop);
    let confirm = |app: &mut App| {
        step(app, Msg::Update(Update::Install));
        assert!(matches!(
            app.prompt,
            Some(Prompt::Disconnect(Close::Install, _))
        ));
        assert!(rx.try_recv().is_err());
        step(app, Msg::Submit);
        let command = rx.try_recv().unwrap();
        assert_eq!(command["op"], "prepareUpdateExit");
        command["request"].as_u64().unwrap()
    };
    let ack = |id| json!({"type":"updateExitReady","request":id});
    let canceled = confirm(&mut app);
    app.cancel();
    step(&mut app, Msg::Prefs);
    let first = confirm(&mut app);
    app.finish_update_exit(&ack(canceled), |_| panic!("canceled update"));
    app.receive(json!({"type":"updateExitFailed","request":first,"text":"disk error"}));
    assert!(!app.updates.busy());
    let second = confirm(&mut app);
    app.finish_update_exit(&ack(second), |_| anyhow::bail!("launch failed"));
    assert!(matches!(
        app.updates,
        Updates::Offer(_, Stage::Ready { error: Some(_), .. })
    ));
    assert!(app.sessions[&id].phase == Phase::Ready && app.tasks.is_empty());
    let third = confirm(&mut app);
    app.finish_update_exit(&ack(third), |_| Ok(()));
    app.finish_update_exit(&ack(third), |_| panic!("duplicate launch"));
    assert!(matches!(app.updates, Updates::Offer(_, Stage::Launched)));
    assert_eq!(app.tasks.len(), 1);
}

#[test]
fn update_layout_with_release_notes_and_fallback_in_both_languages() {
    let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    for language in [Language::English, Language::Chinese] {
        let (mut app, _rx) = client_in(language);
        let mut cache = Cache::new();
        app.size = Size::new(900., 598.);
        step(&mut app, Msg::Prefs);
        app.portable = cfg!(windows);
        app.updates = Updates::Offer(release(true), Stage::Available);
        draw(&mut app, &mut renderer, &mut cache, "update-available");
        app.updates = Updates::Offer(release(true), Stage::Failed(Package::Delta, "test".into()));
        draw(&mut app, &mut renderer, &mut cache, "update-fallback");
    }
}
