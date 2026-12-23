//! Self-signed certificates and connections that trust exactly one of them.
//!
//! Master and agent know each other by the SHA-256 of the certificate, which the join code and the
//! agent's encrypted share carry. No certificate authority is involved, and names and dates in the
//! certificate do not matter: a new PC's clock is often wrong.

use std::io;
use std::path::Path;
use std::sync::Arc;

use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{aws_lc_rs, verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};

use crate::util::{private_dir, sha256};

#[derive(Clone)]
pub struct Identity {
    pub certificate: Vec<u8>,
    key: Vec<u8>,
}

fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    der(0x30, &parts.concat())
}

const OID_ECDSA_SHA256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_EC_KEY: &[u8] = &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_COMMON_NAME: &[u8] = &[0x06, 0x03, 0x55, 0x04, 0x03];
const OID_SAN: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x11];

impl Identity {
    pub fn generate(name: &str) -> io::Result<Self> {
        let fail = |_| io::Error::other("cannot create a key");
        let random = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random).map_err(fail)?;
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &random)
            .map_err(|_| io::Error::other("cannot read the new key"))?;
        let algorithm = seq(&[OID_ECDSA_SHA256.to_vec()]);
        let subject = seq(&[der(0x31, &seq(&[OID_COMMON_NAME.to_vec(), der(0x0c, name.as_bytes())]))]);
        let mut serial = crate::util::unhex(&crate::util::random_hex(16)).unwrap_or_default();
        // A positive number without a leading zero byte.
        serial[0] = (serial[0] & 0x7f) | 0x40;
        let mut point = vec![0u8];
        point.extend_from_slice(pair.public_key().as_ref());
        let tbs = seq(&[
            der(0xa0, &der(0x02, &[2])),
            der(0x02, &serial),
            algorithm.clone(),
            subject.clone(),
            seq(&[der(0x17, b"250101000000Z"), der(0x17, b"491231235959Z")]),
            subject,
            seq(&[seq(&[OID_EC_KEY.to_vec(), OID_P256.to_vec()]), der(0x03, &point)]),
            der(
                0xa3,
                &seq(&[seq(&[OID_SAN.to_vec(), der(0x04, &seq(&[der(0x82, name.as_bytes())]))])]),
            ),
        ]);
        let signature = pair.sign(&random, &tbs).map_err(fail)?;
        let mut bits = vec![0u8];
        bits.extend_from_slice(signature.as_ref());
        Ok(Identity {
            certificate: seq(&[tbs, algorithm, der(0x03, &bits)]),
            key: pkcs8.as_ref().to_vec(),
        })
    }

    /// Read the identity kept in `dir`, or create it there.
    pub fn load_or_create(dir: &Path, name: &str) -> io::Result<Self> {
        let (cert, key) = (dir.join("tls.crt"), dir.join("tls.key"));
        match (std::fs::read(&cert), std::fs::read(&key)) {
            (Ok(certificate), Ok(key)) if !certificate.is_empty() && !key.is_empty() => {
                Ok(Identity { certificate, key })
            }
            (Err(a), Err(b)) if a.kind() == io::ErrorKind::NotFound && b.kind() == io::ErrorKind::NotFound => {
                private_dir(dir)?;
                let identity = Self::generate(name)?;
                // The key first: a certificate without its key would look like damage.
                rdt_share::mutation::write_atomic(&key, &identity.key)?;
                restrict(&key)?;
                rdt_share::mutation::write_atomic(&cert, &identity.certificate)?;
                Ok(identity)
            }
            // Agents trust this certificate: replacing it silently would lock every one of them out.
            _ => Err(io::Error::other(format!(
                "{} is incomplete: restore tls.crt and tls.key, or remove both and let every agent join again",
                dir.display()
            ))),
        }
    }

    pub fn fingerprint(&self) -> String {
        sha256(&self.certificate)
    }

    pub fn server_config(&self) -> io::Result<Arc<ServerConfig>> {
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()));
        ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .and_then(|builder| {
                builder
                    .with_no_client_auth()
                    .with_single_cert(vec![CertificateDer::from(self.certificate.clone())], key)
            })
            .map(Arc::new)
            .map_err(io::Error::other)
    }
}

pub(crate) fn restrict(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[derive(Debug)]
struct Pinned {
    fingerprint: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if sha256(end_entity) == self.fingerprint {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "this is not the expected server certificate".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// A client that accepts only the certificate with this fingerprint.
pub fn client_config(fingerprint: &str) -> io::Result<Arc<ClientConfig>> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let verifier = Arc::new(Pinned {
        fingerprint: fingerprint.to_ascii_lowercase(),
        provider: provider.clone(),
    });
    Ok(Arc::new(
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth(),
    ))
}
