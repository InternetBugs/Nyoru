use super::*;
use nyoru_protocol::{receive, send};
use socket2::{Domain, Socket, Type};
use tokio::{
    io::{
        AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, copy_bidirectional,
        duplex,
    },
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc, oneshot},
    time::{Duration, timeout},
};

const HANDSHAKE: Duration = Duration::from_secs(6);
const PROTOCOL: &[u8] = b"nyoru-circle/1";

#[derive(Clone)]
pub(super) struct Link {
    id: Uuid,
    tx: mpsc::Sender<Frame>,
    pub via: Option<String>,
    preferred: bool,
    pub ready: bool,
    heartbeat: Instant,
    pub head: String,
}

#[derive(Serialize, Default)]
pub(super) struct Status {
    pub last_seen: u64,
    latency_ms: u64,
    bytes: u64,
    pub synced: Option<u64>,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Header {
    card: Card,
    pairing: bool,
    route: Option<String>,
    permit: Option<String>,
}

#[derive(Serialize, Deserialize)]
enum Frame {
    Pulse {
        time: u64,
        head: String,
        size: usize,
        cards: Vec<Card>,
        approvals: BTreeMap<String, BTreeMap<String, String>>,
        receipts: BTreeMap<String, String>,
    },
    Pong(u64),
    Log {
        base: String,
        entries: Vec<roster::Entry>,
    },
    Removed(String),
    Tunnel {
        id: String,
        data: Option<Vec<u8>>,
    },
    Request {
        id: String,
        body: Value,
    },
    Reply {
        id: String,
        body: Value,
    },
    Sync(Value),
}

impl Settings {
    fn acknowledge(&mut self, peer: &str, proof: &str) -> bool {
        let Some(card) = self.roster.removed.get(peer) else {
            return false;
        };
        let Some(event) = self.roster.removal(peer) else {
            return false;
        };
        if self.receipts.get(peer).is_some_and(|saved| saved == proof)
            || !crate::engine::verify_proof(
                peer,
                &card.key,
                proof,
                &format!("nyoru/cleared/1|{event}"),
            )
        {
            return false;
        }
        self.receipts.insert(peer.to_owned(), proof.to_owned());
        self.cleared.insert(peer.to_owned(), "cleared".into());
        true
    }
}

impl Circle {
    fn pulse(&self, ready: bool) -> Frame {
        let roster = &self.settings.roster;
        Frame::Pulse {
            time: self.clock.elapsed().as_millis() as u64,
            head: roster.head(),
            size: roster.log.len(),
            cards: if ready {
                roster.members.values().cloned().collect()
            } else {
                vec![]
            },
            approvals: if ready {
                self.approvals.clone()
            } else {
                BTreeMap::new()
            },
            receipts: if ready {
                self.settings.receipts.clone()
            } else {
                BTreeMap::new()
            },
        }
    }

    fn route_allowed(&self, from: &Card, target: &str, permit: Option<&str>) -> bool {
        if !self.settings.local.relay || self.settings.mode == "offline" || !self.active(target) {
            return false;
        }
        if self.active(&from.id) {
            return self
                .settings
                .roster
                .members
                .get(&from.id)
                .is_some_and(|card| card.cert == from.cert);
        }
        let Some(card) = self.settings.roster.members.get(target) else {
            return false;
        };
        permit.is_some_and(|s| {
            let Some((raw, proof)) = s.split_once(':') else {
                return false;
            };
            raw.parse::<u64>()
                .is_ok_and(|expires| expires > unix() && expires <= unix() + 660)
                && crate::engine::verify_proof(
                    target,
                    &card.key,
                    proof,
                    &format!("nyoru/assist/1|{}|{raw}", self.device.id),
                )
        })
    }
}

// A departure is final after a remaining member durably accepts our signed event.
// If its reply is lost, the next authenticated membership exchange completes it.
pub(super) async fn leave(state: &Shared) -> Result<Value> {
    let mut w = state.lock().await;
    let c = &mut w.circle;
    ensure!(c.joined(), "FORBIDDEN");
    if c.settings.roster.members.len() == 1 {
        let mut next = c.settings.clone();
        next.roster = Roster::default();
        next.cleared.clear();
        next.receipts.clear();
        c.save(next)?;
        return Ok(c.info());
    }
    let mut roster = c.settings.roster.clone();
    let base = roster.head();
    roster.append(
        &c.device,
        Decision::Remove {
            id: c.device.id.clone(),
            clear: false,
        },
    )?;
    let mut sent = false;
    for link in c.links.values().filter(|l| l.ready && l.head == base) {
        sent |= link
            .tx
            .try_send(Frame::Log {
                base: base.clone(),
                entries: roster.log[c.settings.roster.log.len()..].to_vec(),
            })
            .is_ok();
    }
    ensure!(sent, "PEER_UNREACHABLE");
    drop(w);
    timeout(HANDSHAKE, async {
        loop {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let w = state.lock().await;
            if w.circle.settings.roster.id != roster.id {
                return w.circle.info();
            }
        }
    })
    .await
    .context("RESULT_UNKNOWN")
}

fn bind(port: u16) -> Result<TcpListener> {
    let socket = Socket::new(Domain::IPV6, Type::STREAM, None)?;
    socket.set_only_v6(false)?;
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddr::from(([0u16; 8], port)).into())?;
    socket.listen(32)?;
    Ok(TcpListener::from_std(socket.into())?)
}

pub(super) async fn listen(state: &Shared) -> Result<()> {
    let mut w = state.lock().await;
    let c = &mut w.circle;
    ensure!(c.settings.mode != "offline", "PEER_UNREACHABLE");
    if c.listening {
        return Ok(());
    }
    let port = match std::env::var("NYORU_CIRCLE_PORT") {
        Ok(value) => value.parse::<u16>().context("INVALID_ARGUMENT")?,
        Err(_) => c.settings.port,
    };
    let listener = if std::env::var_os("NYORU_CIRCLE_LOOPBACK").is_some() {
        TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await?
    } else {
        bind(port).or_else(|_| -> Result<_> {
            let addr = SocketAddr::from(([0, 0, 0, 0], port));
            let fallback = std::net::TcpListener::bind(addr)?;
            fallback.set_nonblocking(true)?;
            Ok(TcpListener::from_std(fallback)?)
        })?
    };
    let mut next = c.settings.clone();
    next.port = listener.local_addr()?.port();
    c.update_addresses(next)?;
    c.listening = true;
    drop(w);
    let shared = state.clone();
    tokio::spawn(async move {
        let limit = Arc::new(Semaphore::new(48));
        loop {
            let Ok(permit) = limit.clone().acquire_owned().await else {
                break;
            };
            let accepted = tokio::select! {
                item = listener.accept() => item,
                _ = tokio::time::sleep(Duration::from_secs(2)) => {
                    let w = shared.lock().await;
                    if w.circle.settings.mode=="offline" { break; }
                    continue;
                }
            };
            let Ok((tcp, _)) = accepted else {
                break;
            };
            let _ = tcp.set_nodelay(true);
            let state = shared.clone();
            tokio::spawn(async move {
                let _guard = permit;
                let _ = accept(&state, tcp, None).await;
            });
        }
        shared.lock().await.circle.listening = false;
    });
    Ok(())
}

async fn dial(addresses: &[String]) -> Result<TcpStream> {
    let mut tasks = tokio::task::JoinSet::new();
    for addr in addresses.iter().cloned() {
        tasks.spawn(async move { TcpStream::connect(addr).await });
    }
    while let Some(result) = tasks.join_next().await {
        if let Ok(Ok(socket)) = result {
            socket.set_nodelay(true)?;
            return Ok(socket);
        }
    }
    bail!("PEER_UNREACHABLE")
}

// The relay can only bridge to an existing authenticated member channel.
// The inner TLS connection pins the destination's certificate end to end.
async fn tunnel(state: &Shared, peer: &str, id: String, open: bool) -> Result<DuplexStream> {
    let (local, pipe) = duplex(128 * 1024);
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(16);
    let key = (peer.to_string(), id.clone());
    let link = {
        let mut w = state.lock().await;
        let c = &mut w.circle;
        ensure!(
            c.tunnels.len() < 32 && !c.tunnels.contains_key(&key),
            "LIMIT_REACHED"
        );
        ensure!(!open || c.settings.local.relay, "FORBIDDEN");
        let link = c
            .links
            .get(peer)
            .filter(|l| l.ready && l.via.is_none())
            .context("FORBIDDEN")?
            .clone();
        c.tunnels.insert(key.clone(), tx);
        link
    };
    let shared = state.clone();
    tokio::spawn(async move {
        let (mut reader, mut writer) = tokio::io::split(pipe);
        let outgoing = async {
            if open {
                link.tx
                    .send(Frame::Tunnel {
                        id: id.clone(),
                        data: None,
                    })
                    .await?;
            }
            let mut buf = [0; 16384];
            loop {
                let size = reader.read(&mut buf).await?;
                if size == 0 {
                    break;
                }
                link.tx
                    .send(Frame::Tunnel {
                        id: id.clone(),
                        data: Some(buf[..size].to_vec()),
                    })
                    .await?;
            }
            Ok::<(), anyhow::Error>(())
        };
        let incoming = async {
            while let Some(bytes) = rx.recv().await {
                if bytes.is_empty() {
                    break;
                }
                writer.write_all(&bytes).await?;
            }
            Ok::<(), anyhow::Error>(())
        };
        tokio::select! { _=incoming=>{}, _=outgoing=>{} }
        shared.lock().await.circle.tunnels.remove(&key);
        let _ = link
            .tx
            .send(Frame::Tunnel {
                id,
                data: Some(vec![]),
            })
            .await;
    });
    Ok(local)
}

async fn accept<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    state: &Shared,
    mut stream: S,
    via: Option<String>,
) -> Result<()> {
    let (header, mut socket) = timeout(HANDSHAKE, async {
        let h: Header = receive(&mut stream, 16384).await?;
        h.card.verify()?;
        let tls = {
            let w = state.lock().await;
            let c = &w.circle;
            ensure!(
                c.settings.mode != "offline" && c.device.id != h.card.id,
                "FORBIDDEN"
            );
            if let Some(target) = &h.route {
                ensure!(
                    via.is_none() && c.route_allowed(&h.card, target, h.permit.as_deref()),
                    "FORBIDDEN"
                );
            } else if h.pairing {
                ensure!(
                    c.invitation.as_ref().is_some_and(|i| i.expires > unix()),
                    "CIRCLE_EXPIRED"
                );
            } else {
                ensure!(
                    c.joined()
                        && c.settings
                            .roster
                            .members
                            .get(&h.card.id)
                            .or_else(|| c.settings.roster.removed.get(&h.card.id))
                            .is_some_and(|p| p.cert == h.card.cert),
                    "FORBIDDEN"
                );
            }
            c.tls.clone()
        };
        let session = tls
            .pair_protocol(&STANDARD.decode(&h.card.cert)?, PROTOCOL)?
            .accept(stream)
            .await?;
        Ok::<_, anyhow::Error>((h, session))
    })
    .await??;
    if let Some(target) = header.route {
        let mut pipe = tunnel(state, &target, Uuid::new_v4().to_string(), true).await?;
        copy_bidirectional(&mut pipe, &mut socket).await?;
        return Ok(());
    }
    if header.pairing {
        let card: Card = timeout(HANDSHAKE, receive(&mut socket, 16384)).await??;
        card.verify()?;
        ensure!(
            card.id == header.card.id && card.cert == header.card.cert,
            "FORBIDDEN"
        );
        pairing::handshake(state, &mut socket, &card, None).await?;
        return session(state, card, socket, via, false).await;
    }
    session(state, header.card, socket, via, false).await
}

trait Pipe: AsyncRead + AsyncWrite + Unpin + Send {}
impl<S: AsyncRead + AsyncWrite + Unpin + Send> Pipe for S {}

async fn connect(
    state: &Shared,
    peer: &Card,
    helper: Option<&Card>,
    invite: Option<&pairing::Invitation>,
) -> Result<Box<dyn Pipe>> {
    let (card, tls) = {
        let w = state.lock().await;
        // Routing happens before TLS. Do not expose hostnames or interface addresses
        // until the peer has proved it controls the expected certificate.
        let c = &w.circle;
        let mut header = c.settings.local.clone();
        header.name = "Nyoru".into();
        header.system.clear();
        header.addresses.clear();
        header.serial = 0;
        header.sign(&c.device)?;
        (header, c.tls.clone())
    };
    let mut stream: Box<dyn Pipe> = if let Some(relay) = helper {
        let mut tcp = dial(&relay.addresses).await?;
        let permit = invite.and_then(|i| i.permits.get(&relay.id)).cloned();
        send(
            &mut tcp,
            &Header {
                card: card.clone(),
                pairing: false,
                route: Some(peer.id.clone()),
                permit,
            },
        )
        .await?;
        Box::new(
            tls.pair_protocol(&STANDARD.decode(&relay.cert)?, PROTOCOL)?
                .connect_stream(tcp)
                .await?,
        )
    } else {
        Box::new(dial(&peer.addresses).await?)
    };
    send(
        &mut stream,
        &Header {
            card,
            pairing: invite.is_some(),
            route: None,
            permit: None,
        },
    )
    .await?;
    Ok(Box::new(
        tls.pair_protocol(&STANDARD.decode(&peer.cert)?, PROTOCOL)?
            .connect_stream(stream)
            .await?,
    ))
}

pub(super) async fn join(
    state: &Shared,
    ticket: pairing::Invitation,
    tx: oneshot::Sender<()>,
) -> Result<()> {
    let peer = ticket.issuer.clone();
    for relay in std::iter::once(None).chain(ticket.helpers.iter().map(Some)) {
        let Ok(Ok(mut socket)) = timeout(
            Duration::from_secs(2),
            connect(state, &peer, relay, Some(&ticket)),
        )
        .await
        else {
            continue;
        };
        let via = relay.map(|c| c.id.clone());
        let card = state.lock().await.circle.settings.local.clone();
        timeout(HANDSHAKE, send(&mut socket, &card)).await??;
        pairing::handshake(state, &mut socket, &peer, Some((ticket.clone(), tx))).await?;
        let _ = session(state, peer, socket, via, true).await;
        return Ok(());
    }
    bail!("PEER_UNREACHABLE")
}

async fn session<S: AsyncRead + AsyncWrite + Unpin>(
    state: &Shared,
    peer: Card,
    stream: S,
    via: Option<String>,
    outbound: bool,
) -> Result<()> {
    let (tx, mut rx) = mpsc::channel(32);
    let id = Uuid::new_v4();
    {
        let mut w = state.lock().await;
        let c = &mut w.circle;
        let preferred = outbound == (c.device.id < peer.id);
        if let Some(old) = c.links.get(&peer.id) {
            ensure!(
                old.via.is_some() && via.is_none()
                    || old.via.is_some() == via.is_some() && !old.preferred && preferred,
                "CIRCLE_BUSY"
            );
        }
        ensure!(c.joined() && c.settings.mode != "offline", "FORBIDDEN");
        let mut next = c.settings.clone();
        if next.roster.update_card(&peer)? {
            c.save(next)?;
        }
        c.sent.retain(|(device, _), _| device != &peer.id);
        // Queue our membership head before any request can use this stream.
        tx.try_send(c.pulse(false))?;
        if c.links.contains_key(&peer.id) {
            // Any unresolved operation belonged to the old route.
            c.calls.retain(|(device, _), _| device != &peer.id);
            c.tunnels.retain(|(device, _), _| device != &peer.id);
        }
        c.links.insert(
            peer.id.clone(),
            Link {
                id,
                tx,
                via,
                preferred,
                ready: false,
                heartbeat: Instant::now(),
                head: String::new(),
            },
        );
    }
    let (mut read, mut write) = tokio::io::split(stream);
    let writer = async {
        while let Some(frame) = rx.recv().await {
            timeout(Duration::from_secs(15), send(&mut write, &frame)).await??;
        }
        Ok::<_, anyhow::Error>(())
    };
    let reader = async {
        loop {
            let frame: Frame = timeout(
                Duration::from_secs(20),
                receive(&mut read, 16 * 1024 * 1024),
            )
            .await??;
            process(state, &peer.id, id, frame).await?;
        }
        #[allow(unreachable_code)]
        Ok::<_, anyhow::Error>(())
    };
    let result = tokio::select! { r=writer=>r, r=reader=>r };
    let mut w = state.lock().await;
    let c = &mut w.circle;
    if c.links.get(&peer.id).is_some_and(|l| l.id == id) {
        c.links.remove(&peer.id);
        c.sent.retain(|(device, _), _| device != &peer.id);
        c.calls.retain(|(device, _), _| device != &peer.id);
        c.tunnels.retain(|(device, _), _| device != &peer.id);
    }
    result
}

fn incoming_tunnel(state: Shared, peer: String, pipe: DuplexStream) {
    tokio::spawn(async move {
        let _ = accept(&state, pipe, Some(peer)).await;
    });
}

async fn process(state: &Shared, peer: &str, id: Uuid, frame: Frame) -> Result<()> {
    let mut w = state.lock().await;
    let c = &mut w.circle;
    let link = c
        .links
        .get(peer)
        .filter(|l| l.id == id)
        .context("FORBIDDEN")?
        .clone();
    let active = c.active(peer);
    let r = &c.settings.roster;
    let status = c.status.entry(peer.to_owned()).or_default();
    status.last_seen = unix();
    status.bytes += serde_json::to_vec(&frame)?.len() as u64;
    match frame {
        Frame::Pulse {
            time,
            head,
            size,
            cards,
            approvals,
            receipts,
        } => {
            ensure!(size > 0, "FORBIDDEN");
            link.tx.try_send(Frame::Pong(time))?;
            let same = head == r.head() && size == r.log.len();
            let current = c.links.get_mut(peer).unwrap();
            current.ready = active && same;
            current.head = head.clone();
            if size < r.log.len() && r.log[size - 1].signature == head {
                let end = if active {
                    r.log.len()
                } else {
                    let pos = r.log[size..]
                        .iter()
                        .position(|e| matches!(&e.decision, Decision::Remove{id,..} if id==peer))
                        .context("FORBIDDEN")?;
                    size + pos + 1
                };
                link.tx.try_send(Frame::Log {
                    base: head,
                    entries: r.log[size..end].to_vec(),
                })?;
            } else if size <= r.log.len() && !same {
                status.error = Some("CIRCLE_CONFLICT".into());
                bail!("CIRCLE_CONFLICT");
            }
            if !active || !same {
                return Ok(());
            }
            let mut next = c.settings.clone();
            let mut changed = false;
            for card in cards {
                if card.id != c.device.id {
                    changed |= next.roster.update_card(&card)?;
                }
            }
            for (target, proof) in receipts {
                changed |= next.acknowledge(&target, &proof);
            }
            for (target, votes) in approvals {
                if !r.members.contains_key(&target) {
                    continue;
                }
                for (voter, proof) in votes {
                    if r.recovery.contains(&voter)
                        && crate::engine::verify_proof(
                            &voter,
                            &r.members[&voter].key,
                            &proof,
                            &r.recovery_message(&target),
                        )
                    {
                        c.approvals
                            .entry(target.clone())
                            .or_default()
                            .insert(voter, proof);
                    }
                }
            }
            if changed {
                c.save(next)?;
            }
        }
        Frame::Pong(t) => {
            status.latency_ms = (c.clock.elapsed().as_millis() as u64).saturating_sub(t);
            c.links.get_mut(peer).unwrap().heartbeat = Instant::now();
        }
        Frame::Log { base, entries } => {
            ensure!(active, "FORBIDDEN");
            if r.head() != base {
                return Ok(());
            }
            let mut next = c.settings.clone();
            next.roster.extend(&entries)?;
            if !next.roster.members.contains_key(&c.device.id) {
                let clear = entries.iter().any(
                    |e| matches!(&e.decision, Decision::Remove{id,clear:true} if id==&c.device.id),
                );
                let receipt = next
                    .roster
                    .removal(&c.device.id)
                    .map(|event| c.device.sign(&format!("nyoru/cleared/1|{event}")));
                if clear {
                    super::clear_synced(&mut w)?;
                }
                next.roster = Roster::default();
                next.cleared.clear();
                next.receipts.clear();
                w.circle.save(next)?;
                if let Some(proof) = receipt.filter(|_| clear) {
                    link.tx.try_send(Frame::Removed(proof))?;
                }
            } else {
                let departed = !next.roster.members.contains_key(peer);
                c.save(next)?;
                if departed {
                    link.tx.try_send(Frame::Log { base, entries })?;
                }
            }
        }
        Frame::Removed(receipt) => {
            let mut next = c.settings.clone();
            ensure!(!active && next.acknowledge(peer, &receipt), "FORBIDDEN");
            c.save(next)?;
            c.links.remove(peer);
        }
        Frame::Request { id, .. } if !active || !link.ready || link.head != r.head() => {
            link.tx.try_send(Frame::Reply {
                id,
                body: crate::safe_error(anyhow::anyhow!("PEER_UNREACHABLE")),
            })?;
        }
        _ if !active || !link.ready || link.head != r.head() => {}
        Frame::Tunnel { id, data } => {
            ensure!(link.via.is_none() && id.len() == 36, "FORBIDDEN");
            if let Some(bytes) = data {
                if let Some(tx) = c.tunnels.get(&(peer.into(), id)).cloned() {
                    drop(w);
                    let _ = timeout(HANDSHAKE, tx.send(bytes)).await;
                }
            } else {
                drop(w);
                let pipe = tunnel(state, peer, id, false).await?;
                incoming_tunnel(state.clone(), peer.into(), pipe);
            }
        }
        Frame::Reply { id, body } => {
            if let Some(tx) = c.calls.remove(&(peer.into(), id)) {
                let _ = tx.send(body);
            }
        }
        Frame::Request { id, body } => {
            let peer = peer.to_owned();
            let shared = state.clone();
            let clock = c.clock;
            drop(w);
            tokio::spawn(async move {
                let body = super::remote(&shared, &peer, body, clock)
                    .await
                    .unwrap_or_else(crate::safe_error);
                if shared.lock().await.circle.active(&peer) {
                    let _ = link.tx.send(Frame::Reply { id, body }).await;
                }
            });
        }
        Frame::Sync(body) => {
            if c.settings.mode == "online" {
                if let Err(error) = super::sync_in(&mut w, peer, body) {
                    w.circle.status.entry(peer.to_string()).or_default().error = Some(
                        crate::safe_error(error)["code"]
                            .as_str()
                            .unwrap_or("SYNC_FAILED")
                            .into(),
                    );
                }
            }
        }
    }
    Ok(())
}

pub(super) async fn request(state: &Shared, req: &Value) -> Result<Value> {
    let target = as_id(&req["id"])?;
    let id = Uuid::new_v4().to_string();
    let key = (target.to_string(), id.clone());
    let (tx, rx) = oneshot::channel();
    {
        let mut w = state.lock().await;
        let c = &mut w.circle;
        ensure!(c.active(target), "FORBIDDEN");
        let link = c
            .links
            .get(target)
            .filter(|l| l.ready && l.head == c.settings.roster.head())
            .context("PEER_UNREACHABLE")?;
        let mut body = req["request"].clone();
        ensure!(body.is_object(), "INVALID_ARGUMENT");
        body["viewer"] = req["viewer"].clone();
        link.tx
            .try_send(Frame::Request { id, body })
            .map_err(|_| anyhow::anyhow!("PEER_UNREACHABLE"))?;
        c.calls.insert(key.clone(), tx);
    }
    let result = timeout(Duration::from_secs(30), rx).await;
    state.lock().await.circle.calls.remove(&key);
    result.context("RESULT_UNKNOWN")?.context("RESULT_UNKNOWN")
}

pub(super) fn sync_send(c: &Circle, peer: &str, body: Value) -> Result<()> {
    let link = c.links.get(peer).context("PEER_UNREACHABLE")?;
    link.tx
        .try_send(Frame::Sync(body))
        .map_err(|_| anyhow::anyhow!("PEER_UNREACHABLE"))
}

pub async fn run(state: Shared, clock: Instant) {
    state.lock().await.circle.clock = clock;
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut count = 0u64;
    loop {
        tick.tick().await;
        count += 1;
        let mut w = state.lock().await;
        let c = &mut w.circle;
        if !c.joined() || c.settings.mode == "offline" {
            continue;
        }
        if !c.listening {
            drop(w);
            if listen(&state).await.is_err() {
                state.lock().await.circle.error = Some("CIRCLE_BIND".into());
            } else {
                let mut w = state.lock().await;
                if w.circle.error.as_deref() == Some("CIRCLE_BIND") {
                    w.circle.error = None;
                }
            }
            continue;
        }
        if count.is_multiple_of(15) {
            let _ = c.update_addresses(c.settings.clone());
        }
        let r = &c.settings.roster;
        c.links
            .retain(|_, l| l.heartbeat.elapsed().as_secs() < 16 && !l.tx.is_closed());
        let mut sync = vec![];
        for (id, link) in &c.links {
            let ready = link.ready && link.head == r.head() && c.active(id);
            let _ = link.tx.try_send(c.pulse(ready));
            if ready && c.settings.mode == "online" {
                sync.push(id.clone());
            }
        }
        for peer in r.members.values().filter(|p| p.id != c.device.id) {
            let link = c.links.get(&peer.id);
            if link.is_some_and(|l| l.via.is_none() || !count.is_multiple_of(5)) {
                continue;
            }
            let helpers: Vec<_> = r
                .members
                .values()
                .filter(|p| {
                    p.id != peer.id
                        && p.relay
                        && link.is_none()
                        && c.links
                            .get(&p.id)
                            .is_some_and(|l| l.ready && l.via.is_none())
                })
                .take(3)
                .cloned()
                .collect();
            let peer = peer.clone();
            let shared = state.clone();
            tokio::spawn(async move {
                for helper in std::iter::once(None).chain(helpers.iter().map(Some)) {
                    if let Ok(Ok(socket)) = timeout(
                        Duration::from_millis(1500),
                        connect(&shared, &peer, helper, None),
                    )
                    .await
                    {
                        let _ = session(&shared, peer, socket, helper.map(|h| h.id.clone()), true)
                            .await;
                        return;
                    }
                }
            });
        }
        if !sync.is_empty()
            && let Err(err) = super::sync_out(&mut w, &sync)
        {
            w.circle.error = Some(
                crate::safe_error(err)["code"]
                    .as_str()
                    .unwrap_or("SYNC_FAILED")
                    .into(),
            );
        }
    }
}
