//! Per-user Windows settings for the packaged application.
use std::{env, os::windows::process::CommandExt, process::Command};

const SCHEME: &str = r"HKCU\Software\Classes\nyoru";
const COMMAND: &str = r"HKCU\Software\Classes\nyoru\shell\open\command";
const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const LABEL: &str = "Nyoru Desktop";

fn registry(args: &[&str]) -> Result<bool, String> {
    let exe = env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .ok_or("找不到 Windows 系统目录")?
        .join("System32")
        .join("reg.exe");
    let output = Command::new(exe)
        .args(args)
        .creation_flags(super::CREATE_NO_WINDOW)
        .output()
        .map_err(|_| "无法访问当前用户的注册表")?;
    Ok(output.status.success())
}

fn change(args: &[&str]) -> Result<(), String> {
    if registry(args)? {
        Ok(())
    } else {
        Err("无法更新当前用户的启动设置".into())
    }
}

pub(super) fn configure(action: &str) -> Result<String, String> {
    let exe = env::current_exe().map_err(|_| "找不到桌面程序")?;
    if !exe
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("Nyoru Desktop.exe"))
        || env::var_os("NYORU_HOME").is_some()
    {
        return Ok("{}".into());
    }
    let path = exe.to_str().ok_or("程序路径包含无效字符")?;
    let quoted = format!("\"{path}\"");
    let own = registry(&["query", SCHEME, "/v", "NyoruDesktop"])?;
    match action {
        "status" => {}
        "autostart" => change(&["add", RUN, "/v", LABEL, "/d", &quoted, "/f"])?,
        "manual" => change(&["delete", RUN, "/v", LABEL, "/f"])?,
        "register" => {
            if !own && registry(&["query", SCHEME])? {
                return Err("nyoru 链接已由其他应用注册".into());
            }
            change(&["add", SCHEME, "/v", "NyoruDesktop", "/d", "1", "/f"])?;
            change(&["add", SCHEME, "/ve", "/d", "URL:Nyoru", "/f"])?;
            change(&[
                "add",
                COMMAND,
                "/ve",
                "/d",
                &format!("{quoted} \"%1\""),
                "/f",
            ])?;
            change(&["add", SCHEME, "/v", "URL Protocol", "/d", "", "/f"])?;
        }
        "unregister" if own => change(&["delete", SCHEME, "/f"])?,
        _ => return Err("无法识别启动设置".into()),
    }
    Ok(serde_json::json!({
        "available":true,
        "autostart":registry(&["query",RUN,"/v",LABEL])?,
        "links":registry(&["query",SCHEME,"/v","NyoruDesktop"])? && registry(&["query",SCHEME,"/v","URL Protocol"])?
    }).to_string())
}
