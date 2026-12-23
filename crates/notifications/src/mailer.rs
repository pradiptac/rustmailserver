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
        let email = build(&self.from, message)?;
        match self.transport.send(email).await {
            Ok(_) => Ok(()),
            Err(e) if e.is_permanent() => Err(MailerError::Permanent(e.to_string())),
            Err(e) => Err(MailerError::Temporary(e.to_string())),
        }
    }
}

/// One line. The names were checked when they were entered; this keeps a header
/// whole whatever is in the database.
fn one_line(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn build(from: &Mailbox, message: Message) -> Result<lettre::Message, MailerError> {
    let to = message
        .to
        .parse()
        .map_err(|_| MailerError::Permanent("recipient is not an address".into()))?;
    let name = message.from_name.map(|name| one_line(&name));
    let from = Mailbox::new(name.or_else(|| from.name.clone()), from.email.clone());
    lettre::Message::builder()
        .from(from)
        .to(Mailbox::new(None, to))
        .subject(one_line(&message.subject))
        .header(ContentType::TEXT_PLAIN)
        .body(message.text)
        .map_err(|_| MailerError::Permanent("cannot build the message".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(from_name: Option<&str>, subject: &str) -> String {
        let message = Message {
            to: "ann@example.com".into(),
            subject: subject.into(),
            text: "Hello\n".into(),
            from_name: from_name.map(str::to_owned),
        };
        let from = "ResellerMail <no-reply@platform.test>".parse().unwrap();
        let email = build(&from, message).unwrap().formatted();
        let text = String::from_utf8(email).unwrap();
        text.split_once("\r\n\r\n").unwrap().0.to_owned()
    }

    #[test]
    fn a_brand_changes_the_name_and_never_the_address() {
        let plain = headers(None, "Hi");
        assert!(
            plain.contains("From: ResellerMail <no-reply@platform.test>")
                || plain.contains("From: \"ResellerMail\" <no-reply@platform.test>"),
            "{plain}"
        );
        let branded = headers(Some("Acme Mail"), "Hi");
        assert!(
            branded.contains("From: \"Acme Mail\" <no-reply@platform.test>"),
            "{branded}"
        );
        assert!(!branded.contains("ResellerMail"), "{branded}");
        let foreign = headers(Some("\u{921}\u{93e}\u{915}"), "Hi");
        assert!(foreign.contains("<no-reply@platform.test>") && foreign.is_ascii());
    }

    #[test]
    fn nothing_adds_a_header() {
        for name in [
            "Acme\r\nBcc: victim@example.com",
            "Acme\nBcc: victim@example.com",
            "Acme\" <evil@example.com>, \"x",
            "Acme <evil@example.com>",
        ] {
            let text = headers(Some(name), name);
            assert!(!text.lines().any(|line| line.starts_with("Bcc:")), "{text}");
            let lines: Vec<&str> = text.lines().filter(|l| l.starts_with("From:")).collect();
            assert_eq!(lines.len(), 1, "{text}");
            assert!(text.contains("<no-reply@platform.test>"), "{text}");
        }
        // Encoded, so that a mail program does not take it for an address.
        let text = headers(Some("Acme\" <evil@example.com>, \"x"), "Hi");
        assert!(!text.contains("evil@example.com"), "{text}");
    }
}
