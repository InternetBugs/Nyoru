//! Explicit rendezvous relay for already encrypted mesh connections.
//!
//! The relay authenticates only the short route ticket. After two clients join
//! the same route it copies opaque bytes in both directions. TLS and all mesh
//! authorization remain end-to-end between the paired devices.

use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};

use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Mutex, Semaphore, oneshot},
    time::timeout,
};
use zeroize::Zeroizing;

use crate::{Error, Result};

const MAX_ROUTE: usize = 128;
const MAX_TOKEN: usize = 256;
const WAIT_FOR_PEER: Duration = Duration::from_secs(120);
const RELAY_IO: Duration = Duration::from_secs(60 * 10);

fn valid_route(bytes: &[u8]) -> bool {
    (1..=MAX_ROUTE).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| !b.is_ascii_control() && !b.is_ascii_whitespace())
}

/// A manually configured relay route. The token is used only by the relay and
/// is never included in the end-to-end TLS stream.
pub struct RelayTicket {
    pub(crate) address: SocketAddr,
    pub(crate) route: String,
    pub(crate) token: Zeroizing<Vec<u8>>,
}

impl RelayTicket {
    pub fn new(
        address: SocketAddr,
        route: impl Into<String>,
        token: impl AsRef<[u8]>,
    ) -> Result<Self> {
        let route = route.into();
        let token = token.as_ref();
        if address.port() == 0
            || !valid_route(route.as_bytes())
            || !(1..=MAX_TOKEN).contains(&token.len())
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            address,
            route,
            token: Zeroizing::new(token.to_vec()),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn route(&self) -> &str {
        &self.route
    }
}

impl Clone for RelayTicket {
    fn clone(&self) -> Self {
        Self {
            address: self.address,
            route: self.route.clone(),
            token: Zeroizing::new(self.token.to_vec()),
        }
    }
}

const MAGIC: &[u8; 5] = b"\0NYR2";
const READY: u8 = 1;
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECTIONS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum Role {
    SyncSend = 1,
    SyncReceive = 2,
    RpcCall = 3,
    RpcServe = 4,
}

impl Role {
    fn opposite(self) -> Self {
        match self {
            Self::SyncSend => Self::SyncReceive,
            Self::SyncReceive => Self::SyncSend,
            Self::RpcCall => Self::RpcServe,
            Self::RpcServe => Self::RpcCall,
        }
    }
}

// Bind each proof to a fresh challenge, protocol, role and exact route bytes.
fn transcript(challenge: &[u8; 32], role: Role, route: &str) -> Vec<u8> {
    [
        MAGIC.as_slice(),
        challenge,
        &[role as u8, route.len() as u8],
        route.as_bytes(),
    ]
    .concat()
}

struct Pending {
    challenge: [u8; 32],
    tx: oneshot::Sender<TcpStream>,
}

type Waiting = Arc<Mutex<HashMap<(String, Role), Pending>>>;

/// The relay authenticates membership only. Device identity and application
/// permissions are still checked end to end after rendezvous.
pub struct RelayServer {
    listener: TcpListener,
    key: hmac::Key,
}

impl RelayServer {
    pub async fn bind(address: SocketAddr, token: impl AsRef<[u8]>) -> Result<Self> {
        let token = token.as_ref();
        if !(1..=MAX_TOKEN).contains(&token.len()) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            listener: TcpListener::bind(address).await?,
            key: hmac::Key::new(hmac::HMAC_SHA256, token),
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.listener.local_addr()?)
    }

    pub async fn run(self) -> Result<()> {
        let pending = Waiting::default();
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        loop {
            let (socket, _) = self.listener.accept().await?;
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                continue;
            };
            let pending = pending.clone();
            let key = self.key.clone();
            tokio::spawn(async move {
                let _slot = slot;
                let _ = accept_client(socket, key, pending).await;
            });
        }
    }
}

async fn authenticate(socket: &mut TcpStream, key: &hmac::Key) -> Result<(String, Role, [u8; 32])> {
    let mut magic = [0; MAGIC.len()];
    socket.read_exact(&mut magic).await?;
    if &magic != MAGIC {
        return Err(Error::Protocol);
    }
    let mut challenge = [0; 32];
    SystemRandom::new()
        .fill(&mut challenge)
        .map_err(|_| Error::Identity)?;
    socket.write_all(&challenge).await?;
    let role = match socket.read_u8().await? {
        1 => Role::SyncSend,
        2 => Role::SyncReceive,
        3 => Role::RpcCall,
        4 => Role::RpcServe,
        _ => return Err(Error::Protocol),
    };
    let len = socket.read_u8().await? as usize;
    if !(1..=MAX_ROUTE).contains(&len) {
        return Err(Error::Protocol);
    }
    let mut route = vec![0; len];
    socket.read_exact(&mut route).await?;
    if !valid_route(&route) {
        return Err(Error::Protocol);
    }
    let route = String::from_utf8(route).map_err(|_| Error::Protocol)?;
    let mut proof = [0; 32];
    socket.read_exact(&mut proof).await?;
    hmac::verify(key, &transcript(&challenge, role, &route), &proof)
        .map_err(|_| Error::Authentication)?;
    Ok((route, role, challenge))
}

async fn accept_client(mut socket: TcpStream, key: hmac::Key, pending: Waiting) -> Result<()> {
    socket.set_nodelay(true)?;
    let (route, role, challenge) = timeout(AUTH_TIMEOUT, authenticate(&mut socket, &key))
        .await
        .map_err(|_| Error::Timeout)??;
    let id = (route.clone(), role);
    let (tx, rx) = oneshot::channel();
    {
        let mut entries = pending.lock().await;
        if let Some(other) = entries.remove(&(route, role.opposite())) {
            return other.tx.send(socket).map_err(|_| Error::Transport);
        }
        if entries.contains_key(&id) {
            return Err(Error::Denied);
        }
        entries.insert(id.clone(), Pending { challenge, tx });
    }
    // Clients must wait for READY. EOF before then means the listener was
    // cancelled. Remove only our own registration, never a newer connection.
    let paired = tokio::select! {
        result = rx => result.map_err(|_| Error::Transport),
        _ = socket.read_u8() => Err(Error::Transport),
        _ = tokio::time::sleep(WAIT_FOR_PEER) => Err(Error::Timeout),
    };
    if paired.is_err() {
        let mut entries = pending.lock().await;
        if entries.get(&id).is_some_and(|p| p.challenge == challenge) {
            entries.remove(&id);
        }
    }
    let mut other = paired?;
    timeout(RELAY_IO, async {
        socket.write_u8(READY).await?;
        other.write_u8(READY).await?;
        tokio::io::copy_bidirectional(&mut socket, &mut other).await
    })
    .await
    .map_err(|_| Error::Timeout)??;
    Ok(())
}

pub(crate) async fn connect(ticket: &RelayTicket, role: Role) -> Result<TcpStream> {
    let mut socket = timeout(AUTH_TIMEOUT, async {
        let mut socket = TcpStream::connect(ticket.address).await?;
        socket.set_nodelay(true)?;
        socket.write_all(MAGIC).await?;
        let mut challenge = [0; 32];
        socket.read_exact(&mut challenge).await?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, &ticket.token);
        let proof = hmac::sign(&key, &transcript(&challenge, role, &ticket.route));
        socket.write_u8(role as u8).await?;
        socket.write_u8(ticket.route.len() as u8).await?;
        socket.write_all(ticket.route.as_bytes()).await?;
        socket.write_all(proof.as_ref()).await?;
        Ok::<_, Error>(socket)
    })
    .await
    .map_err(|_| Error::Timeout)??;
    // Only the receiver can wait here for the full rendezvous window. Calls
    // still have their original outer deadlines and are never replayed.
    if timeout(WAIT_FOR_PEER, socket.read_u8())
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Authentication)?
        != READY
    {
        return Err(Error::Protocol);
    }
    Ok(socket)
}
