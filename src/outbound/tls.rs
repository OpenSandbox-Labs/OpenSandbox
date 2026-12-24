use std::{net::Ipv4Addr, pin::Pin};

use anyhow::{Result, ensure};
use openssl::{
    asn1::Asn1Time,
    bn::{BigNum, MsbOption},
    ec::{EcGroup, EcKey},
    hash::MessageDigest,
    nid::Nid,
    pkey::{PKey, Private},
    ssl::{AlpnError, NameType, SniError, Ssl, SslAcceptor, SslMethod, select_next_proto},
    x509::{
        X509, X509Builder, X509NameBuilder,
        extension::{
            AuthorityKeyIdentifier, BasicConstraints, ExtendedKeyUsage, KeyUsage,
            SubjectAlternativeName, SubjectKeyIdentifier,
        },
    },
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_openssl::SslStream;

// 每次启动单独生成信任根。只把公开证书交给沙箱，签名密钥留在代理进程。
pub struct Ca {
    cert: X509,
    key: PKey<Private>,
}

fn certificate(name: &str) -> Result<(X509Builder, PKey<Private>)> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
    let key = PKey::from_ec_key(EcKey::generate(&group)?)?;
    let mut subject = X509NameBuilder::new()?;
    subject.append_entry_by_text("CN", name)?;
    let mut serial = BigNum::new()?;
    serial.rand(128, MsbOption::ONE, false)?;
    let mut cert = X509::builder()?;
    cert.set_version(2)?;
    cert.set_serial_number(serial.to_asn1_integer()?.as_ref())?;
    let subject = subject.build();
    cert.set_subject_name(&subject)?;
    cert.set_issuer_name(&subject)?;
    cert.set_pubkey(&key)?;
    cert.set_not_before(Asn1Time::days_from_now(0)?.as_ref())?;
    Ok((cert, key))
}

impl Ca {
    pub fn new() -> Result<Self> {
        let (mut cert, key) = certificate("OpenSandbox outbound CA")?;
        let issuer = cert.x509v3_context(None, None);
        let id = SubjectKeyIdentifier::new().build(&issuer)?;
        cert.append_extension(id)?;
        cert.set_not_after(Asn1Time::days_from_now(365)?.as_ref())?;
        cert.append_extension(BasicConstraints::new().critical().ca().pathlen(0).build()?)?;
        cert.append_extension(KeyUsage::new().critical().key_cert_sign().build()?)?;
        cert.sign(&key, MessageDigest::sha256())?;
        Ok(Self {
            cert: cert.build(),
            key,
        })
    }

    pub fn pem(&self) -> Result<Vec<u8>> {
        Ok(self.cert.to_pem()?)
    }

    pub async fn accept<S>(&self, stream: S, host: &str) -> Result<SslStream<S>>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let ssl = {
            let ip = host.parse::<Ipv4Addr>().is_ok();
            let mut san = SubjectAlternativeName::new();
            if ip {
                san.ip(host);
            } else {
                ensure!(
                    host.len() <= 253
                        && host.split('.').all(|label| {
                            (1..=63).contains(&label.len())
                                && !label.starts_with('-')
                                && !label.ends_with('-')
                                && label
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                        }),
                    "invalid outbound DNS name"
                );
                san.dns(host);
            }
            let (mut cert, key) = certificate("OpenSandbox outbound")?;
            cert.set_issuer_name(self.cert.subject_name())?;
            cert.set_not_after(Asn1Time::days_from_now(1)?.as_ref())?;
            let context = cert.x509v3_context(Some(&self.cert), None);
            let san = san.build(&context)?;
            let issuer = AuthorityKeyIdentifier::new().keyid(true).build(&context)?;
            cert.append_extension(san)?;
            cert.append_extension(issuer)?;
            cert.append_extension(BasicConstraints::new().critical().build()?)?;
            cert.append_extension(KeyUsage::new().critical().digital_signature().build()?)?;
            cert.append_extension(ExtendedKeyUsage::new().server_auth().build()?)?;
            cert.sign(&self.key, MessageDigest::sha256())?;

            let mut ctx = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())?;
            ctx.set_certificate(&cert.build())?;
            ctx.set_private_key(&key)?;
            let expected = host.to_owned();
            // CONNECT 授权的目标必须和 TLS 目标一致。IP 直连客户端通常不发送 SNI。
            ctx.set_servername_callback(move |ssl, _| {
                match ssl.servername_raw(NameType::HOST_NAME) {
                    Some(name) if name.eq_ignore_ascii_case(expected.as_bytes()) => Ok(()),
                    None if ip => Ok(()),
                    _ => Err(SniError::ALERT_FATAL),
                }
            });
            ctx.set_alpn_select_callback(|_, offered| {
                select_next_proto(b"\x08http/1.1", offered).ok_or(AlpnError::ALERT_FATAL)
            });
            Ssl::new(ctx.build().context())?
        };
        let mut stream = SslStream::new(ssl, stream)?;
        Pin::new(&mut stream).accept().await?;
        Ok(stream)
    }
}
