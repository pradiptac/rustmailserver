//! The way to a server that a customer named.

use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, PoisonError, RwLock},
    time::Duration,
};

use async_trait::async_trait;
use ipnet::IpNet;
use rustls::{
    CertificateError, ClientConfig, RootCertStore,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, ServerName},
};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;

use crate::{
    AddressProblem, Limits, Mailbox, Protocol, Server, SignIn, SourceError, Sources, address,
    imap::Imap, pop3::Pop3, wire::Stream,
};

const LOOK_UP: Duration = Duration::from_secs(10);
const CONNECT: Duration = Duration::from_secs(10);
const HANDSHAKE: Duration = Duration::from_secs(20);
/// Of the addresses of a name, so many are tried.
const ADDRESSES: usize = 4;
const NAMES: usize = 10;
/// Exchange Online.
const EXCHANGE: &str = "outlook.office365.com";

#[async_trait]
trait LooksUp: Send + Sync {
    async fn look_up(&self, host: &str, port: u16) -> std::io::Result<Vec<IpAddr>>;
}

/// The resolver of the machine.
struct System;

#[async_trait]
impl LooksUp for System {
    async fn look_up(&self, host: &str, port: u16) -> std::io::Result<Vec<IpAddr>> {
        let found = tokio::net::lookup_host((host, port)).await?;
        Ok(found.map(|address| address.ip()).collect())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub limits: Limits,
    /// For development and tests only: networks that may be contacted although they are not
    /// public. The settings of a real platform refuse them.
    pub allowed_networks: Vec<IpNet>,
    /// For development and tests only: further authorities, in PEM's inner form (DER).
    pub authorities: Vec<CertificateDer<'static>>,
}

#[derive(Debug, thiserror::Error)]
#[error("the settings for encrypted connections do not work")]
pub struct TlsError;

/// Connects to servers on the internet.
pub struct Internet {
    settings: Settings,
    own: RwLock<Vec<IpAddr>>,
    tls: TlsConnector,
    resolver: Box<dyn LooksUp>,
}

impl Internet {
    pub fn new(settings: Settings) -> Result<Self, TlsError> {
        Self::with_resolver(settings, Box::new(System))
    }

    fn with_resolver(settings: Settings, resolver: Box<dyn LooksUp>) -> Result<Self, TlsError> {
        let mut roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        for authority in &settings.authorities {
            roots.add(authority.clone()).map_err(|_| TlsError)?;
        }
        let provider = Arc::new(aws_lc_rs::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| TlsError)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            settings,
            own: RwLock::new(Vec::new()),
            tls: TlsConnector::from(Arc::new(config)),
            resolver,
        })
    }

    /// The public addresses of our own servers, which are never contacted. They can change,
    /// so whoever knows them says them again from time to time.
    pub fn set_own_addresses(&self, own: Vec<IpAddr>) {
        let own = own.into_iter().map(|address| address.to_canonical());
        *self.own.write().unwrap_or_else(PoisonError::into_inner) = own.collect();
    }

    /// Looks the name up once and checks all it leads to. Whoever connects uses these
    /// addresses and never asks for the name again: another answer would not be checked.
    async fn addresses(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, SourceError> {
        let found = timeout(LOOK_UP, self.resolver.look_up(host, port)).await;
        let mut found = match found {
            Ok(Ok(found)) => found,
            Ok(Err(_)) | Err(_) => return Err(SourceError::Address(AddressProblem::Unknown)),
        };
        {
            let own = self.own.read().unwrap_or_else(PoisonError::into_inner);
            address::check(&found, &own, &self.settings.allowed_networks)
                .map_err(SourceError::Address)?;
        }
        // Not every machine has IPv6.
        found.sort_by_key(IpAddr::is_ipv6);
        found.dedup();
        Ok(found
            .into_iter()
            .take(ADDRESSES)
            .map(|address| SocketAddr::new(address, port))
            .collect())
    }

    async fn reach(&self, host: &str, port: u16) -> Result<Box<dyn Stream>, SourceError> {
        let mut error = SourceError::Unreachable;
        for address in self.addresses(host, port).await? {
            match timeout(CONNECT, TcpStream::connect(address)).await {
                Ok(Ok(stream)) => {
                    let _ = stream.set_nodelay(true);
                    return Ok(Box::new(stream));
                }
                Ok(Err(_)) => error = SourceError::Unreachable,
                Err(_) => error = SourceError::Timeout,
            }
        }
        Err(error)
    }

    async fn encrypt(
        &self,
        host: &str,
        stream: Box<dyn Stream>,
    ) -> Result<Box<dyn Stream>, SourceError> {
        let name = ServerName::try_from(host.to_owned())
            .map_err(|_| SourceError::Address(AddressProblem::Invalid))?;
        match timeout(HANDSHAKE, self.tls.connect(name, stream)).await {
            Ok(Ok(stream)) => Ok(Box::new(stream)),
            Ok(Err(error)) => Err(why(&error)),
            Err(_) => Err(SourceError::Timeout),
        }
    }
}

fn why(error: &std::io::Error) -> SourceError {
    let inner = error.get_ref().and_then(|inner| inner.downcast_ref());
    match inner {
        Some(rustls::Error::InvalidCertificate(problem)) => SourceError::Certificate {
            names: match problem {
                CertificateError::NotValidForNameContext { presented, .. } => names(presented),
                _ => Vec::new(),
            },
        },
        // Speaks something else, or only old forms of encryption.
        Some(_) => SourceError::NoEncryption,
        None => SourceError::Lost,
    }
}

/// `DnsName("mail.example.com")`: only what can be the name of a host gets through.
fn names(presented: &[String]) -> Vec<String> {
    presented
        .iter()
        .filter_map(|name| {
            let name = name.split('"').nth(1).unwrap_or(name).to_ascii_lowercase();
            let host = name.strip_prefix("*.").unwrap_or(&name);
            address::host_name(host).filter(|clean| clean == host)?;
            Some(name)
        })
        .take(NAMES)
        .collect()
}

#[async_trait]
impl Sources for Internet {
    async fn connect(
        &self,
        server: &Server,
        sign_in: &SignIn,
    ) -> Result<Box<dyn Mailbox>, SourceError> {
        let host = address::host_name(&server.host)
            .ok_or(SourceError::Address(AddressProblem::Invalid))?;
        let mut ports = server.protocol.ports().into_iter();
        let (_, at_once) = ports
            .find(|(port, _)| *port == server.port)
            .ok_or(SourceError::Address(AddressProblem::Invalid))?;
        let limits = self.settings.limits;
        let mut stream = self.reach(&host, server.port).await?;
        let exchange = host == EXCHANGE;
        if at_once {
            stream = self.encrypt(&host, stream).await?;
        }
        match server.protocol {
            Protocol::Imap => {
                let mut imap = Imap::greet(stream, limits, exchange).await?;
                if !at_once {
                    let stream = self.encrypt(&host, imap.start_tls().await?).await?;
                    imap = Imap::encrypted(stream, limits, exchange);
                }
                Ok(Box::new(imap.sign_in(sign_in).await?))
            }
            Protocol::Pop3 => {
                let mut pop3 = Pop3::greet(stream, limits).await?;
                if !at_once {
                    let stream = self.encrypt(&host, pop3.start_tls().await?).await?;
                    pop3 = Pop3::encrypted(stream, limits);
                }
                Ok(Box::new(pop3.sign_in(sign_in).await?))
            }
        }
    }
}
