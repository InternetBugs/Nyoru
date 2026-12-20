//! Explicit rendezvous relay for already encrypted mesh connections.
//!
//! The relay authenticates only the short route ticket. After two clients join
//! the same route it copies opaque bytes in both directions. TLS and all mesh
//! authorization remain end-to-end between the paired devices.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Mutex,
    time::timeout,
};
use zeroize::Zeroizing;

use crate::{Error, Result};

const MAX_ROUTE: usize = 128;
const MAX_TOKEN: usize = 256;
const WAIT_FOR_PEER: Duration = Duration::from_secs(30);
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
    pub fn new(address: SocketAddr, route: impl Into<String>, token: impl AsRef<[u8]>) -> Result<Self> {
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

struct Pending {
    nonce: u128,
    inserted: Instant,
    socket: TcpStream,
}

/// Small explicit relay used by a deployment that has a reachable address.
/// It does not terminate TLS, parse mesh frames, or expose credential bytes.
pub struct RelayServer {
    listener: TcpListener,
    token: Zeroizing<Vec<u8>>,
}

impl RelayServer {
    pub async fn bind(address: SocketAddr, token: impl AsRef<[u8]>) -> Result<Self> {
        let token = token.as_ref();
        if !(1..=MAX_TOKEN).contains(&token.len()) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            listener: TcpListener::bind(address).await?,
            token: Zeroizing::new(token.to_vec()),
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.listener.local_addr()?)
    }

    /// Serve until the task is cancelled or the listener fails.
    pub async fn run(self) -> Result<()> {
        let pending = Arc::new(Mutex::new(HashMap::<String, Pending>::new()));
        loop {
            let (socket, _) = self.listener.accept().await?;
            let pending = pending.clone();
            let token = self.token.clone();
            tokio::spawn(async move {
                let _ = accept_client(socket, token, pending).await;
            });
        }
    }
}

async fn accept_client(
    mut socket: TcpStream,
    token: Zeroizing<Vec<u8>>,
    pending: Arc<Mutex<HashMap<String, Pending>>>,
) -> Result<()> {
    let route_len = socket.read_u8().await? as usize;
    if !(1..=MAX_ROUTE).contains(&route_len) {
        return Err(Error::Protocol);
    }
    let mut route = vec![0; route_len];
    socket.read_exact(&mut route).await?;
    if !valid_route(&route) {
        return Err(Error::Protocol);
    }
    let route = String::from_utf8(route).map_err(|_| Error::Protocol)?;
    let token_len = socket.read_u16().await? as usize;
    if !(1..=MAX_TOKEN).contains(&token_len) {
        return Err(Error::Protocol);
    }
    let mut supplied = Zeroizing::new(vec![0; token_len]);
    socket.read_exact(&mut supplied).await?;
    if supplied.as_slice() != token.as_slice() {
        return Err(Error::Authentication);
    }

    let nonce = u128::from_le_bytes(*uuid::Uuid::new_v4().as_bytes());
    let mut socket = Some(socket);
    let other = {
        let mut entries = pending.lock().await;
        match entries.remove(&route) {
            Some(entry) => Some(entry.socket),
            None => {
                entries.insert(
                    route.clone(),
                    Pending {
                        nonce,
                        inserted: Instant::now(),
                        socket: socket.take().expect("socket is present"),
                    },
                );
                None
            }
        }
    };
    match other {
        None => {
            let pending_for_cleanup = pending.clone();
            tokio::spawn(async move {
                tokio::time::sleep(WAIT_FOR_PEER).await;
                let mut entries = pending_for_cleanup.lock().await;
                if entries.get(&route).is_some_and(|entry| {
                    entry.nonce == nonce && entry.inserted.elapsed() >= WAIT_FOR_PEER
                }) {
                    entries.remove(&route);
                }
            });
            Ok(())
        }
        Some(mut other) => {
            let mut socket = socket.expect("socket is present when pairing");
            let _ = timeout(RELAY_IO, tokio::io::copy_bidirectional(&mut socket, &mut other)).await;
            Ok(())
        }
    }
}

pub(crate) async fn connect(ticket: &RelayTicket) -> Result<TcpStream> {
    let mut socket = TcpStream::connect(ticket.address).await?;
    socket.write_u8(ticket.route.len() as u8).await?;
    socket.write_all(ticket.route.as_bytes()).await?;
    socket.write_u16(ticket.token.len() as u16).await?;
    socket.write_all(&ticket.token).await?;
    socket.flush().await?;
    Ok(socket)
}
