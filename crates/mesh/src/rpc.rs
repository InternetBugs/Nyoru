//! One opaque request and one response per mutually authenticated connection.
//! The Daemon owns method, host, token, lease and operation-ID checks.

use std::{future::Future, net::SocketAddr, time::Duration};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::Mutex,
    time::timeout,
};
use zeroize::Zeroizing;

use crate::{Error, Listener, Node, Pairing, Result, check_address, tls, wire};

#[cfg(test)]
mod tests;

const ALPN: &[u8] = b"nyoru-rpc/1";
const DEADLINE: Duration = Duration::from_secs(30);
pub const MAX_RPC_REQUEST: usize = 256 * 1024;
pub const MAX_RPC_RESPONSE: usize = 1024 * 1024;

pub enum RpcDirection {
    Sent,
    Received,
}

/// Progress belongs to one pairing. Persist before offering or dispatching a request.
pub struct RpcProgress {
    pub sent: u64,
    pub received: u64,
    pub save: Box<dyn Fn(RpcDirection, u64) -> Result<()> + Send + Sync>,
}

pub(super) struct RpcPeer {
    progress: Option<RpcProgress>,
    tls: tls::MutualTls,
    // At most one active call in each direction. No unbounded replay cache.
    sent: Mutex<u64>,
    received: Mutex<u64>,
}

impl Node {
    /// Configure a fresh Node exclusively for RPC with the verified DER anchor.
    pub fn pair_rpc(&self, anchor: &[u8]) -> Result<()> {
        self.pair_rpc_with_progress(anchor, None)
    }

    pub fn pair_rpc_with_progress(
        &self,
        anchor: &[u8],
        progress: Option<RpcProgress>,
    ) -> Result<()> {
        self.ensure_active()?;
        if self.peer.get().is_some() {
            return Err(Error::AlreadyPaired);
        }
        let rpc = RpcPeer {
            tls: self.identity.pair_protocol(anchor, ALPN)?,
            sent: Mutex::new(progress.as_ref().map_or(0, |p| p.sent)),
            received: Mutex::new(progress.as_ref().map_or(0, |p| p.received)),
            progress,
        };
        self.peer
            .set(Pairing::Rpc(rpc))
            .map_err(|_| Error::AlreadyPaired)?;
        self.ensure_active()
    }

    fn rpc_peer(&self) -> Result<&RpcPeer> {
        self.ensure_active()?;
        match self.peer.get() {
            Some(Pairing::Rpc(peer)) => Ok(peer),
            Some(Pairing::Sync(_)) => Err(Error::Denied),
            None => Err(Error::Unpaired),
        }
    }

    /// Send once. After a possible dispatch any missing/invalid response is Unknown.
    pub async fn rpc(&self, addr: SocketAddr, bytes: &[u8]) -> Result<Vec<u8>> {
        let peer = self.rpc_peer()?;
        check_address(addr)?;
        if !(1..=MAX_RPC_REQUEST).contains(&bytes.len()) {
            return Err(Error::Invalid);
        }
        let mut revoked = self.revoked.subscribe();
        let mut started = false;
        let call = async {
            let mut seq = peer.sent.lock().await;
            self.ensure_active()?;
            let mut socket = peer.tls.connect(addr).await?;
            *seq = seq.checked_add(1).ok_or(Error::Invalid)?;
            if let Some(progress) = &peer.progress {
                (progress.save)(RpcDirection::Sent, *seq)?;
            }
            offer(&mut socket, &self.workspace, *seq, bytes.len()).await?;
            self.ensure_active()?;
            started = true;
            socket.write_all(bytes).await?;
            socket.flush().await?;
            let len = socket.read_u32().await? as usize;
            if !(1..=MAX_RPC_RESPONSE).contains(&len) {
                return Err(Error::Protocol);
            }
            read_body(&mut socket, len).await
        };
        let result = tokio::select! {
            biased;
            _ = revoked.wait_for(|v| *v) => Err(Error::Revoked),
            result = timeout(DEADLINE, call) => result.unwrap_or(Err(Error::Timeout)),
        };
        if started && result.is_err() {
            Err(Error::Unknown)
        } else {
            result
        }
    }

    pub async fn rpc_via_relay(
        &self,
        ticket: &crate::RelayTicket,
        bytes: &[u8],
    ) -> Result<Vec<u8>> {
        let peer = self.rpc_peer()?;
        if !(1..=MAX_RPC_REQUEST).contains(&bytes.len()) {
            return Err(Error::Invalid);
        }
        let mut revoked = self.revoked.subscribe();
        let mut started = false;
        let call = async {
            let mut seq = peer.sent.lock().await;
            self.ensure_active()?;
            let tcp = crate::relay::connect(ticket, crate::relay::Role::RpcCall).await?;
            let mut socket = peer.tls.connect_stream(tcp).await?;
            *seq = seq.checked_add(1).ok_or(Error::Invalid)?;
            if let Some(progress) = &peer.progress {
                (progress.save)(RpcDirection::Sent, *seq)?;
            }
            offer(&mut socket, &self.workspace, *seq, bytes.len()).await?;
            self.ensure_active()?;
            started = true;
            socket.write_all(bytes).await?;
            socket.flush().await?;
            let len = socket.read_u32().await? as usize;
            if !(1..=MAX_RPC_RESPONSE).contains(&len) {
                return Err(Error::Protocol);
            }
            read_body(&mut socket, len).await
        };
        let result = tokio::select! {
            biased;
            _ = revoked.wait_for(|v| *v) => Err(Error::Revoked),
            result = timeout(DEADLINE, call) => result.unwrap_or(Err(Error::Timeout)),
        };
        if started && result.is_err() {
            Err(Error::Unknown)
        } else {
            result
        }
    }

    /// Accept one call. Validate application permissions inside the handler.
    /// Revocation drops the handler future but cannot undo already dispatched work.
    pub async fn serve_rpc<F, Fut>(&self, listener: &Listener, handler: F) -> Result<()>
    where
        F: FnOnce(Vec<u8>) -> Fut,
        Fut: Future<Output = Result<Vec<u8>>>,
    {
        let peer = self.rpc_peer()?;
        let mut revoked = self.revoked.subscribe();
        let serve = async {
            let (tcp, addr) = listener.0.accept().await?;
            check_address(addr)?;
            self.serve_rpc_socket(peer, tcp, handler).await
        };
        tokio::select! {
            biased;
            _ = revoked.wait_for(|v| *v) => Err(Error::Revoked),
            result = serve => result,
        }
    }

    pub async fn serve_rpc_via_relay<F, Fut>(
        &self,
        ticket: &crate::RelayTicket,
        handler: F,
    ) -> Result<()>
    where
        F: FnOnce(Vec<u8>) -> Fut,
        Fut: Future<Output = Result<Vec<u8>>>,
    {
        let peer = self.rpc_peer()?;
        let mut revoked = self.revoked.subscribe();
        let serve = async {
            let tcp = crate::relay::connect(ticket, crate::relay::Role::RpcServe).await?;
            self.serve_rpc_socket(peer, tcp, handler).await
        };
        tokio::select! {
            biased;
            _ = revoked.wait_for(|v| *v) => Err(Error::Revoked),
            result = serve => result,
        }
    }

    async fn serve_rpc_socket<F, Fut>(
        &self,
        peer: &RpcPeer,
        tcp: tokio::net::TcpStream,
        handler: F,
    ) -> Result<()>
    where
        F: FnOnce(Vec<u8>) -> Fut,
        Fut: Future<Output = Result<Vec<u8>>>,
    {
        let mut last = peer.received.lock().await;
        timeout(DEADLINE, async {
            let mut socket = peer.tls.accept(tcp).await?;
            let workspace_len = socket.read_u8().await? as usize;
            let mut workspace = [0; 128];
            if workspace_len > workspace.len() {
                return Err(Error::Protocol);
            }
            socket.read_exact(&mut workspace[..workspace_len]).await?;
            let seq = socket.read_u64().await?;
            let len = socket.read_u32().await? as usize;
            let check = if &workspace[..workspace_len] != self.workspace.as_bytes() {
                Err(Error::Denied)
            } else if seq <= *last {
                Err(Error::Replay)
            } else if !(1..=MAX_RPC_REQUEST).contains(&len) {
                Err(Error::Protocol)
            } else {
                self.ensure_active()
            };
            wire::respond(&mut socket, check).await?;
            let request = read_body(&mut socket, len).await?;
            self.ensure_active()?;
            if let Some(progress) = &peer.progress {
                (progress.save)(RpcDirection::Received, seq)?;
            }
            *last = seq;
            let reply = Zeroizing::new(handler(request).await?);
            self.ensure_active()?;
            if !(1..=MAX_RPC_RESPONSE).contains(&reply.len()) {
                return Err(Error::Invalid);
            }
            socket.write_u32(reply.len() as u32).await?;
            socket.write_all(&reply).await?;
            socket.flush().await?;
            Ok(())
        })
        .await
        .map_err(|_| Error::Timeout)?
    }
}

// Only non-secret routing metadata precedes approval, inside the TLS connection.
async fn offer(
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    workspace: &str,
    seq: u64,
    len: usize,
) -> Result<()> {
    socket.write_u8(workspace.len() as u8).await?;
    socket.write_all(workspace.as_bytes()).await?;
    socket.write_u64(seq).await?;
    socket.write_u32(len as u32).await?;
    socket.flush().await?;
    wire::status(socket.read_u8().await?)
}

async fn read_body(socket: &mut (impl AsyncRead + Unpin), len: usize) -> Result<Vec<u8>> {
    let mut body = Zeroizing::new(vec![0; len]);
    socket.read_exact(&mut body).await?;
    Ok(std::mem::take(&mut *body))
}
