use crate::{Actor, Host, as_id, invalid, text_field, unix};
use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use nyoru_control::Control;
use nyoru_screen::Screen;
use nyoru_ssh::Shell;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    future::Future,
    io::Write as IoWrite,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

pub const DEMO_HOST: &str = "night-lab";
pub const LOCAL_HOST: &str = "local";
const MAX_INPUT: usize = 64 * 1024;

/// 双向 PTY 流。SSH Shell 与本地 PTY 都实现该接口，pump 只依赖这四条纪律：
/// recv 在 tokio::select! 中可安全取消且返回 None 表示流结束；write 成功仅
/// 代表已排队；resize 调整尺寸；close 终结进程或连接。
pub trait Pty: Send + 'static {
    fn recv(&mut self) -> impl Future<Output = Option<Vec<u8>>> + Send;
    fn write(&mut self, data: &[u8]) -> impl Future<Output = Result<()>> + Send;
    fn resize(&mut self, cols: u16, rows: u16) -> impl Future<Output = Result<()>> + Send;
    fn close(&mut self) -> impl Future<Output = Result<()>> + Send;
}

impl Pty for Shell {
    fn recv(&mut self) -> impl Future<Output = Option<Vec<u8>>> + Send {
        Shell::recv(self)
    }
    fn write(&mut self, data: &[u8]) -> impl Future<Output = Result<()>> + Send {
        Shell::write(self, data)
    }
    fn resize(&mut self, cols: u16, rows: u16) -> impl Future<Output = Result<()>> + Send {
        Shell::resize(self, cols, rows)
    }
    fn close(&mut self) -> impl Future<Output = Result<()>> + Send {
        Shell::close(self)
    }
}

pub fn size(req: &Value) -> Result<(u16, u16)> {
    let cols = req["cols"].as_u64().unwrap_or(120);
    let rows = req["rows"].as_u64().unwrap_or(40);
    ensure!(
        (2..=400).contains(&cols) && (2..=200).contains(&rows),
        "INVALID_ARGUMENT"
    );
    Ok((cols as u16, rows as u16))
}

enum Write {
    Keys(String),
    Size(u16, u16),
    Close,
}
struct Instruction {
    op: Write,
    reply: oneshot::Sender<bool>,
}

struct Display {
    screen: Mutex<Screen>,
    ended: AtomicBool,
    /// 录像旁路（Q41/Q12）：只镜像输出帧，输入从不经过这里。
    recorder: Mutex<Option<Arc<Recorder>>>,
}
impl Display {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            screen: Mutex::new(Screen::new(cols, rows)),
            ended: AtomicBool::new(false),
            recorder: Mutex::new(None),
        }
    }
    fn feed(&self, buf: &[u8]) {
        self.screen.lock().unwrap().feed(buf)
    }
    fn resize(&self, cols: u16, rows: u16) {
        self.screen.lock().unwrap().resize(cols, rows)
    }
    fn seq(&self) -> u64 {
        self.screen.lock().unwrap().seq()
    }
}

/// The session serializes every input until the I/O task has accepted it. This
/// leaves no unvalidated queue behind the controller when a takeover completes.
async fn pump<P: Pty>(mut pty: P, display: Arc<Display>, mut rx: mpsc::Receiver<Instruction>) {
    loop {
        tokio::select! {
            bytes=pty.recv()=>match bytes {
                Some(b)=>{
                    display.feed(&b);
                    if let Some(rec)=display.recorder.lock().unwrap().as_ref() {rec.frame(&b)}
                }
                None=>break,
            },
            instruction=rx.recv()=>{
                let Some(Instruction{op,reply})=instruction else {break};
                let result=match op {
                    Write::Keys(s)=>pty.write(s.as_bytes()).await,
                    Write::Size(c,r)=>pty.resize(c,r).await.map(|_|display.resize(c,r)),
                    Write::Close=>{let _=reply.send(pty.close().await.is_ok());break;}
                };
                let _=reply.send(result.is_ok());
                if result.is_err(){break;}
            }
        }
    }
    display.ended.store(true, Ordering::Release);
}

/// 会话录像（Q41/Q12）：只录输出帧的旁路记录器。frames.jsonl 逐行追加，
/// 写失败仅标记 truncated 并停录，绝不影响会话本身；输入永不落盘。
pub struct Recorder {
    dir: PathBuf,
    out: Mutex<Option<std::fs::File>>,
    seq: AtomicU64,
    truncated: AtomicBool,
    stopped: AtomicBool,
    start: Instant,
}

impl Recorder {
    fn open(home: &Path, id: &str) -> Result<Arc<Self>> {
        let dir = home.join("recordings").join(id);
        std::fs::create_dir_all(&dir).map_err(|_| anyhow::anyhow!("RECORD_FAILED"))?;
        let file =
            std::fs::File::create(dir.join("frames.jsonl")).map_err(|_| anyhow::anyhow!("RECORD_FAILED"))?;
        Ok(Arc::new(Self {
            dir,
            out: Mutex::new(Some(file)),
            seq: AtomicU64::new(0),
            truncated: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            start: Instant::now(),
        }))
    }
    /// 输出帧：{seq,t_ms,data_b64}，t_ms 自录制起点计。
    fn frame(&self, data: &[u8]) {
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let t_ms = self.start.elapsed().as_millis() as u64;
        let line = json!({"seq":seq,"t_ms":t_ms,"data_b64":BASE64.encode(data)}).to_string();
        let mut out = self.out.lock().unwrap();
        match out.as_mut() {
            Some(file) => {
                if writeln!(file, "{line}").is_err() {
                    self.truncated.store(true, Ordering::Release);
                    *out = None;
                }
            }
            None => self.truncated.store(true, Ordering::Release),
        }
    }
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.out.lock().unwrap().take();
    }
    fn frames(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }
    fn truncated(&self) -> bool {
        self.truncated.load(Ordering::Acquire)
    }
    fn dir(&self) -> &Path {
        &self.dir
    }
}

pub struct Session {
    pub id: String,
    pub host: String,
    kind: &'static str,
    title: String,
    created: u64,
    recording: Option<Arc<Recorder>>,
    pub control: Control,
    participants: BTreeSet<String>,
    note: String,
    private: bool,
    display: Arc<Display>,
    writer: Option<mpsc::Sender<Instruction>>,
    pub demo_stage: u8,
    trail: Vec<Value>,
    /// 分支血统：父会话 id 与本会话的分支列表，根会话为 None/空。
    pub parent: Option<String>,
    pub children: Vec<String>,
    /// 当前终端尺寸；resize 后更新，分支按父会话尺寸开屏。
    pub cols: u16,
    pub rows: u16,
}

impl Session {
    pub fn live(pty: impl Pty, host: &Host, actor: &Actor, cols: u16, rows: u16, now: u64) -> Self {
        Self::spawn("ssh", pty, &host.id, &host.name, actor, cols, rows, now, None)
    }
    /// 分支会话：同主机第二条独立 SSH 连接，尺寸沿用父会话，血统记入 parent。
    pub fn branch(
        pty: impl Pty,
        host: &Host,
        actor: &Actor,
        cols: u16,
        rows: u16,
        now: u64,
        parent: &str,
    ) -> Self {
        Self::spawn(
            "ssh",
            pty,
            &host.id,
            &host.name,
            actor,
            cols,
            rows,
            now,
            Some(parent),
        )
    }
    /// 本地会话：host 固定为 LOCAL_HOST，can_host 不含该 ID，实际仅 owner 可见。
    pub fn local(pty: impl Pty, title: &str, actor: &Actor, cols: u16, rows: u16, now: u64) -> Self {
        Self::spawn("local", pty, LOCAL_HOST, title, actor, cols, rows, now, None)
    }
    fn spawn(
        kind: &'static str,
        pty: impl Pty,
        host: &str,
        title: &str,
        actor: &Actor,
        cols: u16,
        rows: u16,
        now: u64,
        parent: Option<&str>,
    ) -> Self {
        let mut s = Self::new(kind, host, title, &actor.id, cols, rows, now, parent);
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(pump(pty, s.display.clone(), rx));
        s.writer = Some(tx);
        s
    }
    pub fn demo(_now: u64) -> Self {
        let s = Self::new("demo", DEMO_HOST, "Night Lab", "muse", 76, 23, 0, None);
        s.display.feed(b"\x1b[38;5;147mnyoru\x1b[0m  /  isolated demo\r\n\r\n\x1b[38;5;122mdeploy@night-lab\x1b[0m:\x1b[38;5;111m~/blog\x1b[0m$ ./verify\r\n\x1b[38;5;245mprocess 4821   /   marker LUNA-17\x1b[0m\r\n\r\n  \x1b[38;5;122m[ok]\x1b[0m  Blog assets ready\r\n  \x1b[38;5;122m[ok]\x1b[0m  Health check passed\r\n\r\n\x1b[38;5;222m[1/2]\x1b[0m Confirm the preview (first) > ");
        s
    }
    fn new(
        kind: &'static str,
        host: &str,
        title: &str,
        actor: &str,
        cols: u16,
        rows: u16,
        now: u64,
        parent: Option<&str>,
    ) -> Self {
        let mut s = Self {
            id: Uuid::new_v4().simple().to_string(),
            host: host.to_string(),
            kind,
            title: title.to_owned(),
            created: unix(),
            control: Control::new(actor, now),
            participants: BTreeSet::from([actor.to_string()]),
            note: String::new(),
            private: false,
            display: Arc::new(Display::new(cols, rows)),
            writer: None,
            recording: None,
            demo_stage: 0,
            trail: vec![],
            parent: parent.map(str::to_owned),
            children: vec![],
            cols,
            rows,
        };
        s.record(actor, "open");
        s
    }
    pub fn is_demo(&self) -> bool {
        self.host == DEMO_HOST
    }
    /// 远程 SSH 会话：branch 只对这类会话开放。
    pub fn is_remote(&self) -> bool {
        self.kind == "ssh"
    }
    pub fn ended(&self) -> bool {
        self.display.ended.load(Ordering::Acquire)
    }
    /// 开录（Q41/Q12）：默认不录；私密会话拒录，已录会话幂等返回。
    pub fn start_recording(&mut self, home: &Path) -> Result<()> {
        ensure!(!self.private, "PRIVATE_RECORDING");
        ensure!(!self.is_demo() && !self.ended(), "FORBIDDEN");
        if self.recording.is_some() {
            return Ok(());
        }
        let rec = Recorder::open(home, &self.id)?;
        *self.display.recorder.lock().unwrap() = Some(rec.clone());
        self.recording = Some(rec);
        Ok(())
    }
    /// 该会话当前是否在录制（engine.rs 的录像管理面据此判断）。
    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }
    /// 录制中会话的实时 meta（尚未落盘）：recording_read 先于停录也能读到。
    pub fn recording_meta(&self) -> Value {
        match &self.recording {
            Some(rec) => json!({
                "session_id": self.id, "host_id": self.host, "host_label": self.title,
                "started": self.created, "ended": 0, "ended_reason": "live",
                "cols": self.cols, "rows": self.rows,
                "frames": rec.frames(), "truncated": rec.truncated(),
            }),
            None => Value::Null,
        }
    }
    /// 停录并落盘 meta.json；ended_reason 记录停录原因（private/ended/deleted）。
    pub fn stop_recording(&mut self, reason: &str) {
        if let Some(rec) = self.recording.take() {
            rec.stop();
            let meta = json!({
                "session_id": self.id, "host_id": self.host, "host_label": self.title,
                "started": self.created, "ended": unix(), "ended_reason": reason,
                "cols": self.cols, "rows": self.rows,
                "frames": rec.frames(), "truncated": rec.truncated(),
            });
            let _ = std::fs::write(rec.dir().join("meta.json"), meta.to_string());
        }
    }
    pub fn record(&mut self, actor: &str, op: &str) {
        if self.trail.len() >= 40 {
            self.trail.remove(0);
        }
        self.trail
            .push(json!({"actor":actor,"op":op,"time":unix()}));
    }
    pub fn update(&mut self, now: u64) {
        if self.recording.is_some() && self.ended() {
            self.stop_recording("ended");
        }
        if (self.control.holder().is_some() || self.control.recipient().is_some()) && self.ended() {
            self.control.release();
            self.record("worker", "ended");
        } else if !self.is_demo() && self.control.expire(now) {
            self.record("worker", "expired");
        }
    }
    pub fn revoke(&mut self, id: &str) {
        let scope = format!("owner@{id}.");
        let matches = |who: &str| who == id || (id.starts_with("web-") && who.starts_with(&scope));
        self.participants.retain(|p| !matches(p));
        if self.control.holder().is_some_and(matches)
            || self.control.recipient().is_some_and(matches)
            || self.control.claimant().is_some_and(matches)
        {
            self.control.release();
            self.record(id, "revoked");
        }
    }
    pub fn can_view(&self, actor: &Actor) -> bool {
        actor.owner
            || (!self.private
                && actor.can_host(&self.host)
                && self.participants.contains(&actor.id))
    }
    pub fn info(&self, actor: &Actor) -> Value {
        let ctl = &self.control;
        json!({"session_id":self.id,"task_id":self.id,"host_id": self.host,"kind":self.kind,"name":self.title,
            "epoch":ctl.epoch(), "seq":self.display.seq(),"created":self.created,
            "controller":ctl.holder(),"recipient":ctl.recipient(),"claimed_by":ctl.claimant(),
            "status":if self.ended(){"ended"}else{"live"},"private":self.private,
            "can_write":actor.write && !self.ended() && ctl.holder()==Some(&actor.id),
            "recording":self.recording.is_some(),
            "note":self.note,"participants":self.participants,"demo":self.is_demo(),"stage":self.demo_stage,
            "parent":&self.parent,"children":&self.children,"cols":self.cols,"rows":self.rows})
    }
    pub fn observe(&mut self, actor: &Actor, after: Option<u64>) -> Value {
        let mut data = self.info(actor);
        let v = self.display.screen.lock().unwrap().view(after);
        self.control.observe(&actor.id, v["seq"].as_u64().unwrap());
        let map = data.as_object_mut().unwrap();
        map.extend(v.as_object().unwrap().clone());
        map.insert("events".into(), json!(self.trail));
        data
    }
    async fn write(&mut self, op: Write) -> Result<()> {
        if let Some(tx) = &self.writer {
            let (reply, rx) = oneshot::channel();
            tx.send(Instruction { op, reply })
                .await
                .map_err(|_| anyhow::anyhow!("ENDED"))?;
            if !matches!(
                tokio::time::timeout(Duration::from_secs(8), rx).await,
                Ok(Ok(true))
            ) {
                self.display.ended.store(true, Ordering::Release);
                self.writer = None;
                bail!("RESULT_UNKNOWN");
            }
        } else {
            match op {
                Write::Close => self.display.ended.store(true, Ordering::Release),
                Write::Size(c, r) => self.display.resize(c, r),
                Write::Keys(s) => {
                    let stage = self.demo_stage;
                    let (expected, response) = match stage {
                        0 => (
                            "first",
                            "first\r\n  \x1b[38;5;122m[ok]\x1b[0m  Preview confirmed once\r\n\r\n\x1b[38;5;222m[2/2]\x1b[0m Confirm handoff (second) > ",
                        ),
                        1 => (
                            "second",
                            "second\r\n  \x1b[38;5;122m[ok]\x1b[0m  Handoff confirmed once\r\n\r\n\x1b[38;5;122mDONE\x1b[0m  pid 4821   /   LUNA-17   /   first=1  second=1\r\n",
                        ),
                        _ => bail!("ENDED"),
                    };
                    ensure!(s.trim() == expected, "DEMO_ANSWER");
                    self.display.feed(response.as_bytes());
                    self.demo_stage += 1;
                    if self.demo_stage == 2 {
                        self.display.ended.store(true, Ordering::Release);
                    }
                }
            }
        }
        Ok(())
    }
    pub async fn act(&mut self, actor: &Actor, req: &Value, op: &str, now: u64) -> Result<Value> {
        // Guided steps stay valid while the user reads the instructions.
        let now = if self.is_demo() { 0 } else { now };
        ensure!(self.can_view(actor), "FORBIDDEN");
        if op == "observe" {
            return Ok(self.observe(actor, req["after"].as_u64()));
        }
        ensure!(actor.write, "FORBIDDEN");
        ensure!(!self.ended(), "ENDED");
        let epoch = req["epoch"].as_u64().ok_or_else(invalid)?;
        let who = actor.id.as_str();
        let checked = |r: Result<(), &'static str>| r.map_err(anyhow::Error::msg);
        match op {
            "takeover" => {
                ensure!(actor.owner, "FORBIDDEN");
                checked(self.control.takeover(who, epoch, now))?;
                self.note.clear();
            }
            "claim" => {
                ensure!(
                    self.control.recipient() == Some(who)
                        || (actor.owner && self.control.recipient() == Some("owner")),
                    "FORBIDDEN"
                );
                checked(self.control.claim(who, epoch))?;
            }
            "accept" => {
                let seq = req["seq"].as_u64().ok_or_else(invalid)?;
                let current = self.display.screen.lock().unwrap();
                checked(self.control.accept(who, epoch, seq, current.seq(), now))?;
            }
            "handoff" => {
                ensure!(!self.private, "PRIVATE");
                let to = as_id(&req["to"])?;
                let note = text_field(req, "note", 2048)?;
                checked(self.control.offer(who, epoch, to, now))?;
                self.participants.insert(to.to_string());
                self.note = note.to_owned();
            }
            "share" => {
                ensure!(actor.owner && !self.private, "FORBIDDEN");
                ensure!(epoch == self.control.epoch(), "STALE_CONTROL");
                self.participants.insert(as_id(&req["to"])?.to_owned());
            }
            "unshare" => {
                ensure!(actor.owner && epoch == self.control.epoch(), "FORBIDDEN");
                self.revoke(as_id(&req["to"])?);
            }
            "private" => {
                ensure!(actor.owner, "FORBIDDEN");
                checked(self.control.takeover(who, epoch, now))?;
                self.private = true;
                self.participants.clear();
                self.note.clear();
                // 录制中的会话切私密：立即停录并标注原因，之后输出不再入帧。
                self.stop_recording("private");
            }
            "input" | "resize" | "heartbeat" | "close" => {
                checked(self.control.check(who, epoch, now))?;
                match op {
                    "input" => {
                        self.write(Write::Keys(text_field(req, "data", MAX_INPUT)?.to_string()))
                            .await?
                    }
                    "resize" => {
                        let (c, r) = size(req)?;
                        self.write(Write::Size(c, r)).await?;
                        self.cols = c;
                        self.rows = r;
                    }
                    "close" => {
                        self.write(Write::Close).await?;
                        self.display.ended.store(true, Ordering::Release);
                    }
                    _ => {}
                }
            }
            _ => bail!("UNKNOWN_OPERATION"),
        }
        if !matches!(op, "heartbeat" | "input" | "resize") {
            self.record(who, op);
        }
        self.update(now);
        Ok(self.info(actor))
    }
}
