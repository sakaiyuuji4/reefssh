#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod components;
mod connection;
mod files;
mod hub;
#[cfg(test)]
mod integration_tests;
mod metrics;
mod store;

use anyhow::{Context, Result};
use connection::Emit;
use serde_json::json;
use std::{
    cell::RefCell,
    sync::{Arc, Mutex},
    time::Duration,
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Icon, WindowBuilder},
};
#[cfg(windows)]
use wry::WebViewBuilderExtWindows;
use wry::{WebContext, WebViewBuilder};

fn document() -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    let mut hashes = Vec::new();
    let css = concat!(
        include_str!("../ui/vendor/xterm.css"),
        "\n",
        include_str!("../ui/style.css"),
        "\n",
        include_str!("../ui/processes.css"),
        "\n",
        include_str!("../ui/commands.css"),
        "\n",
        include_str!("../ui/start.css"),
        "\n",
        include_str!("../ui/components.css")
    );
    let js = [
        include_str!("../ui/vendor/xterm.js"),
        include_str!("../ui/vendor/addon-fit.js"),
        include_str!("../ui/vendor/addon-search.js"),
        include_str!("../ui/vendor/icons.js"),
        include_str!("../ui/monitor.js"),
        include_str!("../ui/explorer.js"),
        include_str!("../ui/processes.js"),
        include_str!("../ui/commands.js"),
        include_str!("../ui/components.js"),
        include_str!("../ui/app.js"),
    ]
    .into_iter()
    .map(|code| {
        let script = format!("\n{}\n", code.replace("\r\n", "\n"));
        hashes.push(format!(
            "'sha256-{}'",
            STANDARD.encode(Sha256::digest(script.as_bytes()))
        ));
        format!("<script>{script}</script>")
    })
    .collect::<String>();
    include_str!("../ui/index.html")
        .replace("SCRIPT_HASHES", &hashes.join(" "))
        .replace("/*STYLE*/", css)
        .replace("<!--BODY-->", include_str!("../ui/layout.html"))
        .replace("<!--SCRIPT-->", &js)
}

fn run() -> Result<()> {
    // macOS app bundles can be read-only and may be moved between launches.
    #[cfg(target_os = "macos")]
    let dir = dirs::data_local_dir()
        .context("找不到本地应用支持目录")?
        .join("ReefSSH");
    #[cfg(not(target_os = "macos"))]
    let dir = std::env::current_exe()?
        .parent()
        .context("程序路径无效")?
        .join("HarborData");
    std::fs::create_dir_all(&dir).context("无法创建 ReefSSH 数据目录，请检查写入权限")?;
    let store = Arc::new(Mutex::new(store::Store::load(
        dir.join("connections.json"),
    )?));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()?;
    let event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let emit: Emit = Arc::new(move |data| {
        // Serialize large directory and process listings on their worker.
        // JSON.parse treats all remote filenames as data.
        let event = if data["type"] == "localPlugin" {
            let Ok(script) = components::install_script(&data) else {
                return;
            };
            script
        } else if data["type"] == "quit" {
            String::new()
        } else {
            let s = serde_json::to_string(&data.to_string()).expect("string serialization");
            format!("window.receive(JSON.parse({s}))")
        };
        let _ = proxy.send_event(event);
    });
    let hub = RefCell::new(hub::Hub::new(store, emit.clone(), runtime.handle().clone()));
    let icon = Icon::from_rgba(include_bytes!("../ui/icon.rgba").to_vec(), 64, 64)?;
    let window = WindowBuilder::new()
        .with_title("ReefSSH")
        .with_window_icon(Some(icon))
        .with_inner_size(LogicalSize::new(1440.0, 908.0))
        .with_min_inner_size(LogicalSize::new(900.0, 598.0))
        .with_visible(false)
        .build(&event_loop)?;
    if let Some(m) = window.current_monitor() {
        let size = m.size().to_logical::<f64>(m.scale_factor());
        if size.height < 970.0 || size.width < 1470.0 {
            window.set_maximized(true);
        }
    }
    let mut ctx = WebContext::new(Some(dir.join("WebView")));
    let builder = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_custom_protocol("harbor".into(), |_, req| {
            let valid = req.uri().host() == Some("localhost") && req.uri().path() == "/";
            wry::http::Response::builder()
                .status(if valid { 200 } else { 404 })
                .header("Content-Type", "text/html; charset=utf-8")
                .header("Cache-Control", "no-store")
                .header("X-Content-Type-Options", "nosniff")
                .body(std::borrow::Cow::Owned(if valid {
                    document().into_bytes()
                } else {
                    vec![]
                }))
                .unwrap()
        })
        .with_url("harbor://localhost/")
        .with_devtools(false)
        .with_navigation_handler(|url| {
            matches!(
                url.as_str(),
                "https://harbor.localhost/" | "harbor://localhost/"
            )
        })
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_ipc_handler(move |req| {
            if req.uri() != "https://harbor.localhost/" && req.uri() != "harbor://localhost/" {
                return;
            }
            if req.body() == "quit" {
                emit(json!({"type":"quit"}));
            } else {
                hub.borrow_mut().handle(req.body());
            }
        });
    #[cfg(windows)]
    let builder=builder.with_https_scheme(true).with_browser_accelerator_keys(false)
        .with_default_context_menus(false)
        .with_additional_browser_args("--disable-features=msWebOOUI,msPdfOOUI,AutofillServerCommunication,PasswordManagerOnboarding --disable-background-networking --disable-sync");
    let webview = builder.build(&window)?;
    window.set_visible(true);
    let mut runtime = Some(runtime);
    event_loop.run(move |evt, _, flow| {
        *flow = ControlFlow::Wait;
        match evt {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if webview
                    .evaluate_script(
                        "if(window.askQuit) askQuit();else window.ipc.postMessage('quit')",
                    )
                    .is_err()
                {
                    *flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(script) if script.is_empty() => *flow = ControlFlow::Exit,
            Event::UserEvent(script) => {
                let _ = webview.evaluate_script(&script);
            }
            Event::LoopDestroyed => {
                if let Some(rt) = runtime.take() {
                    rt.shutdown_timeout(Duration::from_millis(250));
                }
            }
            _ => {}
        }
    })
}

fn main() {
    if let Err(e) = run() {
        let _ = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("ReefSSH")
            .set_description(format!("启动失败\n{e:#}"))
            .show();
    }
}
