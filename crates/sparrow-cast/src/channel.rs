//! The encrypted message channel to a Cast receiver.
//!
//! Receivers present a certificate they signed themselves, so this channel is
//! private but doesn't prove who answered. Nothing secret may cross it: the
//! receiver only learns the relay's address and the Channel's name.

use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use bytes::BytesMut;
use prost::Message as _;
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{
        self, ClientConfig, DigitallySignedStruct, SignatureScheme,
        client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        crypto::CryptoProvider,
        pki_types::{CertificateDer, ServerName, UnixTime},
    },
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// `CastMessage` from Chromium's `cast_channel.proto`.
#[derive(Clone, PartialEq, prost::Message)]
pub(crate) struct CastMessage {
    #[prost(int32, required, tag = "1")]
    protocol_version: i32,
    #[prost(string, required, tag = "2")]
    pub source: String,
    #[prost(string, required, tag = "3")]
    pub destination: String,
    #[prost(string, required, tag = "4")]
    pub namespace: String,
    #[prost(int32, required, tag = "5")]
    payload_type: i32,
    #[prost(string, optional, tag = "6")]
    pub payload: Option<String>,
    #[prost(bytes = "vec", optional, tag = "7")]
    binary: Option<Vec<u8>>,
}

impl CastMessage {
    pub(crate) fn new(
        source: &str,
        destination: &str,
        namespace: &str,
        payload: &serde_json::Value,
    ) -> Self {
        Self {
            protocol_version: 0,
            source: source.into(),
            destination: destination.into(),
            namespace: namespace.into(),
            payload_type: 0,
            payload: Some(payload.to_string()),
            binary: None,
        }
    }
}

pub(crate) struct Reader {
    stream: Box<dyn AsyncRead + Send + Unpin>,
    buffer: BytesMut,
}

pub(crate) struct Writer {
    stream: Box<dyn AsyncWrite + Send + Unpin>,
}

/// Opens the channel. Also returns the local address the receiver can reach.
pub(crate) async fn connect(address: SocketAddr) -> io::Result<(Reader, Writer, SocketAddr)> {
    let opened = async {
        let stream = TcpStream::connect(address).await?;
        stream.set_nodelay(true)?;
        let local = stream.local_addr()?;
        let name = ServerName::IpAddress(address.ip().into());
        let stream = TlsConnector::from(client_config()?)
            .connect(name, stream)
            .await?;
        let (reader, writer) = split(stream);
        Ok((reader, writer, local))
    };
    timeout(CONNECT_TIMEOUT, opened)
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
}

pub(crate) fn split(
    stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
) -> (Reader, Writer) {
    let (read, write) = tokio::io::split(stream);
    (
        Reader {
            stream: Box::new(read),
            buffer: BytesMut::new(),
        },
        Writer {
            stream: Box::new(write),
        },
    )
}

impl Reader {
    /// Safe to drop before it finishes: a partial message stays buffered.
    pub(crate) async fn receive(&mut self) -> io::Result<CastMessage> {
        loop {
            if let Some(size) = self.buffer.first_chunk::<4>() {
                let size = u32::from_be_bytes(*size) as usize;
                if size > MAX_MESSAGE_BYTES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if self.buffer.len() >= 4 + size {
                    let message = self.buffer.split_to(4 + size).freeze().slice(4..);
                    return CastMessage::decode(message)
                        .map_err(|_| io::ErrorKind::InvalidData.into());
                }
            }
            if self.stream.read_buf(&mut self.buffer).await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }
}

impl Writer {
    pub(crate) async fn send(&mut self, message: &CastMessage) -> io::Result<()> {
        let body = message.encode_to_vec();
        let size = u32::try_from(body.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        self.stream.write_all(&size.to_be_bytes()).await?;
        self.stream.write_all(&body).await?;
        self.stream.flush().await
    }
}

fn client_config() -> io::Result<Arc<ClientConfig>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(SelfSigned(provider)))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Accepts any certificate. See the module documentation.
#[derive(Debug)]
struct SelfSigned(Arc<CryptoProvider>);

impl ServerCertVerifier for SelfSigned {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
