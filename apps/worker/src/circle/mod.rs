//! Local owner controls for a single personal device circle.
mod network;
mod pairing;
mod roster;
mod sync;
mod vault;
use crate::engine::circle_request as remote;
use sync::{clear_synced, sync_in, sync_out};

use crate::{
    as_id,
    engine::{Device, Shared},
    invalid, text_field, unix,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use nyoru_mesh::tls::Identity;
use nyoru_protocol::create_private;
use roster::{Card, Decision, Roster};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Instant,
};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    local: Card,
    roster: Roster,
    mode: String,
    port: u16,
    manual: Vec<String>,
    automatic: bool,
    cleared: BTreeMap<String, String>,
    receipts: BTreeMap<String, String>,
    #[serde(default)]
    auto_unlock: bool,
}

pub struct Circle {
    db: Connection,
    device: Arc<Device>,
    tls: Arc<Identity>,
    settings: Settings,
    invitation: Option<pairing::Invitation>,
    pending: Option<pairing::Pending>,
    links: HashMap<String, network::Link>,
    listening: bool,
    clock: Instant,
    calls: HashMap<(String, String), tokio::sync::oneshot::Sender<Value>>,
    tunnels: HashMap<(String, String), tokio::sync::mpsc::Sender<Vec<u8>>>,
    status: HashMap<String, network::Status>,
    pub(crate) locked: std::collections::HashSet<String>,
    sent: HashMap<(String, String), String>,
    credential_versions: HashMap<String, String>,
    approvals: BTreeMap<String, BTreeMap<String, String>>,
    error: Option<String>,
}

fn check_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name.len() <= 96 && !name.contains(char::is_control),
        "INVALID_ARGUMENT"
    );
    Ok(())
}

fn check_addresses(list: &[String]) -> Result<()> {
    ensure!(list.len() <= 24, "INVALID_ARGUMENT");
    for address in list {
        let (host, port) = address.rsplit_once(':').ok_or_else(invalid)?;
        ensure!(port.parse::<u16>().is_ok_and(|p| p > 0), "INVALID_ARGUMENT");
        if let Ok(socket) = address.parse::<SocketAddr>() {
            ensure!(
                !socket.ip().is_unspecified() && !socket.ip().is_multicast(),
                "INVALID_ARGUMENT"
            );
        } else {
            ensure!(
                !host.is_empty()
                    && host.len() <= 253
                    && host.split('.').all(|part| !part.is_empty()
                        && part.len() <= 63
                        && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')),
                "INVALID_ARGUMENT"
            );
        }
    }
    Ok(())
}

fn interfaces(port: u16) -> Vec<String> {
    if std::env::var_os("NYORU_CIRCLE_LOOPBACK").is_some() {
        return vec![format!("127.0.0.1:{port}")];
    }
    let mut addrs = Vec::new();
    if let Ok(all) = if_addrs::get_if_addrs() {
        for interface in all {
            let ip = interface.ip();
            if ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_multicast()
                || matches!(ip, IpAddr::V6(v) if v.is_unicast_link_local())
            {
                continue;
            }
            addrs.push(SocketAddr::new(ip, port).to_string());
        }
    }
    addrs.sort();
    addrs.dedup();
    addrs.truncate(12);
    addrs
}

fn open_tls(home: &Path) -> Result<Identity> {
    let file = home.join("circle.key");
    if !file.try_exists()? {
        let tls = Identity::generate()?;
        let mut material = Zeroizing::new(Vec::from((tls.anchor().len() as u32).to_be_bytes()));
        material.extend_from_slice(tls.anchor());
        material.extend_from_slice(tls.private_key());
        create_private(&file, &material)?;
        return Ok(tls);
    }
    let data = Zeroizing::new(std::fs::read(file)?);
    ensure!(data.len() > 4, "INVALID_ARGUMENT");
    let size = u32::from_be_bytes(data[..4].try_into()?) as usize;
    ensure!(size <= 4096 && size + 4 < data.len(), "INVALID_ARGUMENT");
    Ok(Identity::from_material(
        data[4..4 + size].to_vec(),
        data[4 + size..].to_vec().into(),
    )?)
}

impl Circle {
    pub fn open(home: &Path, device: Arc<Device>) -> Result<Self> {
        let tls = Arc::new(open_tls(home)?);
        let db = Connection::open(home.join("workspace.sqlite3"))?;
        sync::init(&db)?;
        db.execute_batch("PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS circle (id INTEGER PRIMARY KEY CHECK(id=1), state TEXT NOT NULL);")?;
        let raw: Option<String> = db
            .query_row("SELECT state FROM circle WHERE id=1", [], |row| row.get(0))
            .optional()?;
        let settings = if let Some(raw) = raw {
            let stored: Settings = serde_json::from_str(&raw)?;
            stored.local.verify()?;
            ensure!(
                stored.local.id == device.id && stored.local.cert == STANDARD.encode(tls.anchor()),
                "FORBIDDEN"
            );
            stored
        } else {
            let name = std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .or_else(|_| std::fs::read_to_string("/etc/hostname"))
                .unwrap_or_else(|_| std::env::consts::OS.to_owned());
            let mut local = Card {
                id: device.id.clone(),
                key: device.public(),
                cert: STANDARD.encode(tls.anchor()),
                name: name.trim().chars().take(32).collect(),
                system: format!("{} · {}", std::env::consts::OS, std::env::consts::ARCH),
                addresses: vec![],
                serial: 1,
                relay: true,
                proof: String::new(),
            };
            local.sign(&device)?;
            Settings {
                local,
                roster: Roster::default(),
                mode: "online".into(),
                port: 0,
                manual: vec![],
                automatic: true,
                cleared: BTreeMap::new(),
                receipts: BTreeMap::new(),
                auto_unlock: false,
            }
        };
        Ok(Self {
            db,
            device,
            tls,
            settings,
            invitation: None,
            pending: None,
            listening: false,
            clock: Instant::now(),
            calls: HashMap::new(),
            tunnels: HashMap::new(),
            links: HashMap::new(),
            status: HashMap::new(),
            approvals: BTreeMap::new(),
            error: None,
            locked: Default::default(),
            sent: HashMap::new(),
            credential_versions: HashMap::new(),
        })
    }

    fn save(&mut self, next: Settings) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if !self.settings.roster.id.is_empty() && next.roster.id != self.settings.roster.id {
            // Retained data becomes local. Never advertise another circle's grants,
            // dormant forwards, deletion history or prior device clocks to a new group.
            tx.execute_batch(
                "DELETE FROM circle_grants; DELETE FROM circle_forwards;
                DELETE FROM circle_versions; DELETE FROM circle_bin;",
            )?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO circle VALUES(1,?1)",
            [serde_json::to_string(&next)?],
        )?;
        tx.commit()?;
        if self.settings.roster.head() != next.roster.head() {
            self.approvals.clear();
            self.invitation = None;
            self.pending = None;
        }
        if !next.local.relay && self.settings.local.relay {
            self.tunnels.clear();
        }
        if next.mode == "offline" || next.roster.id.is_empty() {
            self.links.clear();
            self.calls.clear();
            self.tunnels.clear();
            self.sent.clear();
        }
        if next.mode == "offline" {
            self.invitation = None;
            self.pending = None;
        }
        if next.roster.id != self.settings.roster.id {
            self.status.clear();
            self.sent.clear();
        }
        self.settings = next;
        Ok(())
    }

    fn joined(&self) -> bool {
        self.settings.roster.members.contains_key(&self.device.id)
    }
    fn admin(&self) -> bool {
        self.settings.roster.admins.contains(&self.device.id)
    }
    pub(crate) fn active(&self, id: &str) -> bool {
        self.settings.mode != "offline"
            && self.joined()
            && self.settings.roster.members.contains_key(id)
    }

    fn update_addresses(&mut self, mut next: Settings) -> Result<()> {
        let mut list = next.manual.clone();
        if next.automatic && next.port != 0 {
            for addr in interfaces(next.port) {
                if !list.contains(&addr) && list.len() < 24 {
                    list.push(addr);
                }
            }
        }
        check_addresses(&list)?;
        next.local.addresses = list;
        if self.settings.local != next.local {
            next.local.serial += 1;
            next.local.sign(&self.device)?;
            next.roster.update_card(&next.local)?;
        }
        self.save(next)
    }

    // The web owner sees presence and routing only. No link, code, addresses or local settings.
    pub(crate) fn overview(&self) -> Value {
        let mut devices = self.info()["devices"].take();
        for device in devices.as_array_mut().unwrap() {
            device.as_object_mut().unwrap().remove("addresses");
        }
        json!({"devices":devices, "mode":self.settings.mode, "joined":self.joined()})
    }

    fn info(&self) -> Value {
        let s = &self.settings;
        let r = &s.roster;
        let mut devices = vec![];
        for card in
            std::iter::once(&s.local).chain(r.members.values().filter(|c| c.id != s.local.id))
        {
            let local = card.id == s.local.id;
            let link = self.links.get(&card.id);
            let stats = self.status.get(&card.id);
            let mut d = card.summary();
            d["admin"] = json!(r.admins.contains(&card.id));
            d["local"] = json!(local);
            d["online"] = json!(if local {
                s.mode != "offline"
            } else {
                link.is_some_and(|l| l.ready && l.head == r.head())
            });
            d["via"] = json!(link.and_then(|v| v.via.as_ref()));
            d["stats"] = json!(stats);
            devices.push(d);
        }
        json!({"id":s.local.id, "joined":self.joined(), "admin":self.admin(), "devices":devices,
            "mode":s.mode, "port":s.port, "manual":s.manual, "automatic":s.automatic,
            "candidates":interfaces(s.port), "pending":self.pending.as_ref().filter(|p| p.expires > unix()),
            "invite":self.invitation.as_ref().filter(|i| i.expires > unix()).map(|i| i.preview()),
            "error":self.error, "removed":s.cleared, "auto_unlock":s.auto_unlock,
            "recovery":r.recovery, "required":r.required, "approvals":self.approvals.iter()
                .map(|(id,proofs)| (id,proofs.keys().collect::<Vec<_>>())).collect::<BTreeMap<_,_>>()})
    }

    fn change(&mut self, req: &Value, op: &str) -> Result<Value> {
        let mut next = self.settings.clone();
        let id = || as_id(&req["id"]).map(str::to_owned);
        let decision = match op {
            "circle_settings" => {
                if let Some(name) = req["name"].as_str() {
                    check_name(name)?;
                    next.local.name = name.trim().to_owned();
                }
                if let Some(mode) = req["mode"].as_str() {
                    ensure!(
                        matches!(mode, "online" | "paused" | "offline"),
                        "INVALID_ARGUMENT"
                    );
                    next.mode = mode.to_owned();
                }
                if let Some(relay) = req["relay"].as_bool() {
                    next.local.relay = relay;
                }
                if let Some(auto) = req["automatic"].as_bool() {
                    next.automatic = auto;
                }
                if let Some(list) = req.get("addresses") {
                    next.manual = serde_json::from_value(list.clone()).map_err(|_| invalid())?;
                }
                self.update_addresses(next)?;
                return Ok(self.info());
            }
            "circle_role" => Decision::Role {
                id: id()?,
                admin: req["admin"].as_bool().ok_or_else(invalid)?,
            },
            "circle_remove" => {
                let target = id()?;
                ensure!(self.admin() && target != self.device.id, "FORBIDDEN");
                let clear = req["clear"] == true;
                next.cleared.insert(
                    target.clone(),
                    if clear { "pending" } else { "removed" }.into(),
                );
                Decision::Remove { id: target, clear }
            }
            "circle_recovery" => Decision::Recovery {
                devices: serde_json::from_value(req["devices"].clone()).map_err(|_| invalid())?,
                required: req["required"].as_u64().ok_or_else(invalid)? as usize,
            },
            "circle_approve_recovery" => {
                let target = id()?;
                let r = &next.roster;
                ensure!(
                    r.recovery.contains(&self.device.id) && r.members.contains_key(&target),
                    "FORBIDDEN"
                );
                self.approvals.entry(target.clone()).or_default().insert(
                    self.device.id.clone(),
                    self.device.sign(&r.recovery_message(&target)),
                );
                return Ok(self.info());
            }
            "circle_restore_admin" => Decision::Restore {
                id: id()?,
                approvals: self
                    .approvals
                    .get(&id()?)
                    .cloned()
                    .context("RECOVERY_QUORUM")?,
            },
            _ => bail!("UNKNOWN_OPERATION"),
        };
        next.roster.append(&self.device, decision)?;
        self.save(next)?;
        Ok(self.info())
    }
}

pub async fn handle(state: &Shared, req: &Value, op: &str) -> Result<Value> {
    match op {
        "circle_info" => Ok(state.lock().await.circle.info()),
        "circle_addresses" => {
            network::listen(state).await?;
            Ok(state.lock().await.circle.info())
        }
        "circle_invite" | "circle_join" | "circle_prepare" => pairing::start(state, req, op).await,
        "circle_confirm" | "circle_cancel" => state.lock().await.circle.confirm(req, op),
        "circle_public_ip" => public_ip().await,
        "circle_leave" => network::leave(state).await,
        "circle_rpc" => network::request(state, req).await,
        "circle_rules" => sync::rules(&state.lock().await.circle),
        "circle_bin" => {
            let w = state.lock().await;
            sync::bin(&w)
        }
        "circle_preferences_get" => sync::preferences(&state.lock().await.circle.db, &Value::Null),
        "circle_restore" => sync::restore(&mut *state.lock().await, req),
        "circle_preferences" => sync::preferences(&state.lock().await.circle.db, req),
        "circle_unlock" => vault::configure(
            &mut *state.lock().await,
            req["enabled"].as_bool().ok_or_else(invalid)?,
        ),
        _ => state.lock().await.circle.change(req, op),
    }
}

async fn public_ip() -> Result<Value> {
    let mut cmd = tokio::process::Command::new("curl");
    cmd.args([
        "-q",
        "--fail",
        "--silent",
        "--max-time",
        "5",
        "--max-filesize",
        "128",
        "https://api64.ipify.org",
    ]);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let out = cmd
        .kill_on_drop(true)
        .output()
        .await
        .context("IP_LOOKUP_FAILED")?;
    ensure!(out.status.success(), "IP_LOOKUP_FAILED");
    let ip: IpAddr = std::str::from_utf8(&out.stdout)?
        .trim()
        .parse()
        .context("IP_LOOKUP_FAILED")?;
    Ok(json!({"ip":ip}))
}

pub use network::run;
