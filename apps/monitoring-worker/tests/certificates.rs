use std::sync::Arc;

use resellermail_monitoring_worker::certificates::{CertificateError, end};
use rustls::{
    ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// `openssl x509 -enddate` of `certificate/server.crt`.
const ENDS: i64 = 2_428_852_838;

#[tokio::test]
async fn reads_the_end_of_what_a_server_shows() {
    let certificate = CertificateDer::from_pem_slice(include_bytes!("certificate/server.crt"));
    let key = PrivateKeyDer::from_pem_slice(include_bytes!("certificate/server.key"));
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.unwrap()], key.unwrap())
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let _ = acceptor.accept(stream).await;
        }
    });
    // Self-signed and for another name: it is only looked at.
    assert_eq!(end(&address, "any.example").await.unwrap(), ENDS);
}

#[tokio::test]
async fn a_server_that_is_away_is_an_error() {
    let none = end("127.0.0.1:1", "mail.example").await;
    assert!(
        matches!(none, Err(CertificateError::Connection(_))),
        "{none:?}"
    );
    let name = end("127.0.0.1:1", "no name").await;
    assert!(matches!(name, Err(CertificateError::Name)), "{name:?}");
}
