//! When the certificates end that mail programs really see. A renewed one that the mail
//! server never loaded would look fine in its folder.

use std::{
    io,
    sync::{Arc, LazyLock},
    time::Duration,
};

use resellermail_metrics::Gauges;
use resellermail_rbac::Db;
use resellermail_runtime::repeat_after;
use rustls::{
    ClientConfig, DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, aws_lc_rs},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;
use x509_parser::parse_x509_certificate;

const EVERY: Duration = Duration::from_secs(3600);
const AFTER_ERROR: Duration = Duration::from_secs(600);
const AT_MOST: Duration = Duration::from_secs(15);

static ENDS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_certificate_end_timestamp_seconds",
        "When the certificate ends that a mail server shows for a name: its own (server) or \
         one of those that customers use (customers)",
        &["node", "name"],
    )
});

/// A mail server as mail programs reach it.
pub struct Server {
    pub node: String,
    /// Host and port of its IMAP over TLS.
    pub address: String,
    /// What it is asked for, with the label of the metric.
    pub names: Vec<(&'static str, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum CertificateError {
    #[error("no connection: {0}")]
    Connection(#[from] io::Error),
    #[error("no answer in time")]
    Timeout,
    #[error("not the name of a server")]
    Name,
    #[error("no certificate that can be read")]
    Unreadable,
    #[error("TLS is not possible: {0}")]
    Tls(#[from] rustls::Error),
}

/// Accepts everything: nothing is sent, and one that has ended must be seen as well.
#[derive(Debug)]
struct Looks(Arc<CryptoProvider>);

impl ServerCertVerifier for Looks {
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

/// The time in seconds since 1970 at which the certificate for `name` ends.
pub async fn end(address: &str, name: &str) -> Result<i64, CertificateError> {
    let shown = shown(address, name).await?;
    let (_, certificate) =
        parse_x509_certificate(&shown).map_err(|_| CertificateError::Unreadable)?;
    Ok(certificate.validity().not_after.timestamp())
}

/// The certificate that a server shows when it is asked for `name`.
pub(crate) async fn shown(
    address: &str,
    name: &str,
) -> Result<CertificateDer<'static>, CertificateError> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Looks(provider)))
        .with_no_client_auth();
    let name = ServerName::try_from(name.to_owned()).map_err(|_| CertificateError::Name)?;
    let connect = async {
        let stream = TcpStream::connect(address).await?;
        TlsConnector::from(Arc::new(config))
            .connect(name, stream)
            .await
    };
    let stream = timeout(AT_MOST, connect)
        .await
        .map_err(|_| CertificateError::Timeout)??;
    let shown = stream.get_ref().1.peer_certificates();
    let first = shown.and_then(<[_]>::first);
    Ok(first
        .ok_or(CertificateError::Unreadable)?
        .clone()
        .into_owned())
}

/// Looks at all servers once. An error is about servers that work for customers: what
/// is new or in maintenance may be off.
pub async fn look(db: &Db, servers: &[Server]) -> anyhow::Result<()> {
    let mut unseen = Vec::new();
    for server in servers {
        for (label, name) in &server.names {
            match end(&server.address, name).await {
                Ok(end) => ENDS.set(&[&server.node, label], seconds(end)),
                // What was seen before stays: it still ends at that time.
                Err(error) => {
                    tracing::warn!(node = server.node, name, %error, "cannot see a certificate");
                    unseen.push(server.node.clone());
                }
            }
        }
    }
    let mut tx = db.begin_system().await?;
    let watched = sqlx::query_scalar!(
        "SELECT name FROM infrastructure.mail_nodes
         WHERE name = ANY($1) AND status IN ('active', 'draining') ORDER BY name",
        &unseen
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    anyhow::ensure!(
        watched.is_empty(),
        "cannot see the certificates of {}",
        watched.join(", ")
    );
    Ok(())
}

#[expect(clippy::cast_precision_loss, reason = "exact for millions of years")]
pub(crate) const fn seconds(time: i64) -> f64 {
    time as f64
}

/// Never ends.
pub async fn keep_looking(db: Db, servers: Vec<Server>) {
    let servers = Arc::new(servers);
    repeat_after("certificates", EVERY, AFTER_ERROR, move || {
        let (db, servers) = (db.clone(), Arc::clone(&servers));
        async move { look(&db, &servers).await.map(|()| false) }
    })
    .await
}
