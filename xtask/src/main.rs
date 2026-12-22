//! Development tools. Never fall back to the preview data directory.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use nyoru_protocol::{call, owner_token, private_dir, worker_alive};
use serde_json::json;
use tokio::{
    process::Command as AsyncCommand,
    time::{sleep, timeout},
};

const USAGE: &str = "cargo xtask doctor | web | desktop [--build-only] | server [--smoke]
              check <web|api|nsh|desktop|a02|b02|b10|restore|Rust 包名>";

fn run(cmd: &mut Command) -> Result<()> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let result = cmd.status().with_context(|| format!("无法启动 {name}"))?;
    ensure!(result.success(), "{name} 退出，{result}");
    Ok(())
}

fn pnpm(script: &str) -> Result<()> {
    // pnpm on Windows may be a .cmd shim. A pnpm script also supplies the JS entry point.
    let mut cmd = match env::var_os("npm_execpath").map(PathBuf::from) {
        Some(path) if path.extension().is_some_and(|s| s == "cjs" || s == "js") => {
            let mut node = Command::new("node");
            node.arg(path);
            node
        }
        _ => Command::new("pnpm"),
    };
    run(cmd.arg(script))
}

fn backend() -> Result<()> {
    run(Command::new("cargo")
        .env("CARGO_TARGET_DIR", env::current_dir()?.join("target"))
        .args([
            "build",
            "--locked",
            "-p",
            "nyoru-worker",
            "-p",
            "nyorud",
            "-p",
            "nyoru",
        ]))
}

fn binary(name: &str) -> PathBuf {
    Path::new("target/debug").join(format!("{name}{}", env::consts::EXE_SUFFIX))
}

fn nsh() -> PathBuf {
    #[cfg(windows)]
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        let installed = PathBuf::from(local).join("nsh/bin/nsh.exe");
        if installed.is_file() {
            return installed;
        }
    }
    PathBuf::from("nsh")
}

fn fixture_python() -> PathBuf {
    env::var_os("NYORU_TEST_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new("target/ssh-fixture-venv").join(if cfg!(windows) {
                "Scripts/python.exe"
            } else {
                "bin/python"
            })
        })
}

fn check(scope: &str) -> Result<()> {
    match scope {
        "web" => pnpm("check:web"),
        "api" => pnpm("check:api"),
        "nsh" | "desktop" => run(Command::new(nsh()).args(["check", "apps/client"])),
        "a02" | "b02" | "b10" | "restore" => {
            let python = fixture_python();
            ensure!(
                python.is_file(),
                "请按 tests/fixtures/README.md 准备夹具或指定 NYORU_TEST_PYTHON"
            );
            if scope == "b10" {
                run(Command::new("cargo").args([
                    "build",
                    "--locked",
                    "--target-dir",
                    "target/mesh-fixture",
                    "-p",
                    "nyoru-worker",
                    "-p",
                    "nyorud",
                    "-p",
                    "nyoru",
                    "--features",
                    "nyoru-worker/mesh-fixture",
                ]))?;
            } else {
                backend()?;
            }
            let case = match scope {
                "a02" => "agent_check",
                "b02" => "lost_reply",
                "restore" => "restore_ssh",
                _ => "exclusive",
            };
            run(Command::new(python)
                .args(["-I", "-B"])
                .arg(format!("tests/integration/{case}.py")))
        }
        name if name.starts_with("nyoru")
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') =>
        {
            run(Command::new("cargo").args(["test", "--locked", "-p", name]))
        }
        _ => bail!(USAGE),
    }
}

fn desktop(root: &Path, build_only: bool) -> Result<()> {
    backend()?;
    let client = nsh();
    if build_only {
        return run(Command::new(client).args(["build", "apps/client"]));
    }
    let home = root.join("desktop-nsh");
    private_dir(&home)?;
    let mut cmd = Command::new(client);
    cmd.args(["run", "apps/client", "--target", env::consts::OS])
        .env("NYORU_HOME", home)
        .env(
            "NYORU_SERVICE_DIR",
            env::current_dir()?.join("target/debug"),
        )
        .env_remove("NYORU_TOKEN");
    run(&mut cmd)
}

async fn server(home: &Path, smoke: bool) -> Result<()> {
    backend()?;
    private_dir(home)?;
    ensure!(!worker_alive(home).await, "已有开发 Worker 正在运行");
    let spawn = |name| {
        AsyncCommand::new(binary(name))
            .arg("--data-dir")
            .arg(home)
            .env_remove("NYORU_TOKEN")
            .kill_on_drop(true)
            .spawn()
    };
    let mut worker = spawn("nyoru-worker")?;
    let mut daemon = timeout(Duration::from_secs(15), async {
        loop {
            ensure!(worker.try_wait()?.is_none(), "Worker 启动失败");
            if owner_token(home).is_ok() && worker_alive(home).await {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let token = owner_token(home)?;
        let mut daemon = spawn("nyorud")?;
        loop {
            ensure!(daemon.try_wait()?.is_none(), "Daemon 启动失败");
            if let Ok(reply) = call(home, &token, json!({"op":"whoami"})).await {
                ensure!(reply["data"]["local"] == true, "开发实例身份不匹配");
                return Ok::<_, anyhow::Error>(daemon);
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("后台启动超时")??;
    println!("开发后台已就绪，仅启用本机 IPC");
    if !smoke {
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            status = daemon.wait() => ensure!(status?.success(), "Daemon 异常退出"),
            status = worker.wait() => ensure!(status?.success(), "Worker 异常退出"),
        }
    }
    for child in [&mut daemon, &mut worker] {
        if child.try_wait()?.is_none() {
            child.kill().await?;
        }
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    env::set_current_dir(repo)?;
    let root = repo.join(".nyoru-dev");
    let input: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = input.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["help" | "--help"] => println!("{USAGE}"),
        ["doctor"] => {
            for name in ["rustc", "cargo", "node"] {
                run(Command::new(name).arg("--version"))?;
            }
            pnpm("--version")?;
            println!("平台 {} {}", env::consts::OS, env::consts::ARCH);
            println!(
                "Web 产物 {}，SSH 测试解释器 {}",
                Path::new("apps/web/dist/index.html").is_file(),
                fixture_python().is_file()
            );
        }
        ["check", scope] => check(scope)?,
        ["web"] => pnpm("dev:web")?,
        ["desktop"] => desktop(&root, false)?,
        ["desktop", "--build-only"] => desktop(&root, true)?,
        ["server"] => server(&root.join("server"), false).await?,
        ["server", "--smoke"] => {
            let home = env::temp_dir().join(format!("nyoru-smoke-{}", uuid::Uuid::new_v4()));
            private_dir(&home)?;
            let result = server(&home, true).await;
            fs::remove_dir_all(&home)?;
            result?;
        }
        _ => bail!(USAGE),
    }
    Ok(())
}
