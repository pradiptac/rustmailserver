//! What browsers get from the proxy when they open a portal or the webmail. If it lost its
//! certificate, it shows one that it made itself, works on, and looks healthy to Docker.

use std::{
    future::pending,
    sync::{Arc, LazyLock},
    time::Duration,
};

use resellermail_config::Portals;
use resellermail_metrics::Gauges;
use resellermail_runtime::repeat;
use rustls::{
    client::verify_server_name,
    pki_types::{CertificateDer, ServerName},
    server::ParsedCertificate,
};
use x509_parser::parse_x509_certificate;

use crate::certificates::{CertificateError, seconds, shown};

/// Costs nothing, and nobody else notices that the proxy is away.
const EVERY: Duration = Duration::from_secs(60);

static ANSWERS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_portal_answers",
        "Whether the proxy answers over HTTPS for this portal, the webmail or a brand",
        &["name"],
    )
});
static RIGHT: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_portal_certificate_right",
        "Whether the certificate that the proxy shows is for this name, and not signed by itself",
        &["name"],
    )
});
static ENDS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_portal_certificate_end_timestamp_seconds",
        "When the certificate ends that the proxy shows for this name",
        &["name"],
    )
});

/// The proxy, as we reach it inside of Docker.
#[derive(Debug)]
pub struct Proxy {
    address: String,
    /// What it is asked for, with the label of the metrics.
    names: Vec<(&'static str, String)>,
}

impl Proxy {
    pub fn new(address: String, portals: &Portals) -> Self {
        Self {
            address,
            names: portals.certificate_names().collect(),
        }
    }
}

struct Seen {
    right: bool,
    end: i64,
}

/// Not whether an authority stands behind it that browsers know: a server that is tried out
/// gets its certificate from another one on purpose. When it ends is a figure of its own.
fn judge(certificate: &CertificateDer<'_>, name: &str) -> Result<Seen, CertificateError> {
    let name = ServerName::try_from(name).map_err(|_| CertificateError::Name)?;
    let (_, read) =
        parse_x509_certificate(certificate).map_err(|_| CertificateError::Unreadable)?;
    let by_itself = read.issuer().as_raw() == read.subject().as_raw();
    let for_name = ParsedCertificate::try_from(certificate)
        .and_then(|certificate| verify_server_name(&certificate, &name))
        .is_ok();
    Ok(Seen {
        right: for_name && !by_itself,
        end: read.validity().not_after.timestamp(),
    })
}

/// Looks at all names once. What is wrong is in the figures, for the alarms, and the names
/// are in the log.
pub async fn look(proxy: &Proxy) {
    let (mut silent, mut wrong, mut why) = (Vec::new(), Vec::new(), None);
    for (label, name) in &proxy.names {
        let seen = shown(&proxy.address, name).await;
        match seen.and_then(|certificate| judge(&certificate, name)) {
            Ok(seen) => {
                ANSWERS.set(&[label], 1.0);
                RIGHT.set(&[label], if seen.right { 1.0 } else { 0.0 });
                ENDS.set(&[label], seconds(seen.end));
                if !seen.right {
                    wrong.push(name.as_str());
                }
            }
            // What was seen before stays. The alarm counts it only while the proxy answers.
            Err(error) => {
                ANSWERS.set(&[label], 0.0);
                silent.push(name.as_str());
                why = Some(error);
            }
        }
    }
    if let Some(error) = why {
        tracing::warn!(names = silent.join(" "), %error, "the proxy does not answer");
    }
    if !wrong.is_empty() {
        tracing::warn!(
            names = wrong.join(" "),
            "the proxy shows a certificate that browsers refuse"
        );
    }
}

/// Never ends. Without a proxy there is nothing to do.
pub async fn keep_looking(proxy: Option<Proxy>) {
    let Some(proxy) = proxy else {
        return pending().await;
    };
    let proxy = Arc::new(proxy);
    repeat("portals", EVERY, move || {
        let proxy = Arc::clone(&proxy);
        async move {
            look(&proxy).await;
            Ok::<_, CertificateError>(false)
        }
    })
    .await
}
