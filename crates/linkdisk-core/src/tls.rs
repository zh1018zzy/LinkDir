//! 局域网 TLS。共享端每次启动生成自签证书，客户端用邀请码里的指纹钉扎。

use std::sync::{Arc, Once};

use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, ServerConfig, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::error::{CoreError, Result};

static INSTALL_PROVIDER: Once = Once::new();

/// 共享端本次运行使用的证书和私钥。
#[derive(Clone)]
pub struct TlsIdentity {
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    fingerprint: String,
}

impl TlsIdentity {
    /// 生成仅用于本次共享的自签证书。
    pub fn generate() -> Result<Self> {
        install_provider();
        let CertifiedKey { cert, signing_key } =
            generate_simple_self_signed(vec!["linkdisk.local".into()])
                .map_err(|err| CoreError::Other(format!("无法生成局域网证书: {err}")))?;
        let cert_der = cert.der().as_ref().to_vec();
        Ok(Self {
            fingerprint: fingerprint_hex(&cert_der),
            cert_der,
            key_der: signing_key.serialize_der(),
        })
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn acceptor(&self) -> Result<TlsAcceptor> {
        install_provider();
        let cert = CertificateDer::from(self.cert_der.clone());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone()));
        let config = ServerConfig::builder_with_provider(Arc::new(ring_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|err| CoreError::Other(format!("无法初始化局域网 TLS: {err}")))?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .map_err(|err| CoreError::Other(format!("无法加载局域网证书: {err}")))?;
        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}

/// 按邀请码中的证书指纹连接局域网共享端。
pub async fn connect_tls(
    stream: TcpStream,
    fingerprint: &str,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    install_provider();
    let expected = parse_fingerprint(fingerprint)?;
    let config = ClientConfig::builder_with_provider(Arc::new(ring_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|err| CoreError::Other(format!("无法初始化局域网 TLS: {err}")))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedCertVerifier { expected }))
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let server_name = ServerName::try_from("linkdisk.local")
        .map_err(|err| CoreError::Other(format!("无效的 TLS 名称: {err}")))?;
    connector
        .connect(server_name, stream)
        .await
        .map_err(|err| CoreError::Other(format!("局域网加密握手失败: {err}")))
}

pub async fn accept_tls(
    acceptor: &TlsAcceptor,
    stream: TcpStream,
) -> Result<tokio_rustls::server::TlsStream<TcpStream>> {
    acceptor
        .accept(stream)
        .await
        .map_err(|err| CoreError::Other(format!("局域网加密握手失败: {err}")))
}

fn ring_provider() -> rustls::crypto::CryptoProvider {
    // ring 仍可用，rustls 把它标成了过时接口。
    #[allow(deprecated)]
    {
        rustls::crypto::ring::default_provider()
    }
}

fn install_provider() {
    INSTALL_PROVIDER.call_once(|| {
        let _ = ring_provider().install_default();
    });
}

fn fingerprint_hex(cert_der: &[u8]) -> String {
    hex::encode(Sha256::digest(cert_der))
}

fn parse_fingerprint(raw: &str) -> Result<[u8; 32]> {
    let bytes = hex::decode(raw.trim())
        .map_err(|_| CoreError::Other("局域网邀请码中的证书指纹无效".into()))?;
    bytes
        .try_into()
        .map_err(|_| CoreError::Other("局域网邀请码中的证书指纹长度不对".into()))
}

/// 只接受邀请码里钉扎的那一张证书，不走公共 CA。
#[derive(Debug)]
struct PinnedCertVerifier {
    expected: [u8; 32],
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, Error> {
        let actual: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
        if actual == self.expected {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::General("局域网证书指纹与邀请码不一致".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &CryptoProvider::get_default()
                .expect("TLS 加密提供者尚未安装")
                .signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &CryptoProvider::get_default()
                .expect("TLS 加密提供者尚未安装")
                .signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        CryptoProvider::get_default()
            .expect("TLS 加密提供者尚未安装")
            .signature_verification_algorithms
            .supported_schemes()
    }
}
