use std::time::Duration;

use lettre::{
    AsyncSmtpTransport, AsyncTransport, Tokio1Executor,
    message::{Mailbox, header::ContentType},
    transport::smtp::authentication::Credentials,
};
use resellermail_config::{SmtpSettings, SmtpTls};
use secrecy::ExposeSecret;
use uuid::Uuid;

use crate::Message;

/// For everything that is said during one email. Less than a claimed one stays hidden.
const AT_MOST: Duration = Duration::from_secs(100);

#[derive(Debug, thiserror::Error)]
#[error("invalid SMTP settings: {0}")]
pub struct WrongSettings(String);

/// Why an email did not leave.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Unsent {
    /// The address is wrong. Trying again will not help.
    #[error("wrong address: {0}")]
    Address(String),
    /// Refused for good, but it may be about us and not about this email.
    #[error("refused: {0}")]
    Refused(String),
    /// The provider does not answer, is busy, or does not let us in.
    #[error("not delivered: {0}")]
    Later(String),
}

pub struct Mailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl Mailer {
    pub fn new(settings: &SmtpSettings) -> Result<Self, WrongSettings> {
        let invalid = |e: lettre::transport::smtp::Error| WrongSettings(e.to_string());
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
                .map_err(|_| WrongSettings("smtp.from is not an address".into()))?,
        })
    }

    /// `id` tells mail programs that a second copy is the same email: one goes out if the
    /// worker ends after the provider took it and before that is stored.
    pub async fn send(&self, id: Uuid, message: Message) -> Result<(), Unsent> {
        let email = build(&self.from, id, message)?;
        match tokio::time::timeout(AT_MOST, self.transport.send(email)).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => Err(unsent(e.status().map(u16::from), e.to_string())),
            Err(_) => Err(Unsent::Later("the provider is too slow".into())),
        }
    }
}

/// `text` is "permanent error (550): 5.1.1 No such user", as the library writes it.
fn unsent(code: Option<u16>, text: String) -> Unsent {
    match code {
        // About our sign-in.
        Some(530 | 534 | 535 | 538) => Unsent::Later(text),
        Some(500..) => {
            let said = text.split_once("): ").map_or("", |(_, said)| said);
            let detail = said.split([' ', '\n', '-']).next().unwrap_or_default();
            let mut parts = detail.split('.');
            match (parts.next(), parts.next(), parts.next()) {
                // Those about the address of the sender.
                (Some("5"), Some("1"), Some("7" | "8" | "9")) => Unsent::Refused(text),
                (Some("5"), Some("1" | "2"), Some(_)) => Unsent::Address(text),
                _ => Unsent::Refused(text),
            }
        }
        _ => Unsent::Later(text),
    }
}

/// One line. The names were checked when they were entered; this keeps a header
/// whole whatever is in the database.
fn one_line(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn build(from: &Mailbox, id: Uuid, message: Message) -> Result<lettre::Message, Unsent> {
    let to = message
        .to
        .parse()
        .map_err(|_| Unsent::Address("recipient is not an address".into()))?;
    let name = message.from_name.map(|name| one_line(&name));
    let from = Mailbox::new(name.or_else(|| from.name.clone()), from.email.clone());
    let domain = from.email.domain();
    lettre::Message::builder()
        .message_id(Some(format!("<{id}@{domain}>")))
        .from(from)
        .to(Mailbox::new(None, to))
        .subject(one_line(&message.subject))
        .header(ContentType::TEXT_PLAIN)
        .body(message.text)
        .map_err(|_| Unsent::Address("cannot build the message".into()))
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
        let email = build(&from, Uuid::nil(), message).unwrap().formatted();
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
    fn a_second_copy_has_the_same_number() {
        let text = headers(None, "Hi");
        let wanted = "Message-ID: <00000000-0000-0000-0000-000000000000@platform.test>";
        assert!(text.contains(wanted), "{text}");
    }

    #[test]
    fn a_wrong_address_is_told_apart_from_a_provider_that_refuses_us() {
        type Kind = fn(String) -> Unsent;
        let (address, refused, later): (Kind, Kind, Kind) =
            (Unsent::Address, Unsent::Refused, Unsent::Later);
        for (code, said, wanted) in [
            (550, "5.1.1 No such user", address),
            (550, "5.1.10 No such domain", address),
            (550, "5.2.1 Mailbox disabled", address),
            (553, "5.1.8 Sender rejected", refused),
            (550, "5.7.1 Account suspended", refused),
            (550, "No such user here", refused),
            (554, "no SMTP service here", refused),
            (535, "5.7.8 Wrong password", later),
            (530, "5.7.0 Authentication required", later),
            (451, "4.3.0 Busy", later),
        ] {
            let text = format!("permanent error ({code}): {said}");
            assert_eq!(unsent(Some(code), text.clone()), wanted(text));
        }
        let text = "Connection error: refused".to_owned();
        assert_eq!(unsent(None, text.clone()), later(text));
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
