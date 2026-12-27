use super::*;

#[test]
fn queued_dialog_events_cannot_answer_the_next_authentication_prompt() {
    let (mut app, rx) = client();
    let first = connect(&mut app);
    let second = connect(&mut app);
    app.receive(json!({"type":"needSecret","id":first}));
    app.receive(json!({"type":"hostKey","id":second}));
    let id = app.prompt_id;
    let from_first = |msg| Msg::Dialog(id, Box::new(msg));
    step(&mut app, from_first(Msg::Submit));
    step(
        &mut app,
        from_first(Msg::Field(Field::Secret, "late".into())),
    );
    step(&mut app, from_first(Msg::Submit));
    assert!(matches!(app.prompt, Some(Prompt::Trust(i, _)) if i == second));
    assert!(app.login.secret.is_empty());
    assert!(!rx.try_iter().any(|m| m["op"] == "trust"));
    let id = app.prompt_id;
    step(&mut app, Msg::Dialog(id, Box::new(Msg::Submit)));
    let trust = rx.try_recv().unwrap();
    assert_eq!(trust["op"], "trust");
    assert_eq!(trust["id"], second);
}

#[test]
fn private_key_picker_only_updates_its_original_unchanged_form() {
    let (mut app, rx) = client();
    let browse = |app: &mut App| {
        step(app, Msg::Browse("selectKey"));
        let command = rx.try_recv().unwrap();
        assert_eq!(command["op"], "selectKey");
        command["request"].as_u64().unwrap()
    };
    let picked = |request| json!({"type":"key","request":request,"path":"selected"});
    step(&mut app, Msg::New);
    step(&mut app, Msg::Auth(AuthMethod::PrivateKey));
    let first = browse(&mut app);
    step(&mut app, Msg::Cancel);
    step(&mut app, Msg::New);
    step(&mut app, Msg::Auth(AuthMethod::PrivateKey));
    let second = browse(&mut app);
    app.receive(picked(first));
    assert!(app.login.key_path.is_empty());
    step(&mut app, Msg::Field(Field::KeyPath, "manual".into()));
    app.receive(picked(second));
    assert_eq!(app.login.key_path, "manual");
    let third = browse(&mut app);
    step(&mut app, Msg::Auth(AuthMethod::Password));
    step(&mut app, Msg::Auth(AuthMethod::PrivateKey));
    app.receive(picked(third));
    assert_eq!(app.login.key_path, "manual");
    let latest = browse(&mut app);
    app.receive(picked(latest));
    assert_eq!(app.login.key_path, "selected");
}

#[test]
fn login_modes_clear_secrets_and_keep_the_selected_method_on_duplicate() {
    let (mut app, rx) = client();
    step(&mut app, Msg::New);
    assert_eq!(app.login.auth_method, AuthMethod::Password);
    step(
        &mut app,
        Msg::Field(Field::Host, "build.example.org".into()),
    );
    step(&mut app, Msg::Field(Field::Secret, "test-only".into()));
    step(&mut app, Msg::Switch(Toggle::Remember, true));
    step(&mut app, Msg::Auth(AuthMethod::PrivateKey));
    assert!(app.login.secret.is_empty() && !app.login.remember);
    assert!(app.build_profile().is_err());
    step(&mut app, Msg::Field(Field::KeyPath, "id_ed25519".into()));
    step(
        &mut app,
        Msg::Field(Field::Secret, "test-passphrase".into()),
    );
    assert_eq!(app.build_profile().unwrap().key_path, "id_ed25519");
    step(&mut app, Msg::Auth(AuthMethod::Agent));
    step(&mut app, Msg::Switch(Toggle::Remember, true));
    assert!(app.login.secret.is_empty() && !app.login.remember);
    assert!(app.build_profile().unwrap().key_path.is_empty());
    step(&mut app, Msg::Submit);
    let id = app.active;
    app.receive(json!({"id":id,"type":"ready"}));
    step(&mut app, Msg::TabAction(id, TabAction::Duplicate));
    let connects: Vec<_> = rx.try_iter().filter(|m| m["op"] == "connect").collect();
    assert_eq!(connects.len(), 2);
    for cmd in connects {
        assert_eq!(cmd["profile"]["authMethod"], "agent");
        assert_eq!(cmd["profile"]["keyPath"], "");
        assert_eq!(cmd["password"], "");
        assert_eq!(cmd["rememberPassword"], false);
    }
}

#[test]
fn edit_restores_the_selected_method_and_challenges_do_not_reuse_answers() {
    let (mut app, rx) = client();
    app.profiles[0].auth_method = AuthMethod::Agent;
    step(&mut app, Msg::Edit(0));
    assert_eq!(app.login.auth_method, AuthMethod::Agent);
    step(&mut app, Msg::Auth(AuthMethod::Interactive));
    step(&mut app, Msg::Submit);
    let edit = rx.try_iter().find(|m| m["op"] == "editProfile").unwrap();
    assert_eq!(edit["profile"]["authMethod"], "interactive");
    app.receive(json!({"type":"profiles","profiles":[edit["profile"]]}));
    step(&mut app, Msg::Quick(0));
    let id = app.active;
    assert_eq!(
        app.sessions[&id].profile.auth_method,
        AuthMethod::Interactive
    );
    for (question, answer) in [("Password", "pass"), ("Code", "00123")] {
        app.receive(json!({"type":"needSecret","id":id,"reason":question}));
        assert!(matches!(&app.prompt, Some(Prompt::Password(_, reason)) if reason==question));
        assert!(app.login.secret.is_empty());
        step(&mut app, Msg::Switch(Toggle::Remember, true));
        step(&mut app, Msg::Field(Field::Secret, answer.to_owned()));
        step(&mut app, Msg::Submit);
        let reply = rx.try_iter().find(|m| m["op"] == "provideSecret").unwrap();
        assert_eq!(reply["password"], answer);
        assert_eq!(reply["rememberPassword"], false);
        assert!(app.login.secret.is_empty());
    }
}

#[test]
fn an_old_password_tab_cannot_restore_its_profile_from_the_login_prompt() {
    for method in [
        AuthMethod::Agent,
        AuthMethod::Interactive,
        AuthMethod::PrivateKey,
        AuthMethod::Password,
    ] {
        let (mut app, rx) = client();
        step(&mut app, Msg::Quick(0));
        let id = app.active;
        let mut current = app.profiles[0].clone();
        current.name = "New label".into();
        current.auth_method = method;
        if method == AuthMethod::PrivateKey {
            current.key_path = "id_ed25519".into();
        }
        app.receive(json!({"type":"profiles","profiles":[current]}));
        app.receive(json!({"type":"needSecret","id":id}));
        let may_save = method == AuthMethod::Password;
        assert_eq!(app.can_remember_password(&app.sessions[&id]), may_save);
        step(&mut app, Msg::Switch(Toggle::Remember, true));
        step(&mut app, Msg::Submit);
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(!sent.iter().any(|m| m["op"] == "profile"));
        assert!(
            sent.iter()
                .any(|m| m["op"] == "provideSecret" && m["rememberPassword"] == may_save)
        );
        assert_eq!(app.profiles[0], current);
    }
}

#[test]
fn authentication_layout_without_window() {
    let mut renderer = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    for language in [Language::English, Language::Chinese] {
        let (mut app, _rx) = client_in(language);
        let mut cache = Cache::new();
        app.size = Size::new(900., 598.);
        step(&mut app, Msg::New);
        step(
            &mut app,
            Msg::Field(Field::Name, tr("开发环境", "Development").into()),
        );
        step(
            &mut app,
            Msg::Field(Field::Host, "build.example.org".into()),
        );
        step(&mut app, Msg::Field(Field::User, "ops".into()));
        step(&mut app, Msg::Auth(AuthMethod::PrivateKey));
        draw(&mut app, &mut renderer, &mut cache, "auth-key");
        step(&mut app, Msg::Auth(AuthMethod::Agent));
        draw(&mut app, &mut renderer, &mut cache, "auth-methods");
        step(&mut app, Msg::Auth(AuthMethod::Interactive));
        step(&mut app, Msg::Submit);
        app.receive(json!({"type":"needSecret","id":app.active,"reason":"Verification code"}));
        draw(&mut app, &mut renderer, &mut cache, "auth-challenge");
    }
}
