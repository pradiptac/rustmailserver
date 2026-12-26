//! Providers that customers come from: servers, what a password is called there, and what
//! has to be switched on.
//!
//! Hosts were checked against the help pages of the providers (`help_url`) and Mozilla's
//! database for mail programs (github.com/thunderbird/autoconfig, `ispdb`) in December 2026.
//! Where only one of others was found, or none, a comment says "not confirmed".

use serde::Serialize;

use crate::Protocol;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// The usual one of the mailbox.
    Password,
    /// One that the owner makes at the provider, for programs.
    AppPassword,
    /// The app of the platform at Microsoft, without any password.
    Microsoft,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct PresetServer {
    pub protocol: Protocol,
    pub host: &'static str,
    pub port: u16,
    /// For whom, if there are several.
    pub label: &'static str,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Preset {
    /// Never changes: it is in the database.
    pub id: &'static str,
    pub name: &'static str,
    /// The best one first. Empty: people enter it.
    pub servers: &'static [PresetServer],
    /// The protocol for a server that people enter.
    #[serde(skip)]
    pub entered: Option<Protocol>,
    pub sign_in: Method,
    pub steps: &'static [&'static str],
    pub help_url: Option<&'static str>,
    pub note: Option<&'static str>,
    /// More is refused there on one day, for one mailbox.
    pub daily_bytes: Option<u64>,
}

const fn imap(host: &'static str, label: &'static str) -> PresetServer {
    PresetServer {
        protocol: Protocol::Imap,
        host,
        port: 993,
        label,
    }
}

const fn pop3(host: &'static str, label: &'static str) -> PresetServer {
    PresetServer {
        protocol: Protocol::Pop3,
        host,
        port: 995,
        label,
    }
}

const IMAP: &str = "IMAP, with all folders";
const POP3: &str = "POP3, only the inbox";
const LAST_10000: &str = "The usual server shows only the newest 10,000 messages of each folder. \
    With more than that, choose the one for larger folders.";
const GB: u64 = 1024 * 1024 * 1024;

const ENTERED: Preset = Preset {
    id: "",
    name: "",
    servers: &[],
    entered: Some(Protocol::Imap),
    sign_in: Method::Password,
    steps: &[],
    help_url: None,
    note: None,
    daily_bytes: None,
};

const PRESETS: [Preset; 17] = [
    Preset {
        id: "google",
        name: "Google Workspace or Gmail",
        servers: &[imap("imap.gmail.com", IMAP), pop3("pop.gmail.com", POP3)],
        entered: None,
        sign_in: Method::AppPassword,
        steps: &[
            "Each person signs in to their Google account and turns on 2-Step Verification.",
            "Then they create an app password at myaccount.google.com/apppasswords. That one is \
             entered here, not the usual password.",
            "In Google Workspace an administrator may have to allow IMAP for everybody: Admin \
             console, Apps, Google Workspace, Gmail, End User Access.",
            "In Gmail, Settings, Labels: \"All Mail\" must be shown in IMAP.",
        ],
        help_url: Some("https://support.google.com/accounts/answer/185833"),
        note: Some(
            "Labels become folders, and each message comes once. Google hands out about 2.5 GB a \
             day for each mailbox, so large ones take several days. App passwords do not exist \
             where an administrator allows only security keys, or with Advanced Protection.",
        ),
        // Google: 2,500 MB by IMAP. Their mail programs need some of it.
        daily_bytes: Some(2 * GB),
    },
    Preset {
        id: "microsoft",
        name: "Microsoft 365",
        servers: &[imap("outlook.office365.com", IMAP)],
        entered: None,
        sign_in: Method::Microsoft,
        steps: &[
            "An administrator of your company at Microsoft opens the link here and accepts the app.",
            "The same administrator runs the commands shown here in Exchange Online PowerShell. \
             They let the app read exactly the mailboxes that you want to bring along.",
            "No passwords are needed.",
        ],
        help_url: Some(
            "https://learn.microsoft.com/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth",
        ),
        note: Some(
            "For companies with Microsoft 365, also if it was bought at GoDaddy. Personal \
             accounts at outlook.com, hotmail.com and live.com cannot be brought along this way: \
             Microsoft gives apps access only to mailboxes of companies, and no longer accepts \
             passwords from mail programs.",
        ),
        daily_bytes: None,
    },
    Preset {
        id: "zoho",
        name: "Zoho Mail",
        servers: &[
            // Not confirmed for .in and .eu: Zoho names only the one for .com.
            imap("imappro.zoho.in", "Own domain, account at zoho.in"),
            imap("imappro.zoho.com", "Own domain, account at zoho.com"),
            imap("imappro.zoho.eu", "Own domain, account at zoho.eu"),
            imap("imap.zoho.in", "Address at zoho.in, or a small plan"),
            imap("imap.zoho.com", "Address at zoho.com, or a small plan"),
            imap("imap.zoho.eu", "Address at zoho.eu, or a small plan"),
            pop3("pop.zoho.in", "POP3, only the inbox, zoho.in"),
            pop3("pop.zoho.com", "POP3, only the inbox, zoho.com"),
            pop3("pop.zoho.eu", "POP3, only the inbox, zoho.eu"),
        ],
        entered: None,
        sign_in: Method::AppPassword,
        steps: &[
            "Look at the address of your Zoho mailbox in the browser: it ends with zoho.in, \
             zoho.com or zoho.eu. Choose the server that fits.",
            "In Zoho Mail, Settings, Mail Accounts: turn on IMAP access.",
            "With two-factor sign-in: create an application-specific password at \
             accounts.zoho.com, Security, and enter it here. Without it the usual password works.",
        ],
        help_url: Some("https://www.zoho.com/mail/help/imap-access.html"),
        note: Some(
            "IMAP is not part of the free plan. If sign-in is refused, try the server for a small \
             plan. An administrator can switch IMAP off for the whole company.",
        ),
        daily_bytes: None,
    },
    Preset {
        id: "godaddy",
        name: "GoDaddy (Professional Email, Workspace Email)",
        servers: &[
            imap("imap.secureserver.net", IMAP),
            pop3("pop.secureserver.net", POP3),
        ],
        entered: None,
        sign_in: Method::Password,
        steps: &[
            "Enter the full address and the password of each mailbox.",
            "If you bought Microsoft 365 at GoDaddy, choose Microsoft 365 instead.",
        ],
        help_url: Some("https://www.godaddy.com/help/a-6949"),
        note: None,
        daily_bytes: None,
    },
    Preset {
        id: "titan",
        name: "Titan",
        // Accounts in the EU may have another host. Not confirmed.
        servers: &[
            imap("imap.titan.email", IMAP),
            pop3("pop.titan.email", POP3),
        ],
        entered: None,
        sign_in: Method::Password,
        steps: &[
            "In Titan's webmail, Settings: allow access for third-party apps.",
            "With two-factor sign-in: create an app password there and enter it here.",
        ],
        help_url: Some("https://support.titan.email/hc/en-us/articles/900000215446"),
        note: Some(
            "If Titan's settings show another server, choose \"Other provider (IMAP)\" and enter \
             that one.",
        ),
        daily_bytes: None,
    },
    Preset {
        id: "hostinger",
        name: "Hostinger",
        servers: &[
            imap("imap.hostinger.com", IMAP),
            pop3("pop.hostinger.com", POP3),
        ],
        entered: None,
        sign_in: Method::Password,
        steps: &["Enter the full address and the password of each mailbox."],
        help_url: Some("https://www.hostinger.com/support/1575756"),
        note: None,
        daily_bytes: None,
    },
    Preset {
        id: "rediffmail",
        name: "Rediffmail",
        servers: &[
            // Not confirmed: guides of others only. In Mozilla's database is pop.rediffmail.com.
            imap("imap.rediffmailpro.com", "Own domain, with all folders"),
            pop3("pop.rediffmailpro.com", "Own domain, only the inbox"),
            imap("imap.rediffmail.com", "Address at rediffmail.com"),
            pop3(
                "pop.rediffmail.com",
                "Address at rediffmail.com, only the inbox",
            ),
        ],
        entered: None,
        sign_in: Method::Password,
        steps: &[
            "Enter the full address and the password of each mailbox.",
            "If it does not work, ask Rediff whether your plan includes IMAP or POP3.",
        ],
        help_url: None,
        note: Some("Free accounts may have neither IMAP nor POP3."),
        daily_bytes: None,
    },
    Preset {
        id: "yahoo",
        name: "Yahoo Mail",
        servers: &[
            imap("imap.mail.yahoo.com", IMAP),
            // From forums and support articles, not confirmed by Yahoo.
            imap(
                "export.imap.mail.yahoo.com",
                "IMAP, for folders with more than 10,000 messages",
            ),
            pop3("pop.mail.yahoo.com", POP3),
        ],
        entered: None,
        sign_in: Method::AppPassword,
        steps: &[
            "In the Yahoo account, Security: create an app password.",
            "Enter that one here, not the usual password.",
        ],
        help_url: Some("https://help.yahoo.com/kb/SLN4075.html"),
        note: Some(LAST_10000),
        daily_bytes: None,
    },
    Preset {
        id: "icloud",
        name: "iCloud Mail",
        servers: &[imap("imap.mail.me.com", IMAP)],
        entered: None,
        sign_in: Method::AppPassword,
        steps: &[
            "At account.apple.com, Sign-In and Security: create an app-specific password.",
            "Enter that one here, not the usual password.",
        ],
        help_url: Some("https://support.apple.com/102525"),
        note: Some("If sign-in is refused, enter only the part before the @ as the user."),
        daily_bytes: None,
    },
    Preset {
        id: "yandex",
        name: "Yandex Mail",
        servers: &[imap("imap.yandex.com", IMAP), pop3("pop.yandex.com", POP3)],
        entered: None,
        sign_in: Method::AppPassword,
        steps: &[
            "In Yandex Mail, Settings, Email clients: allow access by IMAP.",
            "In the Yandex account, Security: create an app password for mail and enter it here.",
        ],
        help_url: Some(
            "https://yandex.com/support/yandex-360/customers/mail/en/mail-clients/others",
        ),
        note: Some("If sign-in is refused, enter only the part before the @ as the user."),
        daily_bytes: None,
    },
    Preset {
        id: "fastmail",
        name: "Fastmail",
        servers: &[
            imap("imap.fastmail.com", IMAP),
            pop3("pop.fastmail.com", POP3),
        ],
        entered: None,
        sign_in: Method::AppPassword,
        steps: &[
            "In Fastmail, Settings, Privacy and Security: create an app password for IMAP.",
            "Enter that one here, not the usual password.",
        ],
        help_url: Some("https://www.fastmail.help/hc/en-us/articles/1500000278342"),
        // Not confirmed for which plans.
        note: Some("The smallest plan may not include access by mail programs."),
        daily_bytes: None,
    },
    Preset {
        id: "aol",
        name: "AOL Mail",
        servers: &[
            imap("imap.aol.com", IMAP),
            // https://help.aol.com/articles/download-your-email-from-aol-mail-with-imap
            imap(
                "export.imap.aol.com",
                "IMAP, for folders with more than 10,000 messages",
            ),
            pop3("pop.aol.com", POP3),
        ],
        entered: None,
        sign_in: Method::AppPassword,
        steps: &[
            "In the AOL account, Security: create an app password.",
            "Enter that one here, not the usual password.",
        ],
        help_url: Some("https://help.aol.com/articles/create-and-manage-app-password"),
        note: Some(LAST_10000),
        daily_bytes: None,
    },
    Preset {
        id: "mail_com",
        name: "Mail.com",
        servers: &[imap("imap.mail.com", IMAP), pop3("pop.mail.com", POP3)],
        entered: None,
        sign_in: Method::Password,
        steps: &[
            "In the mailbox, Settings, POP3 & IMAP: allow access.",
            "With two-factor sign-in: create an app-specific password and enter it here.",
        ],
        help_url: Some("https://support.mail.com/premium/imap/server.html"),
        note: Some("Only for Premium accounts."),
        daily_bytes: None,
    },
    Preset {
        id: "gmx",
        name: "GMX",
        servers: &[
            imap("imap.gmx.com", "Address at gmx.com"),
            imap(
                "imap.gmx.net",
                "Address at gmx.net, gmx.de, gmx.at or gmx.ch",
            ),
            pop3("pop.gmx.com", "POP3, only the inbox, gmx.com"),
            pop3("pop.gmx.net", "POP3, only the inbox, gmx.net"),
        ],
        entered: None,
        sign_in: Method::Password,
        steps: &[
            "In the mailbox, Settings, POP3 & IMAP: allow access.",
            "With two-factor sign-in: create an app-specific password and enter it here.",
        ],
        help_url: Some("https://support.gmx.com/pop-imap/imap/server.html"),
        note: None,
        daily_bytes: None,
    },
    Preset {
        id: "cpanel",
        name: "Web hosting with cPanel",
        steps: &[
            "In cPanel, Email Accounts, \"Connect Devices\" shows the incoming server. Enter it \
             here, usually mail. and your domain.",
            "The user is the full address.",
        ],
        help_url: Some("https://docs.cpanel.net/cpanel/email/set-up-mail-client/"),
        note: Some(
            "If the certificate does not fit the name, enter the name of the hosting server that \
             cPanel shows.",
        ),
        ..ENTERED
    },
    Preset {
        id: "imap",
        name: "Other provider (IMAP)",
        steps: &[
            "The help pages of your provider name the server for incoming mail (IMAP) and say \
             whether an app password is needed.",
        ],
        ..ENTERED
    },
    Preset {
        id: "pop3",
        name: "Other provider (POP3)",
        steps: &[
            "Choose this only if your provider has no IMAP: with POP3 only the inbox comes along, \
             and nobody knows what was read.",
        ],
        entered: Some(Protocol::Pop3),
        ..ENTERED
    },
];

pub fn all() -> &'static [Preset] {
    const { &PRESETS }
}

pub fn find(id: &str) -> Option<&'static Preset> {
    all().iter().find(|preset| preset.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_can_be_used() {
        for (index, preset) in all().iter().enumerate() {
            assert!(all()[..index].iter().all(|other| other.id != preset.id));
            assert_eq!(preset.servers.is_empty(), preset.entered.is_some());
            assert!(!preset.steps.is_empty(), "{}", preset.id);
            for server in preset.servers {
                let host = crate::host_name(server.host);
                assert_eq!(host.as_deref(), Some(server.host));
                assert_eq!(server.protocol.ports()[0], (server.port, true));
            }
            if let Some(url) = preset.help_url {
                assert!(url.starts_with("https://"));
            }
        }
        assert_eq!(find("google").unwrap().servers[0].host, "imap.gmail.com");
        assert!(find("other").is_none());
    }
}
