// Its helpers are no tests for Clippy.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use resellermail_config::PortalSettings;
use resellermail_monitoring_worker::{
    certificates::{CertificateError, end},
    portals::{Proxy, look},
};
use rustls::{
    ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// `openssl x509 -enddate` of `certificate/server.crt`.
const ENDS: i64 = 2_428_852_838;
/// The same of `certificate/portals.crt` and `certificate/self-signed.crt`.
const PORTALS_END: f64 = 2_428_953_639.0;

/// A server that shows this certificate to everybody, and its address.
async fn serve(certificate: &[u8], key: &[u8]) -> String {
    let certificate = CertificateDer::from_pem_slice(certificate).unwrap();
    let key = PrivateKeyDer::from_pem_slice(key).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let _ = acceptor.accept(stream).await;
        }
    });
    address
}

#[tokio::test]
async fn reads_the_end_of_what_a_server_shows() {
    let address = serve(
        include_bytes!("certificate/server.crt"),
        include_bytes!("certificate/server.key"),
    )
    .await;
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

/// What the worker says about a proxy at this address: for each name whether it answers,
/// whether its certificate is right, and when that ends.
async fn seen(address: String, domain: &str) -> Vec<(String, [Option<f64>; 3])> {
    let portals = PortalSettings {
        admin_url: format!("https://admin.{domain}"),
        reseller_url: format!("https://reseller.{domain}"),
        customer_url: format!("https://my.{domain}"),
        brand_url: format!("https://{{brand}}.{domain}"),
        webmail_url: format!("https://webmail.{domain}"),
        brand_webmail_url: format!("https://{{brand}}-mail.{domain}"),
    };
    look(&Proxy::new(address, &portals.check(true).unwrap())).await;
    let text = resellermail_metrics::text();
    let figure = |metric: &str, name: &str| {
        let line = format!("resellermail_portal_{metric}{{name=\"{name}\"}} ");
        let found = text.lines().find_map(|text| text.strip_prefix(&line))?;
        Some(found.parse().unwrap())
    };
    ["admin", "reseller", "customer", "webmail", "brands"]
        .map(|name| {
            let figures = [
                "answers",
                "certificate_right",
                "certificate_end_timestamp_seconds",
            ];
            (name.to_owned(), figures.map(|metric| figure(metric, name)))
        })
        .into()
}

/// One test for all, because the figures belong to the whole process.
#[tokio::test]
async fn sees_what_browsers_get_from_the_proxy() {
    let all = |seen: &[(String, [Option<f64>; 3])], wanted: [Option<f64>; 3]| {
        assert_eq!(seen.len(), 5);
        for (name, figures) in seen {
            assert_eq!(*figures, wanted, "{name}");
        }
    };
    // Nobody is there, and nothing is known yet about the certificate.
    let nobody = seen("127.0.0.1:1".into(), "example.com").await;
    all(&nobody, [Some(0.0), None, None]);

    let key = include_bytes!("certificate/portals.key");
    let proxy = serve(include_bytes!("certificate/portals.crt"), key).await;
    let right = seen(proxy.clone(), "example.com").await;
    all(&right, [Some(1.0), Some(1.0), Some(PORTALS_END)]);
    // The wildcard is for one label more than the domain, and for no other domain.
    for domain in ["example.org", "deeper.example.com"] {
        let wrong = seen(proxy.clone(), domain).await;
        all(&wrong, [Some(1.0), Some(0.0), Some(PORTALS_END)]);
    }
    let right = seen(proxy, "example.com").await;
    all(&right, [Some(1.0), Some(1.0), Some(PORTALS_END)]);

    // The right names, but signed by itself. No browser believes it.
    let proxy = serve(include_bytes!("certificate/self-signed.crt"), key).await;
    let own = seen(proxy, "example.com").await;
    all(&own, [Some(1.0), Some(0.0), Some(PORTALS_END)]);

    // What was seen before stays.
    let gone = seen("127.0.0.1:1".into(), "example.com").await;
    all(&gone, [Some(0.0), Some(0.0), Some(PORTALS_END)]);
}
