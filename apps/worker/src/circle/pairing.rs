use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use nyoru_protocol::{receive, send};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::oneshot,
    time::{Duration, timeout},
};

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Invitation {
    pub issuer: Card,
    pub expires: u64,
    pub nonce: String,
    pub helpers: Vec<Card>,
    pub permits: BTreeMap<String, String>,
    signature: String,
}

impl Invitation {
    fn message(&self) -> Result<String> {
        Ok(serde_json::to_string(&(
            "nyoru/invite/1",
            &self.issuer,
            self.expires,
            &self.nonce,
            &self.helpers,
            &self.permits,
        ))?)
    }
    pub fn preview(&self) -> Value {
        json!({"link":format!("nyoru://pair/{}",URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).unwrap())),
            "expires":self.expires,"device":self.issuer.summary()})
    }
    fn parse(req: &Value) -> Result<Self> {
        let input = text_field(req, "link", 32768)?
            .trim()
            .strip_prefix("nyoru://pair/")
            .ok_or_else(invalid)?;
        let decoded = URL_SAFE_NO_PAD.decode(input).map_err(|_| invalid())?;
        let ticket: Self = serde_json::from_slice(&decoded).map_err(|_| invalid())?;
        ensure!(
            ticket.expires > unix() && ticket.expires <= unix() + 660,
            "CIRCLE_EXPIRED"
        );
        let card = &ticket.issuer;
        card.verify()?;
        ensure!(
            ticket.helpers.len() <= 3
                && crate::engine::verify_proof(
                    &card.id,
                    &card.key,
                    &ticket.signature,
                    &ticket.message()?
                ),
            "FORBIDDEN"
        );
        for helper in &ticket.helpers {
            helper.verify()?;
        }
        Ok(ticket)
    }
}

#[derive(Serialize)]
pub(super) struct Pending {
    pub expires: u64,
    device: Value,
    code: String,
    attempt: String,
    approving: bool,
    first: bool,
    confirmed: bool,
    #[serde(skip)]
    consent: Option<oneshot::Sender<Consent>>,
    #[serde(skip)]
    _lifetime: oneshot::Sender<()>,
}

#[derive(Serialize, Deserialize)]
struct Consent {
    admin: bool,
    #[serde(default)]
    manage_here: bool,
}

impl Circle {
    pub(super) fn confirm(&mut self, req: &Value, op: &str) -> Result<Value> {
        if op == "circle_cancel" {
            self.pending = None;
            self.invitation = None;
            return Ok(self.info());
        }
        let p = self.pending.as_mut().context("CIRCLE_EXPIRED")?;
        ensure!(
            p.expires > unix() && req["attempt"] == p.attempt && req["code"] == p.code,
            "CIRCLE_EXPIRED"
        );
        let choice = Consent {
            admin: p.approving && req["admin"] == true,
            manage_here: p.first && p.approving && req["manage_here"] != false,
        };
        p.consent
            .take()
            .context("CIRCLE_USED")?
            .send(choice)
            .map_err(|_| anyhow::anyhow!("CIRCLE_EXPIRED"))?;
        p.confirmed = true;
        Ok(json!({"waiting":true}))
    }
}

pub(super) async fn start(state: &Shared, req: &Value, op: &str) -> Result<Value> {
    if op == "circle_prepare" {
        let invitation = Invitation::parse(req)?;
        return Ok(json!({"device":invitation.issuer.summary(), "expires":invitation.expires}));
    }
    network::listen(state).await?;
    let mut w = state.lock().await;
    let c = &mut w.circle;
    ensure!(
        c.settings.mode != "offline" && (!c.joined() || c.admin()),
        "FORBIDDEN"
    );
    ensure!(
        c.pending.as_ref().is_none_or(|p| p.expires <= unix()),
        "CIRCLE_BUSY"
    );
    c.error = None;
    if op == "circle_invite" {
        let mut issuer = c.settings.local.clone();
        if let Some(addresses) = req.get("addresses") {
            issuer.addresses = serde_json::from_value(addresses.clone()).map_err(|_| invalid())?;
            check_addresses(&issuer.addresses)?;
            issuer.sign(&c.device)?;
        }
        let helpers: Vec<_> = c
            .settings
            .roster
            .members
            .values()
            .filter(|peer| peer.relay && c.links.get(&peer.id).is_some_and(|l| l.via.is_none()))
            .take(3)
            .cloned()
            .collect();
        ensure!(
            !issuer.addresses.is_empty() || !helpers.is_empty(),
            "NO_ADDRESS"
        );
        let expires = unix() + 600;
        let permits = helpers
            .iter()
            .map(|card| {
                let proof = c
                    .device
                    .sign(&format!("nyoru/assist/1|{}|{expires}", card.id));
                (card.id.clone(), format!("{expires}:{proof}"))
            })
            .collect();
        let mut invite = Invitation {
            issuer,
            expires,
            helpers,
            permits,
            nonce: nyoru_protocol::new_secret(),
            signature: String::new(),
        };
        invite.signature = c.device.sign(&invite.message()?);
        c.invitation = Some(invite.clone());
        return Ok(invite.preview());
    }
    let invite = Invitation::parse(req)?;
    ensure!(
        invite.issuer.id != c.device.id && !c.active(&invite.issuer.id),
        "CIRCLE_USED"
    );
    drop(w);
    let (tx, rx) = oneshot::channel();
    let shared = state.clone();
    tokio::spawn(async move {
        if let Err(e) = network::join(&shared, invite, tx).await {
            shared.lock().await.circle.error = Some(
                crate::safe_error(e)["code"]
                    .as_str()
                    .unwrap_or("PEER_UNREACHABLE")
                    .into(),
            );
        }
    });
    timeout(Duration::from_secs(12), rx)
        .await
        .context("PEER_UNREACHABLE")?
        .context("PEER_UNREACHABLE")?;
    Ok(state.lock().await.circle.info())
}

#[derive(Serialize, Deserialize)]
struct Hello {
    nonce: String,
    joined: bool,
    challenge: String,
}

pub(super) async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    state: &Shared,
    socket: &mut S,
    peer: &Card,
    outgoing: Option<(Invitation, oneshot::Sender<()>)>,
) -> Result<()> {
    let client = outgoing.is_some();
    let (ticket, local_joined, local_id) = {
        let w = state.lock().await;
        let c = &w.circle;
        let invite = outgoing
            .as_ref()
            .map(|v| &v.0)
            .or(c.invitation.as_ref())
            .context("CIRCLE_EXPIRED")?;
        (invite.clone(), c.joined(), c.device.id.clone())
    };
    let mine = Hello {
        nonce: ticket.nonce.clone(),
        joined: local_joined,
        challenge: Uuid::new_v4().to_string(),
    };
    // Only the holder of the link can start a confirmation on the issuing device.
    if client {
        send(socket, &mine).await?;
    }
    let other: Hello = timeout(Duration::from_secs(6), receive(socket, 1024)).await??;
    ensure!(
        other.nonce == mine.nonce && ticket.expires > unix(),
        "CIRCLE_EXPIRED"
    );
    ensure!(!(other.joined && local_joined), "CIRCLE_EXISTS");
    if !client {
        send(socket, &mine).await?;
    }
    let first = !local_joined && !other.joined;
    let approving = local_joined || (first && client);
    let mut transcript = [
        (local_id.clone(), mine.challenge),
        (peer.id.clone(), other.challenge),
    ];
    transcript.sort();
    let hash = Sha256::digest(serde_json::to_vec(&(&ticket.signature, transcript))?);
    let code = format!(
        "{:06}",
        u32::from_be_bytes(hash[..4].try_into()?) % 1_000_000
    );
    let attempt = Uuid::new_v4().to_string();
    let (consent, rx) = oneshot::channel();
    let (lifetime, cancelled) = oneshot::channel();
    {
        let mut w = state.lock().await;
        let c = &mut w.circle;
        ensure!(!local_joined || c.admin(), "FORBIDDEN");
        ensure!(
            c.settings.mode != "offline"
                && c.joined() == local_joined
                && c.pending.as_ref().is_none_or(|p| p.expires <= unix()),
            "CIRCLE_BUSY"
        );
        if !client {
            ensure!(
                c.invitation
                    .as_ref()
                    .is_some_and(|i| i.nonce == ticket.nonce),
                "CIRCLE_EXPIRED"
            );
        }
        c.invitation = None;
        c.pending = Some(Pending {
            expires: ticket.expires,
            device: peer.summary(),
            code,
            attempt: attempt.clone(),
            approving,
            first,
            confirmed: false,
            consent: Some(consent),
            _lifetime: lifetime,
        });
    }
    if let Some((_, tx)) = outgoing {
        let _ = tx.send(());
    }
    let exchange = async {
        let (read, write) = tokio::io::split(&mut *socket);
        let mut reader = read;
        let mut writer = write;
        let local = async {
            let decision = rx.await.context("CIRCLE_CANCELLED")?;
            send(&mut writer, &decision).await?;
            Ok::<_, anyhow::Error>(decision)
        };
        let (mine, other) = tokio::try_join!(local, receive::<Consent>(&mut reader, 1024))?;
        let decision = if approving { &mine } else { &other };
        let founder = if first {
            approving == decision.manage_here
        } else {
            local_joined
        };
        let mut next = state.lock().await.circle.settings.clone();
        let mut log = next.roster.clone();
        if founder {
            // The invitation may advertise a temporary route. Only the device's
            // regular signed card belongs in the permanent membership log.
            let member: Card = receive(&mut reader, 16384).await?;
            ensure!(
                member.id == peer.id && member.cert == peer.cert,
                "FORBIDDEN"
            );
            let device = state.lock().await.device.clone();
            if first {
                log.append(
                    &device,
                    Decision::Create {
                        founder: next.local.clone(),
                        circle: Uuid::new_v4().to_string(),
                    },
                )?;
            }
            log.append(
                &device,
                Decision::Admit {
                    member,
                    admin: decision.admin,
                    invitation: ticket.signature.clone(),
                },
            )?;
            send(&mut writer, &log.log).await?;
            ensure!(
                receive::<String>(&mut reader, 256).await? == log.head(),
                "FORBIDDEN"
            );
        } else {
            send(&mut writer, &next.local).await?;
            let entries: Vec<roster::Entry> = receive(&mut reader, 4 * 1024 * 1024).await?;
            log.extend(&entries)?;
            let entry = entries.last().context("FORBIDDEN")?;
            ensure!(
                entry.author == peer.id
                    && log
                        .members
                        .get(&peer.id)
                        .is_some_and(|c| c.cert == peer.cert)
                    && matches!(&entry.decision,Decision::Admit{member,invitation,admin}
                if member == &next.local &&
                    invitation == &ticket.signature && *admin == decision.admin),
                "FORBIDDEN"
            );
            send(&mut writer, &log.head()).await?;
        }
        let mut w = state.lock().await;
        let c = &mut w.circle;
        ensure!(
            c.pending.as_ref().is_some_and(|p| p.attempt == attempt)
                && c.settings.roster.head() == next.roster.head()
                && ticket.expires > unix(),
            "CIRCLE_EXPIRED"
        );
        next = c.settings.clone();
        log.update_card(&next.local)?;
        next.roster = log;
        next.cleared.remove(&peer.id);
        next.receipts.remove(&peer.id);
        c.save(next)?;
        c.error = None;
        Ok(())
    };
    let result = tokio::select! {
        result = timeout(Duration::from_secs(ticket.expires.saturating_sub(unix())), exchange) => result,
        _ = cancelled => bail!("CIRCLE_CANCELLED")
    };
    let mut w = state.lock().await;
    if w.circle
        .pending
        .as_ref()
        .is_some_and(|p| p.attempt == attempt)
    {
        w.circle.pending = None;
        w.circle.error = Some("CIRCLE_CANCELLED".into());
    }
    result.context("CIRCLE_EXPIRED")?
}
