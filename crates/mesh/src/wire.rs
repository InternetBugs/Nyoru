//! One length-bounded offer per mutually authenticated connection. The peer must
//! approve the offer before any host metadata or credential bytes are written.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroizing;

use crate::{Credential, Error, Result, Update};

const MAX_HEADER: usize = 4096;
const MAX_METADATA: usize = 256 * 1024;
const MAX_SECRET: usize = 64 * 1024;
const OK: u8 = 0;
const DENIED: u8 = 1;
const REPLAY: u8 = 2;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Header {
    workspace: String,
    pub host_id: String,
    pub version: u64,
    metadata_len: usize,
    credential_id: Option<String>,
    credential_len: usize,
}

impl Header {
    pub fn new(workspace: &str, update: &Update) -> Self {
        Self {
            workspace: workspace.to_owned(),
            host_id: update.host_id.clone(),
            version: update.version,
            metadata_len: update.metadata.len(),
            credential_id: update.credential.as_ref().map(|c| c.id.clone()),
            credential_len: update.credential.as_ref().map_or(0, |c| c.bytes.len()),
        }
    }

    pub fn validate(
        &self,
        workspace: &str,
        scopes: &HashMap<String, HashSet<String>>,
    ) -> Result<()> {
        if self.version == 0
            || !(1..=MAX_METADATA).contains(&self.metadata_len)
            || self.credential_len > MAX_SECRET
            || self.credential_id.is_some() != (self.credential_len > 0)
        {
            return Err(Error::Invalid);
        }
        let allowed = scopes.get(&self.host_id).ok_or(Error::Denied)?;
        if self.workspace != workspace
            || self
                .credential_id
                .as_ref()
                .is_some_and(|id| !allowed.contains(id))
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub async fn propose(&self, socket: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<()> {
        let header = serde_json::to_vec(self).map_err(|_| Error::Invalid)?;
        if header.len() > MAX_HEADER {
            return Err(Error::Invalid);
        }
        socket.write_u16(header.len() as u16).await?;
        socket.write_all(&header).await?;
        socket.flush().await?;
        status(socket.read_u8().await?)
    }

    pub async fn read(socket: &mut (impl AsyncRead + Unpin)) -> Result<Self> {
        let len = socket.read_u16().await? as usize;
        if !(1..=MAX_HEADER).contains(&len) {
            return Err(Error::Protocol);
        }
        let mut header = vec![0; len];
        socket.read_exact(&mut header).await?;
        serde_json::from_slice(&header).map_err(|_| Error::Protocol)
    }

    pub async fn read_payload(self, socket: &mut (impl AsyncRead + Unpin)) -> Result<Update> {
        let mut metadata = vec![0; self.metadata_len];
        socket.read_exact(&mut metadata).await?;
        let credential = if let Some(id) = self.credential_id {
            let mut bytes = Zeroizing::new(vec![0; self.credential_len]);
            socket.read_exact(&mut bytes).await?;
            Some(Credential { id, bytes })
        } else {
            None
        };
        Ok(Update {
            host_id: self.host_id,
            version: self.version,
            metadata,
            credential,
        })
    }
}

pub(crate) async fn respond(
    socket: &mut (impl AsyncWrite + Unpin),
    result: Result<()>,
) -> Result<()> {
    let response = match result {
        Ok(()) => OK,
        Err(Error::Replay) => REPLAY,
        Err(_) => DENIED,
    };
    socket.write_u8(response).await?;
    socket.flush().await?;
    result
}

pub(crate) fn status(code: u8) -> Result<()> {
    match code {
        OK => Ok(()),
        DENIED => Err(Error::Denied),
        REPLAY => Err(Error::Replay),
        _ => Err(Error::Protocol),
    }
}

pub(crate) async fn send_payload(
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    update: &Update,
) -> Result<()> {
    socket
        .write_all(&update.metadata)
        .await
        .map_err(|_| Error::Unknown)?;
    if let Some(credential) = &update.credential {
        socket
            .write_all(&credential.bytes)
            .await
            .map_err(|_| Error::Unknown)?;
    }
    socket.flush().await.map_err(|_| Error::Unknown)?;
    match status(socket.read_u8().await.map_err(|_| Error::Unknown)?) {
        Err(Error::Protocol) => Err(Error::Unknown),
        result => result,
    }
}
