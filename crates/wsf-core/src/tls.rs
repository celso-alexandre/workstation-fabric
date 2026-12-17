//! rustls and quinn configuration. The verifiers check only the TLS 1.3
//! handshake signature (possession of the private key). Trust is decided after
//! the handshake from the certificate hash, see `node`.

use std::any::Any;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quinn::congestion::{Controller, ControllerFactory};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};

use crate::{DeviceId, Error, Identity, Result};

/// TLS server name used when dialing. Ignored by the verifier.
pub const SERVER_NAME: &str = "wsf";
/// Concurrent bidirectional streams a peer may open.
const MAX_BIDI_STREAMS: u32 = 8;
/// Round-trip estimate before the first measurement.
const INITIAL_RTT: Duration = Duration::from_millis(100);
/// Datagrams waiting to be read, and on a media connection to be sent: more
/// than one keyframe.
const DATAGRAM_BUFFER: usize = 4 * 1024 * 1024;

/// The rustls `ring` provider, the only one compiled in. rustls 0.23.48+
/// deprecates it because `ring` has no post-quantum key exchange; see
/// DECISIONS.md D12.
#[allow(deprecated)]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Accepts exactly one certificate and verifies TLS 1.3 Ed25519 handshake
/// signatures with it. Used on both sides.
#[derive(Debug)]
pub struct SignatureVerifier {
    algorithms: WebPkiSupportedAlgorithms,
}

impl Default for SignatureVerifier {
    fn default() -> Self {
        SignatureVerifier {
            algorithms: provider().signature_verification_algorithms,
        }
    }
}

impl SignatureVerifier {
    fn single(intermediates: &[CertificateDer<'_>]) -> Result<(), rustls::Error> {
        if intermediates.is_empty() {
            Ok(())
        } else {
            Err(rustls::Error::General(
                "expected a single self-signed certificate".into(),
            ))
        }
    }

    fn tls13(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if dss.scheme != SignatureScheme::ED25519 {
            return Err(rustls::PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme.into());
        }
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn tls12() -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is disabled".into()))
    }
}

impl ServerCertVerifier for SignatureVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Self::single(intermediates).map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Self::tls12()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

impl ClientCertVerifier for SignatureVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Self::single(intermediates).map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Self::tls12()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// For every accepted connection and for dialed sessions and pairings.
pub fn transport_config(keep_alive: Duration, idle: Duration) -> Arc<quinn::TransportConfig> {
    Arc::new(common_transport(keep_alive, idle))
}

/// For dialing a media connection (DECISIONS.md D24).
pub fn media_transport_config(keep_alive: Duration, idle: Duration) -> Arc<quinn::TransportConfig> {
    let mut transport = common_transport(keep_alive, idle);
    transport
        .datagram_send_buffer_size(DATAGRAM_BUFFER)
        .congestion_controller_factory(Arc::new(NoLimit));
    Arc::new(transport)
}

/// A congestion window that never limits: the stream's own sender paces and
/// adapts. Above `u32::MAX` quinn does not pace either.
#[derive(Debug, Clone, Copy)]
struct NoLimit;

impl Controller for NoLimit {
    fn on_congestion_event(&mut self, _: Instant, _: Instant, _: bool, _: u64) {}

    fn on_mtu_update(&mut self, _: u16) {}

    fn window(&self) -> u64 {
        u64::from(u32::MAX) + 1
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(*self)
    }

    fn initial_window(&self) -> u64 {
        self.window()
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

impl ControllerFactory for NoLimit {
    fn build(self: Arc<Self>, _: Instant, _: u16) -> Box<dyn Controller> {
        Box::new(NoLimit)
    }
}

fn common_transport(keep_alive: Duration, idle: Duration) -> quinn::TransportConfig {
    let mut transport = quinn::TransportConfig::default();
    transport
        .keep_alive_interval(Some(keep_alive))
        .max_idle_timeout(quinn::IdleTimeout::try_from(idle).ok())
        .max_concurrent_uni_streams(0u32.into())
        .max_concurrent_bidi_streams(MAX_BIDI_STREAMS.into())
        .datagram_receive_buffer_size(Some(DATAGRAM_BUFFER))
        // LAN round trips are a few milliseconds, far below the 333 ms
        // default meant for unknown paths. This speeds up recovery from a
        // lost handshake packet and shortens the drain of failed dials.
        .initial_rtt(INITIAL_RTT);
    transport
}

/// Server side: offers every ALPN, requires a client certificate.
pub fn server_config(
    identity: &Identity,
    transport: Arc<quinn::TransportConfig>,
) -> Result<quinn::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(SignatureVerifier::default()))
        .with_single_cert(vec![identity.cert().clone()], identity.key_der())?;
    tls.alpn_protocols = vec![
        crate::protocol::ALPN_SESSION.to_vec(),
        crate::protocol::ALPN_PAIR.to_vec(),
        crate::protocol::ALPN_MEDIA.to_vec(),
    ];
    // Every connection is a full handshake with certificates on both sides.
    tls.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    tls.send_tls13_tickets = 0;
    let quic = QuicServerConfig::try_from(tls).map_err(|e| Error::Config(e.to_string()))?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(quic));
    config.transport_config(transport);
    Ok(config)
}

/// Client side for one ALPN, authenticating with `identity`.
pub fn client_config(
    identity: &Identity,
    alpn: &[u8],
    transport: Arc<quinn::TransportConfig>,
) -> Result<quinn::ClientConfig> {
    let tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(SignatureVerifier::default()))
        .with_client_auth_cert(vec![identity.cert().clone()], identity.key_der())?;
    client_config_from(tls, alpn, transport)
}

/// Wraps a rustls client config for quinn. Public so tests can build clients
/// with unusual certificates.
pub fn client_config_from(
    mut tls: rustls::ClientConfig,
    alpn: &[u8],
    transport: Arc<quinn::TransportConfig>,
) -> Result<quinn::ClientConfig> {
    tls.alpn_protocols = vec![alpn.to_vec()];
    tls.resumption = rustls::client::Resumption::disabled();
    let quic = QuicClientConfig::try_from(tls).map_err(|e| Error::Config(e.to_string()))?;
    let mut config = quinn::ClientConfig::new(Arc::new(quic));
    config.transport_config(transport);
    Ok(config)
}

/// The peer's `DeviceId` and the negotiated ALPN of an established connection.
pub fn peer_info(conn: &quinn::Connection) -> Option<(DeviceId, Vec<u8>)> {
    let certs = conn
        .peer_identity()?
        .downcast::<Vec<CertificateDer<'static>>>()
        .ok()?;
    let [cert] = certs.as_slice() else {
        return None;
    };
    let alpn = conn
        .handshake_data()?
        .downcast::<quinn::crypto::rustls::HandshakeData>()
        .ok()?
        .protocol?;
    Some((DeviceId::from_cert(cert), alpn))
}
