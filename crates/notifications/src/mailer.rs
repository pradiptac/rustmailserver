use std::time::Duration;

use lettre::{
    AsyncSmtpTransport, AsyncTransport, Tokio1Executor,
    message::{Mailbox, header::ContentType},
    transport::smtp::authentication::Credentials,
};
use resellermail_config::{SmtpSettings, SmtpTls};
use secrecy::ExposeSecret;

use crate::Message;

#[derive(Debug, thiserror::Error)]
pub enum MailerError {
    #[error("invalid SMTP settings: {0}")]
    Settings(String),
    /// Trying again will not help.
    #[error("refused: {0}")]
    Permanent(String),
    #[error("not delivered: {0}")]
    Temporary(String),
}

pub struct Mailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl Mailer {
    pub fn new(settings: &SmtpSettings) -> Result<Self, MailerError> {
        let invalid = |e: lettre::transport::smtp::Error| MailerError::Settings(e.to_string());
        type Smtp = AsyncSmtpTransport<Tokio1Executor>;
        let mut builder = match settings.tls {
            SmtpTls::Implicit => Smtp::relay(&settings.host).map_err(invalid)?,
            SmtpTls::Starttls => Smtp::starttls_relay(&settings.host).map_err(invalid)?,
            SmtpTls::None => Smtp::builder_dangerous(&settings.host),
        }
        .port(settings.port)
        .timeout(Some(Duration::from_secs(30)));
        if let (Some(user), Some(password)) = (&settings.username, &settings.password) {
            builder = builder.credentials(Credentials::new(
                user.clone(),
                password.expose_secret().to_owned(),
            ));
        }
        Ok(Self {
            transport: builder.build(),
            from: settings
                .from
                .parse()
                .map_err(|_| MailerError::Settings("smtp.from is not an address".into()))?,
        })
    }

    pub async fn send(&self, message: Message) -> Result<(), MailerError> {
        let to = message
            .to
            .parse()
            .map_err(|_| MailerError::Permanent("recipient is not an address".into()))?;
        let email = lettre::Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, to))
            .subject(message.subject)
            .header(ContentType::TEXT_PLAIN)
            .body(message.text)
            .map_err(|_| MailerError::Permanent("cannot build the message".into()))?;
        match self.transport.send(email).await {
            Ok(_) => Ok(()),
            Err(e) if e.is_permanent() => Err(MailerError::Permanent(e.to_string())),
            Err(e) => Err(MailerError::Temporary(e.to_string())),
        }
    }
}
