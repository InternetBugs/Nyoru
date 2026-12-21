use std::{net::SocketAddr, sync::Arc};

use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};
use tokio_rustls::{
    TlsAcceptor, TlsConnector, client,
    rustls::{
        ClientConfig, CommonState, RootCertStore, ServerConfig,
        client::Resumption,
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, ServerName},
        server::WebPkiClientVerifier,
        sign::{CertifiedKey, SingleCertAndKey},
        version::TLS13,
    },
    server,
};
use zeroize::Zeroizing;

use crate::{Error, Result};

// Used only for X.509 SAN verification. TcpStream connects to a numeric address.
const NAME: &str = "device.nyoru.invalid";
const ALPN: &[u8] = b"nyoru-mesh/1";

pub struct Identity {
    cert: CertificateDer<'static>,
    resolver: Arc<SingleCertAndKey>,
    private_key: Zeroizing<Vec<u8>>,
}

impl Identity {
    pub fn generate() -> Result<Self> {
        let generated = rcgen::generate_simple_self_signed(vec![NAME.to_owned()])
            .map_err(|_| Error::Identity)?;
        let key_pair = Zeroizing::new(generated.signing_key);
        Self::from_material(
            generated.cert.der().to_vec(),
            Zeroizing::new(key_pair.serialized_der().to_vec()),
        )
    }

    pub fn from_material(certificate: Vec<u8>, private_key: Zeroizing<Vec<u8>>) -> Result<Self> {
        if !(1..=4096).contains(&certificate.len()) || !(1..=4096).contains(&private_key.len()) {
            return Err(Error::Identity);
        }
        let cert = CertificateDer::from(certificate);
        let key = PrivateKeyDer::try_from(private_key.as_slice()).map_err(|_| Error::Identity)?;
        let signer = ring::sign::any_supported_type(&key).map_err(|_| Error::Identity)?;
        let certified = CertifiedKey::new(vec![cert.clone()], signer);
        certified.keys_match().map_err(|_| Error::Identity)?;
        Ok(Self {
            cert,
            resolver: Arc::new(certified.into()),
            private_key,
        })
    }

    pub fn anchor(&self) -> &[u8] {
        self.cert.as_ref()
    }

    pub fn private_key(&self) -> &[u8] {
        self.private_key.as_ref()
    }

    pub fn pair(&self, anchor: &[u8]) -> Result<MutualTls> {
        self.pair_protocol(anchor, ALPN)
    }

    pub fn pair_protocol(&self, anchor: &[u8], alpn: &'static [u8]) -> Result<MutualTls> {
        if anchor == self.anchor() || anchor.len() > 4096 {
            return Err(Error::Identity);
        }
        let pin = CertificateDer::from(anchor.to_vec());
        let mut roots = RootCertStore::empty();
        roots.add(pin.clone()).map_err(|_| Error::Identity)?;
        let roots = Arc::new(roots);
        let provider = Arc::new(ring::default_provider());
        let verifier = WebPkiClientVerifier::builder_with_provider(roots.clone(), provider.clone())
            .build()
            .map_err(|_| Error::Identity)?;
        let mut server = ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&TLS13])
            .map_err(|_| Error::Identity)?
            .with_client_cert_verifier(verifier)
            .with_cert_resolver(self.resolver.clone());
        server.alpn_protocols = vec![alpn.to_vec()];
        server.send_tls13_tickets = 0;
        let mut client = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&TLS13])
            .map_err(|_| Error::Identity)?
            .with_root_certificates(roots)
            .with_client_cert_resolver(self.resolver.clone());
        client.alpn_protocols = vec![alpn.to_vec()];
        client.resumption = Resumption::disabled();
        Ok(MutualTls {
            alpn,
            pin,
            connector: TlsConnector::from(Arc::new(client)),
            acceptor: TlsAcceptor::from(Arc::new(server)),
        })
    }
}

pub struct MutualTls {
    alpn: &'static [u8],
    pin: CertificateDer<'static>,
    connector: TlsConnector,
    acceptor: TlsAcceptor,
}

impl MutualTls {
    // In addition to normal WebPKI verification, require that exact device leaf.
    // A chain issued by the paired device does not authorize another identity.
    fn check(&self, state: &CommonState) -> Result<()> {
        if state.alpn_protocol() != Some(self.alpn)
            || state.peer_certificates() != Some(std::slice::from_ref(&self.pin))
        {
            return Err(Error::Authentication);
        }
        Ok(())
    }

    pub async fn connect(&self, addr: SocketAddr) -> Result<client::TlsStream<TcpStream>> {
        let tcp = TcpStream::connect(addr).await?;
        self.connect_stream(tcp).await
    }

    pub async fn connect_stream<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        tcp: S,
    ) -> Result<client::TlsStream<S>> {
        let name = ServerName::try_from(NAME).map_err(|_| Error::Identity)?;
        let socket = self
            .connector
            .connect(name, tcp)
            .await
            .map_err(|_| Error::Authentication)?;
        self.check(socket.get_ref().1)?;
        Ok(socket)
    }

    pub async fn accept<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        tcp: S,
    ) -> Result<server::TlsStream<S>> {
        let socket = self
            .acceptor
            .accept(tcp)
            .await
            .map_err(|_| Error::Authentication)?;
        self.check(socket.get_ref().1)?;
        Ok(socket)
    }
}
