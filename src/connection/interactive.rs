use super::{Emit, SecretPrompt, Server, WAIT, ask_secret};
use crate::i18n::tr;
use anyhow::{Context, Result, bail, ensure};
use russh::client::{Handle, KeyboardInteractiveAuthResponse as Reply, Prompt};
use tokio::time::timeout;
use zeroize::Zeroizing;

const MAX_ROUNDS: usize = 8;
const MAX_QUESTIONS: usize = 8;
const MAX_ANSWER_BYTES: usize = 4096;

pub(super) async fn authenticate(
    session: &mut Handle<Server>,
    user: &str,
    prompt: &SecretPrompt,
    emit: &Emit,
) -> Result<()> {
    let mut reply = exchange(session.authenticate_keyboard_interactive_start(user, None)).await?;
    let mut rounds = 0;
    let mut remaining = MAX_QUESTIONS;
    loop {
        match reply {
            Reply::Success => return Ok(()),
            Reply::Failure {
                partial_success: true,
                ..
            } => bail!(tr(
                "服务器还要求其他认证方式",
                "The server requires another authentication method"
            )),
            Reply::Failure { .. } => bail!(tr(
                "键盘交互认证失败，请检查应答或服务器允许的认证方式",
                "Keyboard-interactive authentication failed. Check your answers and the methods allowed by the server."
            )),
            Reply::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                rounds += 1;
                ensure!(
                    rounds <= MAX_ROUNDS && prompts.len() <= remaining,
                    tr("交互认证请求过多", "Too many authentication challenges")
                );
                remaining -= prompts.len();
                let answers = respond(&name, &instructions, &prompts, prompt, emit).await?;
                reply =
                    exchange(session.authenticate_keyboard_interactive_respond(answers)).await?;
            }
        }
    }
}

// Bound network waits separately from the user's time to enter each answer.
async fn exchange(request: impl Future<Output = Result<Reply, russh::Error>>) -> Result<Reply> {
    timeout(WAIT, request)
        .await
        .context(tr(
            "交互认证超时",
            "Keyboard-interactive authentication timed out",
        ))?
        .map_err(|_| {
            anyhow::anyhow!(tr(
                "交互认证连接中断",
                "Keyboard-interactive authentication interrupted"
            ))
        })
}

fn label(value: &str, limit: usize) -> String {
    let mut text = String::new();
    for (index, ch) in value.chars().enumerate() {
        if index == limit {
            text.push('…');
            break;
        }
        match ch {
            '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}' => {}
            c if c.is_control() || c.is_whitespace() => {
                if !text.is_empty() && !text.ends_with(' ') {
                    text.push(' ');
                }
            }
            _ => text.push(ch),
        }
    }
    text.truncate(text.trim_end().len());
    text
}

async fn respond(
    name: &str,
    instructions: &str,
    questions: &[Prompt],
    prompt: &SecretPrompt,
    emit: &Emit,
) -> Result<Vec<String>> {
    let name = label(name, 32);
    let instructions = label(instructions, 96);
    let context = [name.as_str(), instructions.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    if questions.is_empty() && !context.is_empty() {
        emit(serde_json::json!({"type":"notice", "text":context}));
    }
    let mut answers = Zeroizing::new(Vec::with_capacity(questions.len()));
    for question in questions {
        // russh expects an empty answer for an empty prompt. Never echo credentials,
        // even if the server allows it, and never pass them to the password store.
        if question.prompt.is_empty() {
            answers.push(String::new());
            continue;
        }
        let mut reason = label(&question.prompt, 128);
        if reason.is_empty() {
            reason.push_str(tr("请输入应答", "Enter a response"));
        }
        if !context.is_empty() && context != reason {
            reason.push_str(" · ");
            reason.push_str(&context);
        }
        let (mut answer, _) = ask_secret(prompt, emit, &reason).await?;
        ensure!(
            answer.len() <= MAX_ANSWER_BYTES && !answer.chars().any(char::is_control),
            tr(
                "应答过长或包含控制字符",
                "Response is too long or contains control characters"
            )
        );
        answers.push(std::mem::take(&mut *answer));
    }
    // Keep pending answers zeroized on cancellation until russh takes ownership.
    Ok(std::mem::take(&mut *answers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn question(text: &str) -> Prompt {
        Prompt {
            prompt: text.into(),
            echo: false,
        }
    }

    #[test]
    fn server_labels_are_single_line_and_bounded() {
        assert_eq!(label(" \t密码\r\n\u{202e}OTP\0", 32), "密码 OTP");
        assert_eq!(label("验证码", 2), "验证…");
    }

    #[tokio::test]
    async fn zero_questions_do_not_request_input() {
        let prompt = SecretPrompt::default();
        let emit: Emit = Arc::new(|_| panic!("unexpected input request"));
        assert!(
            respond("", "", &[], &prompt, &emit)
                .await
                .unwrap()
                .is_empty()
        );
        let answers = respond("", "", &[question("")], &prompt, &emit)
            .await
            .unwrap();
        assert_eq!(answers, [""]);
    }

    #[tokio::test]
    async fn invalid_answer_is_not_in_the_error() {
        let prompt = SecretPrompt::default();
        let pending = prompt.clone();
        let emit: Emit = Arc::new(move |_| {
            let tx = pending.lock().unwrap().take().unwrap();
            assert!(
                tx.send((Zeroizing::new("secret-test\n".into()), false))
                    .is_ok()
            );
        });
        let err = respond("", "", &[question("OTP")], &prompt, &emit)
            .await
            .unwrap_err();
        assert!(!format!("{err:#}").contains("secret-test"));
        assert!(prompt.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn each_question_has_its_own_response_in_wire_order() {
        let prompt = SecretPrompt::default();
        let pending = prompt.clone();
        let emit: Emit = Arc::new(move |event| {
            assert_eq!(event["type"], "needSecret");
            let value = match event["reason"].as_str().unwrap() {
                "Password · SSH" => " pass ",
                "OTP · SSH" => "001234",
                _ => panic!("unexpected question"),
            };
            let tx = pending.lock().unwrap().take().unwrap();
            assert!(tx.send((Zeroizing::new(value.to_owned()), true)).is_ok());
        });
        let questions = [question("Password"), question(""), question("OTP")];
        let answers = respond("SSH", "", &questions, &prompt, &emit)
            .await
            .unwrap();
        assert_eq!(answers, [" pass ", "", "001234"]);
        assert!(prompt.lock().unwrap().is_none());
    }
}
