#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod relay;
mod rpc;
pub mod tls;
mod wire;

pub use relay::{RelayServer, RelayTicket};
pub use rpc::{MAX_RPC_REQUEST, MAX_RPC_RESPONSE, RpcDirection, RpcProgress};

#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::{Mutex, OnceLock},
    time::Duration,
};

use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
    time::{Instant, timeout, timeout_at},
};
use zeroize::Zeroizing;

const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Intentionally does not include peer-supplied strings, keys or transport details.
#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    #[error("only loopback or an explicit private network address is permitted")]
    Address,
    #[error("invalid workspace, scope, version or payload")]
    Invalid,
    #[error("invalid device identity or trust anchor")]
    Identity,
    #[error("device is not paired")]
    Unpaired,
    #[error("device already paired")]
    AlreadyPaired,
    #[error("device pairing revoked")]
    Revoked,
    #[error("workspace, host or credential outside the approved scope")]
    Denied,
    #[error("duplicate or stale host version")]
    Replay,
    #[error("device TLS authentication or protocol negotiation failed")]
    Authentication,
    #[error("invalid sync frame")]
    Protocol,
    #[error("direct connection failed")]
    Transport,
    #[error("direct connection timed out")]
    Timeout,
    #[error("delivery status unknown, do not automatically resend")]
    Unknown,
}

impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Transport
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// One allowed host and the exact credential IDs approved for this host.
#[derive(Clone)]
pub struct Scope {
    host_id: String,
    credentials: HashSet<String>,
}

impl Scope {
    pub fn host(id: impl Into<String>) -> Self {
        Self {
            host_id: id.into(),
            credentials: HashSet::new(),
        }
    }

    pub fn with_credential(mut self, id: impl Into<String>) -> Self {
        self.credentials.insert(id.into());
        self
    }
}

/// Sensitive bytes are cleared on drop. Never return them via an Agent or Web API.
pub struct Credential {
    pub id: String,
    pub bytes: Zeroizing<Vec<u8>>,
}

/// The certificate and PKCS#8 private key for one local mesh identity.
/// Callers must keep the private key in a local protected file.
pub struct IdentityMaterial {
    pub certificate: Vec<u8>,
    pub private_key: Zeroizing<Vec<u8>>,
}

/// A single, explicitly selected host snapshot. No automatic credential lookup.
pub struct Update {
    pub host_id: String,
    pub version: u64,
    pub metadata: Vec<u8>,
    pub credential: Option<Credential>,
}

impl Update {
    pub fn host(id: impl Into<String>, version: u64, metadata: Vec<u8>) -> Self {
        Self {
            host_id: id.into(),
            version,
            metadata,
            credential: None,
        }
    }

    pub fn with_credential(mut self, id: impl Into<String>, bytes: Vec<u8>) -> Self {
        self.credential = Some(Credential {
            id: id.into(),
            bytes: Zeroizing::new(bytes),
        });
        self
    }
}

fn check_address(addr: SocketAddr) -> Result<()> {
    let allowed = match addr.ip() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
    };
    if allowed { Ok(()) } else { Err(Error::Address) }
}

/// Only accepts explicit loopback, RFC 1918 IPv4 and IPv6 unique-local addresses.
pub struct Listener(TcpListener);

impl Listener {
    pub async fn bind(addr: SocketAddr) -> Result<Self> {
        check_address(addr)?;
        Ok(Self(TcpListener::bind(addr).await?))
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.0.local_addr()?)
    }
}

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

struct Peer {
    tls: tls::MutualTls,
    scopes: HashMap<String, HashSet<String>>,
}

enum Pairing {
    Sync(Peer),
    Rpc(rpc::RpcPeer),
}

/// One identity for one workspace and peer. Share via Arc.
pub struct Node {
    workspace: String,
    identity: tls::Identity,
    peer: OnceLock<Pairing>,
    revoked: watch::Sender<bool>,
    versions: Mutex<HashMap<String, u64>>,
}

impl Node {
    pub fn new(workspace: impl Into<String>) -> Result<Self> {
        let workspace = workspace.into();
        if !valid_id(&workspace) {
            return Err(Error::Invalid);
        }
        Ok(Self::with_identity(workspace, tls::Identity::generate()?))
    }

    fn with_identity(workspace: String, identity: tls::Identity) -> Self {
        Self {
            workspace,
            identity,
            peer: OnceLock::new(),
            revoked: watch::channel(false).0,
            versions: Mutex::default(),
        }
    }

    /// Restore a local identity. The caller must still install the verified peer.
    pub fn from_identity(workspace: impl Into<String>, material: IdentityMaterial) -> Result<Self> {
        let workspace = workspace.into();
        if !valid_id(&workspace) {
            return Err(Error::Invalid);
        }
        let identity = tls::Identity::from_material(material.certificate, material.private_key)?;
        Ok(Self::with_identity(workspace, identity))
    }

    /// Export the exact local identity so a higher layer can persist it in a
    /// protected, local-only file.
    pub fn identity_material(&self) -> IdentityMaterial {
        IdentityMaterial {
            certificate: self.identity.anchor().to_vec(),
            private_key: Zeroizing::new(self.identity.private_key().to_vec()),
        }
    }

    /// Restore the receive-side version fence before accepting network data.
    pub fn restore_version(&self, id: &str, version: u64) -> Result<()> {
        if !self.peer()?.scopes.contains_key(id) {
            return Err(Error::Denied);
        }
        if version > 0 {
            self.check_version(id, version, true)?;
        }
        Ok(())
    }

    /// Public DER certificate. Exchange over an independently authenticated channel.
    pub fn anchor(&self) -> &[u8] {
        self.identity.anchor()
    }

    /// Install the manually confirmed peer and a non-empty, bidirectional allowlist.
    pub fn pair(&self, anchor: &[u8], scopes: impl IntoIterator<Item = Scope>) -> Result<()> {
        self.ensure_active()?;
        if self.peer.get().is_some() {
            return Err(Error::AlreadyPaired);
        }
        let mut allowed = HashMap::new();
        for scope in scopes {
            if !valid_id(&scope.host_id)
                || scope.credentials.iter().any(|id| !valid_id(id))
                || allowed.insert(scope.host_id, scope.credentials).is_some()
            {
                return Err(Error::Invalid);
            }
        }
        if allowed.is_empty() {
            return Err(Error::Invalid);
        }
        let tls = self.identity.pair(anchor)?;
        self.peer
            .set(Pairing::Sync(Peer {
                tls,
                scopes: allowed,
            }))
            .map_err(|_| Error::AlreadyPaired)?;
        self.ensure_active()
    }

    /// Permanently disable this identity and wake pending sends and receives.
    pub fn revoke(&self) {
        self.revoked.send_replace(true);
    }

    fn ensure_active(&self) -> Result<()> {
        if *self.revoked.borrow() {
            Err(Error::Revoked)
        } else {
            Ok(())
        }
    }

    fn peer(&self) -> Result<&Peer> {
        self.ensure_active()?;
        match self.peer.get() {
            Some(Pairing::Sync(peer)) => Ok(peer),
            Some(Pairing::Rpc(_)) => Err(Error::Denied),
            None => Err(Error::Unpaired),
        }
    }

    /// Send exactly one update. No retries. Unknown means the peer may have accepted it.
    pub async fn send(&self, addr: SocketAddr, update: &Update) -> Result<()> {
        let peer = self.peer()?;
        check_address(addr)?;
        let header = wire::Header::new(&self.workspace, update);
        header.validate(&self.workspace, &peer.scopes)?;
        let mut revoked = self.revoked.subscribe();
        let deadline = Instant::now() + IO_TIMEOUT;
        let propose = async {
            let mut socket = peer.tls.connect(addr).await?;
            header.propose(&mut socket).await?;
            Ok::<_, Error>(socket)
        };
        let mut socket = tokio::select! {
            biased;
            _ = revoked.wait_for(|v| *v) => return Err(Error::Revoked),
            result = timeout_at(deadline, propose) => result.map_err(|_| Error::Timeout)??,
        };
        self.ensure_active()?;
        // From the first payload write onward even a local cancellation may be
        // too late. Report ambiguity instead of implying a retry is safe.
        tokio::select! {
            biased;
            _ = revoked.wait_for(|v| *v) => Err(Error::Unknown),
            result = timeout_at(deadline, wire::send_payload(&mut socket, update)) => result.unwrap_or(Err(Error::Unknown)),
        }
    }

    /// Send through a configured relay. Direct and relay paths are separate
    /// calls so a caller can decide explicitly after a direct path fails. A
    /// direct failure before dispatch remains safe to inspect and retry by
    /// path, while an Unknown result is never retried here.
    pub async fn send_via_relay(&self, ticket: &RelayTicket, update: &Update) -> Result<()> {
        let peer = self.peer()?;
        let header = wire::Header::new(&self.workspace, update);
        header.validate(&self.workspace, &peer.scopes)?;
        let mut revoked = self.revoked.subscribe();
        let deadline = Instant::now() + IO_TIMEOUT;
        let propose = async {
            let tcp = relay::connect(ticket, relay::Role::SyncSend).await?;
            let mut socket = peer.tls.connect_stream(tcp).await?;
            header.propose(&mut socket).await?;
            Ok::<_, Error>(socket)
        };
        let mut socket = tokio::select! {
            biased;
            _ = revoked.wait_for(|v| *v) => return Err(Error::Revoked),
            result = timeout_at(deadline, propose) => result.map_err(|_| Error::Timeout)??,
        };
        self.ensure_active()?;
        tokio::select! {
            biased;
            _ = revoked.wait_for(|v| *v) => Err(Error::Unknown),
            result = timeout_at(deadline, wire::send_payload(&mut socket, update)) => result.unwrap_or(Err(Error::Unknown)),
        }
    }

    /// Accept one connection. The idle wait is cancellable and has no deadline.
    pub async fn receive(&self, listener: &Listener) -> Result<Update> {
        self.receive_with(listener, |update| async { Ok(update) })
            .await
    }

    pub async fn receive_via_relay(&self, ticket: &RelayTicket) -> Result<Update> {
        self.receive_via_relay_with(ticket, |update| async { Ok(update) })
            .await
    }

    /// Reserve the version, then acknowledge only when the receiver accepts the
    /// snapshot. Failed or cancelled imports also consume their version. The
    /// callback must recheck its authorization before committing local changes.
    pub async fn receive_with<T, F, Fut>(&self, listener: &Listener, apply: F) -> Result<T>
    where
        F: FnOnce(Update) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let peer = self.peer()?;
        let mut revoked = self.revoked.subscribe();
        let transfer = async {
            let (tcp, addr) = listener.0.accept().await?;
            check_address(addr)?;
            self.receive_connection(peer, tcp).await
        };
        let (mut socket, update) = tokio::select! {
            biased;
            _ = revoked.wait_for(|v| *v) => return Err(Error::Revoked),
            result = transfer => result?,
        };

        // A concurrent receive or revocation can win while bytes are in flight.
        // Once accepted, return the update even if the acknowledgement is lost.
        let result = match self.check_version(&update.host_id, update.version, true) {
            Ok(()) => apply(update).await,
            Err(error) => Err(error),
        };
        let status = result.as_ref().map(|_| ()).map_err(|err| *err);
        let _ = timeout(Duration::from_secs(1), wire::respond(&mut socket, status)).await;
        result
    }

    pub async fn receive_via_relay_with<T, F, Fut>(
        &self,
        ticket: &RelayTicket,
        apply: F,
    ) -> Result<T>
    where
        F: FnOnce(Update) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let peer = self.peer()?;
        let mut revoked = self.revoked.subscribe();
        let transfer = async {
            let tcp = relay::connect(ticket, relay::Role::SyncReceive).await?;
            self.receive_connection(peer, tcp).await
        };
        let (mut socket, update) = tokio::select! {
            biased;
            _ = revoked.wait_for(|v| *v) => return Err(Error::Revoked),
            result = transfer => result?,
        };
        let result = match self.check_version(&update.host_id, update.version, true) {
            Ok(()) => apply(update).await,
            Err(error) => Err(error),
        };
        let status = result.as_ref().map(|_| ()).map_err(|err| *err);
        let _ = timeout(Duration::from_secs(1), wire::respond(&mut socket, status)).await;
        result
    }

    async fn receive_connection(
        &self,
        peer: &Peer,
        tcp: TcpStream,
    ) -> Result<(tokio_rustls::server::TlsStream<TcpStream>, Update)> {
        timeout(IO_TIMEOUT, async {
            let mut socket = peer.tls.accept(tcp).await?;
            let header = wire::Header::read(&mut socket).await?;
            let check = header
                .validate(&self.workspace, &peer.scopes)
                .and_then(|_| self.check_version(&header.host_id, header.version, false));
            wire::respond(&mut socket, check).await?;
            let update = header.read_payload(&mut socket).await?;
            Ok::<_, Error>((socket, update))
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    fn check_version(&self, id: &str, version: u64, commit: bool) -> Result<()> {
        let mut versions = self.versions.lock().map_err(|_| Error::Invalid)?;
        let revoked = self.revoked.borrow();
        if *revoked {
            return Err(Error::Revoked);
        }
        if version <= versions.get(id).copied().unwrap_or(0) {
            return Err(Error::Replay);
        }
        if commit {
            versions.insert(id.to_owned(), version);
        }
        Ok(())
    }
}
