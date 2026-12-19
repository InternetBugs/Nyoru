#![cfg_attr(windows, windows_subsystem = "windows")]

mod backend;

use backend::Backend;
use serde_json::Value;
use std::sync::LazyLock;
use tauri::{WebviewWindowBuilder, webview::NewWindowResponse};

static BACKEND: LazyLock<Backend> = LazyLock::new(|| {
    let demo = std::env::args_os().skip(1).any(|arg| arg == "--demo");
    let home = std::path::absolute(nyoru_protocol::default_home()).expect("Invalid Nyoru home");
    Backend::new(home, demo)
});

#[tauri::command]
async fn nyoru_rpc(request: Value) -> Result<Value, String> {
    BACKEND.rpc(request).await
}

// The custom-protocol origin differs per platform; Linux and Windows use the
// http form. macOS uses the app bundle scheme.
#[cfg(target_os = "macos")]
const ORIGIN: &str = "tauri://localhost";
#[cfg(not(target_os = "macos"))]
const ORIGIN: &str = "http://tauri.localhost";

// Desktop-only local terminal capability bit for the web layer. Windows ships
// PowerShell/WSL; other platforms offer a plain login shell.
#[cfg(target_os = "windows")]
const SHELLS: &str = "window.__NYORU_SHELLS__=['powershell','wsl'];";
#[cfg(not(target_os = "windows"))]
const SHELLS: &str = "window.__NYORU_SHELLS__=['login'];";

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            // Start concurrently with WebView2. The first RPC waits on the same startup lock.
            tauri::async_runtime::spawn(async {
                let _ = BACKEND.ensure_running().await;
            });
            let mut window = app.config().app.windows[0].clone();
            if BACKEND.is_demo() {
                window.title.push_str(" · 演示");
            }
            WebviewWindowBuilder::from_config(app, &window)?
                // Fixed profile directory: the webview stays isolated from the
                // platform-shared browser profile state on every OS.
                .data_directory(BACKEND.home.join("webview"))
                .initialization_script(SHELLS)
                .on_navigation(|url| url.origin().ascii_serialization() == ORIGIN)
                .on_new_window(|_, _| NewWindowResponse::Deny)
                .build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![nyoru_rpc])
        .run(tauri::generate_context!())
        .expect("Nyoru desktop could not start");
}
