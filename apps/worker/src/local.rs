//! 本地终端：不依赖 SSH 主机的 PowerShell / WSL / 默认 shell PTY 会话。
//! 输出由专用线程泵入通道，Session::pump 把它与 SSH Shell 接到同一条渲染路径。

use crate::session::Pty;
use anyhow::{Result, ensure};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;

const READ_CHUNK: usize = 8192;
/// ConPTY（以及个别 shell）在启动和 resize 后发出光标位置查询并阻塞等待回应。
/// 查询最多 4 字节，可能跨块到达；回应固定位置 1;1。
const DSR_QUERY: &[u8; 4] = b"\x1b[6n";
const DSR_REPLY: &[u8; 6] = b"\x1b[1;1R";

pub struct LocalPty {
    /// Option 让看护线程能在进程退出后取走并 drop master：ConPTY 的读端在
    /// ClosePseudoConsole 之前不会 EOF，不拆除它会话就永远不会结束。
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    output: mpsc::Receiver<Vec<u8>>,
    /// 未匹配完的查询尾巴，用于跨块的 ESC[6n 检测。
    pending: Vec<u8>,
}

/// 打开一个本地 PTY 并解析 shell。返回终端与用于会话列表的标题。
/// 进程创建和 ConPTY 初始化是同步调用，放在阻塞线程上执行。
pub async fn open(shell: &str, cols: u16, rows: u16) -> Result<(LocalPty, String)> {
    ensure!(
        matches!(shell, "powershell" | "wsl" | "default"),
        "INVALID_ARGUMENT"
    );
    ensure!(cols > 0 && rows > 0, "INVALID_ARGUMENT");
    let shell = shell.to_owned();
    tokio::task::spawn_blocking(move || start(&shell, cols, rows))
        .await
        .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))?
}

fn start(shell: &str, cols: u16, rows: u16) -> Result<(LocalPty, String)> {
    let program = resolve(shell)?;
    let title = program
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| shell.to_owned());
    // CommandBuilder 默认继承 worker 的工作目录和环境变量。
    let command = CommandBuilder::new(&program);
    let size = PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    };
    let pair = native_pty_system()
        .openpty(size)
        .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))?;
    let child = pair
        .slave
        .spawn_command(command)
        .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))?;
    // 释放从端，让子进程退出时读端能收到 EOF。
    drop(pair.slave);
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))?;
    let (tx, rx) = mpsc::channel(128);
    let child = Arc::new(Mutex::new(child));
    let master = Arc::new(Mutex::new(Some(pair.master)));
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buf = [0u8; READ_CHUNK];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    // 通道满时阻塞读线程，形成对 PTY 输出的背压。
                    if tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    // 进程退出看护：轮询 try_wait 只短暂持锁，不挡 close 的 kill/wait。
    std::thread::spawn({
        let child = Arc::clone(&child);
        let master = Arc::clone(&master);
        move || {
            while matches!(child.lock().unwrap().try_wait(), Ok(None)) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            // 留一个排空窗口，尽量送达退出前的最后输出，再拆掉伪终端。
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(master.lock().unwrap().take());
        }
    });
    Ok((
        LocalPty {
            master,
            writer: Arc::new(Mutex::new(writer)),
            child,
            output: rx,
            pending: vec![],
        },
        title,
    ))
}

/// 按 PATH 查找可执行文件。Windows 补 .exe 后缀。
fn find(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let path = std::env::var_os("PATH")?;
    let sep = if cfg!(windows) { ';' } else { ':' };
    for dir in path.to_string_lossy().split(sep) {
        let candidate = PathBuf::from(dir).join(&file);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// shell 解析：powershell → pwsh 优先 fallback powershell.exe；wsl → wsl.exe；
/// default → Windows 上 PowerShell、Linux 上 $SHELL（缺省 /bin/bash）。
fn resolve(shell: &str) -> Result<PathBuf> {
    #[cfg(windows)]
    {
        match shell {
            "powershell" | "default" => find("pwsh")
                .or_else(|| find("powershell"))
                .ok_or_else(|| anyhow::anyhow!("SHELL_NOT_FOUND")),
            _ => find("wsl").ok_or_else(|| anyhow::anyhow!("SHELL_NOT_FOUND")),
        }
    }
    #[cfg(not(windows))]
    {
        match shell {
            "powershell" => find("pwsh")
                .or_else(|| find("powershell"))
                .ok_or_else(|| anyhow::anyhow!("SHELL_NOT_FOUND")),
            "wsl" => bail_not_supported(),
            _ => Ok(PathBuf::from(
                std::env::var("SHELL")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "/bin/bash".into()),
            )),
        }
    }
}

#[cfg(not(windows))]
fn bail_not_supported() -> Result<PathBuf> {
    anyhow::bail!("NOT_SUPPORTED")
}

impl LocalPty {
    /// 检测输出流中的 ESC[6n 光标查询，返回是否需要回应。
    fn scan_query(&mut self, chunk: &[u8]) -> bool {
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(chunk);
        let mut found = false;
        while let Some(at) = buf.windows(4).position(|w| w == DSR_QUERY) {
            buf.drain(..at + DSR_QUERY.len());
            found = true;
        }
        let keep = buf.len().min(DSR_QUERY.len() - 1);
        self.pending = buf[buf.len() - keep..].to_vec();
        found
    }
}

impl Pty for LocalPty {
    async fn recv(&mut self) -> Option<Vec<u8>> {
        let chunk = self.output.recv().await?;
        if self.scan_query(&chunk) {
            let _ = self.write(DSR_REPLY).await;
        }
        Some(chunk)
    }

    async fn write(&mut self, data: &[u8]) -> Result<()> {
        let writer = self.writer.clone();
        let data = data.to_vec();
        tokio::task::spawn_blocking(move || {
            writer
                .lock()
                .unwrap()
                .write_all(&data)
                .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))
        })
        .await
        .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))?
    }

    async fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        let master = self.master.clone();
        tokio::task::spawn_blocking(move || {
            let guard = master.lock().unwrap();
            let Some(master) = guard.as_ref() else {
                anyhow::bail!("LOCAL_PTY_FAILED")
            };
            master
                .resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))
        })
        .await
        .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))?
    }

    async fn close(&mut self) -> Result<()> {
        let child = self.child.clone();
        tokio::task::spawn_blocking(move || {
            let mut child = child.lock().unwrap();
            // portable-pty 0.9.0 在 Windows 上反转 kill 的成败结果（wezterm#8338），
            // 因此不采信 kill 的返回值，以 wait 拿到的退出结果为准。
            let _ = child.kill();
            child
                .wait()
                .map(|_| ())
                .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))
        })
        .await
        .map_err(|_| anyhow::anyhow!("LOCAL_PTY_FAILED"))?
    }
}
