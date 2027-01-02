use resellermail_abuse::AbuseError;
use resellermail_api_common::{ApiError, ErrorCode};
use resellermail_auth::AuthError;
use resellermail_billing::BillingError;
use resellermail_brands::{BrandError, LogoError};
use resellermail_core::{Refusal, RefusalKind};
use resellermail_dns::CloudflareError;
use resellermail_domains::DomainError;
use resellermail_mail_engine::MailError;
use resellermail_mail_imports::ImportError;
use resellermail_mail_moves::MoveError;
use resellermail_mailboxes::MailboxError;
use resellermail_monitoring::MonitoringError;
use resellermail_nodes::NodeError;
use resellermail_notifications::webhooks::WebhookError;
use resellermail_rbac::RbacError;
use resellermail_recovery::RecoveryError;
use resellermail_tenants::TenantError;
use resellermail_users::UserError;

/// How soon to ask again for a file that is being written.
const FILE_SECONDS: u64 = 30;

/// Handler error. Converts every domain error into the public envelope;
/// anything unexpected is logged and answered without details.
pub struct Failure(pub ApiError);

pub type Result<T> = std::result::Result<T, Failure>;

impl axum::response::IntoResponse for Failure {
    fn into_response(self) -> axum::response::Response {
        self.0.into_response()
    }
}

impl From<ApiError> for Failure {
    fn from(error: ApiError) -> Self {
        Self(error)
    }
}

impl From<RbacError> for Failure {
    fn from(error: RbacError) -> Self {
        Self(match error {
            RbacError::MissingPermission(_) => ApiError::new(
                ErrorCode::Forbidden,
                "You do not have permission to do this.",
            ),
            RbacError::NetworkNotAllowed { ask } => ApiError::new(
                ErrorCode::NetworkNotAllowed,
                format!(
                    "Your company allows signing in only from certain networks, and you are in \
                     another one. Ask an administrator of your company. If you are the only one, \
                     ask {ask}."
                ),
            ),
            other => ApiError::internal(other),
        })
    }
}

impl From<AuthError> for Failure {
    fn from(error: AuthError) -> Self {
        let new = ApiError::new;
        Self(match error {
            AuthError::InvalidCredentials => new(
                ErrorCode::InvalidCredentials,
                "The address or password is wrong.",
            ),
            AuthError::InvalidCode => new(
                ErrorCode::InvalidCode,
                "This code is wrong or was already used.",
            ),
            AuthError::InvalidLink => new(
                ErrorCode::InvalidLink,
                "This link was already used or has expired. Ask for a new one.",
            ),
            AuthError::Delayed { retry_after } => ApiError::rate_limited(retry_after),
            AuthError::ConfirmationNeeded { password, code } => {
                let mut error = new(
                    ErrorCode::ConfirmationNeeded,
                    "Enter your own password again to do this.",
                );
                let fields = [("password", password), ("code", code)];
                let fields = fields.into_iter().filter_map(|(field, message)| {
                    message.map(|message| (field.into(), message.to_owned()))
                });
                error.error.fields.extend(fields);
                error
            }
            AuthError::SessionEnded => new(
                ErrorCode::Unauthenticated,
                "Your session has ended. Sign in again.",
            ),
            AuthError::WeakPassword(message) => ApiError::invalid("password", message),
            AuthError::NotAllowed(message) => new(ErrorCode::Forbidden, message),
            AuthError::Conflict(message) => new(ErrorCode::Conflict, message),
            AuthError::Invalid { field, message } => ApiError::invalid(field, message),
            AuthError::NotFound => not_found(),
            AuthError::Busy => new(
                ErrorCode::ServiceUnavailable,
                "The service is busy. Try again in a moment.",
            ),
            AuthError::Rbac(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<UserError> for Failure {
    fn from(error: UserError) -> Self {
        Self(match error {
            UserError::NotFound => not_found(),
            UserError::Forbidden(message) => ApiError::new(ErrorCode::Forbidden, message),
            UserError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            UserError::Limit(refusal) => refused(refusal),
            UserError::Invalid { field, message } => ApiError::invalid(field, message),
            UserError::Auth(error) => return error.into(),
            UserError::Rbac(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<TenantError> for Failure {
    fn from(error: TenantError) -> Self {
        match error {
            TenantError::Moving(message) => Self(ApiError::new(ErrorCode::Conflict, message)),
            TenantError::ExternalIdTaken(owner) => Self(ApiError::with_fields(
                ErrorCode::Conflict,
                "This external ID is in use already. `fields` says by which customer or reseller.",
                [("external_id", owner.to_string())],
            )),
            other => UserError::from(other).into(),
        }
    }
}

impl From<DomainError> for Failure {
    fn from(error: DomainError) -> Self {
        Self(match error {
            DomainError::NotFound => not_found(),
            DomainError::Forbidden(message) => ApiError::new(ErrorCode::Forbidden, message),
            DomainError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            DomainError::Limit(refusal) => refused(refusal),
            DomainError::Moving(message) => ApiError::new(ErrorCode::Conflict, message),
            DomainError::Invalid { field, message } => ApiError::invalid(field, message),
            DomainError::Rbac(error) => return error.into(),
            DomainError::Cloudflare(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<MonitoringError> for Failure {
    fn from(error: MonitoringError) -> Self {
        match error {
            MonitoringError::Rbac(error) => error.into(),
            other => Self(ApiError::internal(other)),
        }
    }
}

impl From<MailboxError> for Failure {
    fn from(error: MailboxError) -> Self {
        Self(match error {
            MailboxError::NotFound => not_found(),
            MailboxError::Forbidden(message) => ApiError::new(ErrorCode::Forbidden, message),
            MailboxError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            MailboxError::Limit(refusal) => refused(refusal),
            MailboxError::Taken { field, message } => {
                let mut error = ApiError::new(ErrorCode::Conflict, message.clone());
                error.error.fields.insert(field.into(), message);
                error
            }
            MailboxError::AddressTaken(holder) => {
                let mut error = ApiError::new(
                    ErrorCode::AddressTaken,
                    "Somebody else has this address by now. Choose another one for the mailbox.",
                );
                let fields = holder.map(|holder| ("address".into(), holder));
                error.error.fields.extend(fields);
                error
            }
            MailboxError::Moving(message) | MailboxError::InTheWay(message) => {
                ApiError::new(ErrorCode::Conflict, message)
            }
            MailboxError::Invalid { field, message } => ApiError::invalid(field, message),
            MailboxError::SignInsNotKnown(first) => ApiError::invalid(
                "unused_since",
                first.map_or_else(
                    || "No sign-ins are known yet.".to_owned(),
                    |day| {
                        let (day, month, year) = (day.day(), day.month(), day.year());
                        format!("Sign-ins are known only since {day} {month} {year}.")
                    },
                ),
            ),
            MailboxError::Rows(rows) => ApiError::invalid_fields(rows),
            MailboxError::Refused => ApiError::new(
                ErrorCode::InvalidCredentials,
                "The address, the password or the code is wrong, or the mailbox cannot be opened from here.",
            ),
            MailboxError::CodeNeeded => ApiError::new(
                ErrorCode::MfaRequired,
                "Enter the code from the app on your phone.",
            ),
            MailboxError::MailServer(error) => {
                tracing::warn!(%error, "the page of owners got no answer from the mail server");
                ApiError {
                    retry_after: Some(FILE_SECONDS),
                    ..ApiError::new(
                        ErrorCode::ServiceUnavailable,
                        "The mail server does not answer. Try again in a minute.",
                    )
                }
            }
            MailboxError::Rbac(error) => return error.into(),
            MailboxError::Auth(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<AbuseError> for Failure {
    fn from(error: AbuseError) -> Self {
        Self(match error {
            AbuseError::NotFound => not_found(),
            AbuseError::Forbidden(message) => ApiError::new(ErrorCode::Forbidden, message),
            AbuseError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            AbuseError::Invalid { field, message } => ApiError::invalid(field, message),
            AbuseError::Rbac(error) => return error.into(),
            AbuseError::Tenant(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<BrandError> for Failure {
    fn from(error: BrandError) -> Self {
        Self(match error {
            BrandError::NotFound => not_found(),
            BrandError::Forbidden(message) => ApiError::new(ErrorCode::Forbidden, message),
            BrandError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            BrandError::Invalid { field, message } => ApiError::invalid(field, message),
            BrandError::Logo(error @ LogoError::WrongType) => {
                ApiError::invalid("Content-Type", error.to_string())
            }
            BrandError::Logo(error) => ApiError::invalid("logo", error.to_string()),
            BrandError::Rbac(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<BillingError> for Failure {
    fn from(error: BillingError) -> Self {
        Self(match error {
            BillingError::NotFound => not_found(),
            BillingError::Forbidden(message) => ApiError::new(ErrorCode::Forbidden, message),
            BillingError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            BillingError::Limit(refusal) => refused(refusal),
            BillingError::Invalid { field, message } => ApiError::invalid(field, message),
            // Does not say whose, because that may be above the caller.
            BillingError::NoProfile(_) => ApiError::new(
                ErrorCode::Conflict,
                "A billing address is missing. Enter yours, or ask your seller to complete theirs.",
            ),
            BillingError::NoPrice(_) => ApiError::new(
                ErrorCode::Conflict,
                "This plan is not for sale here at the moment.",
            ),
            BillingError::Elsewhere => ApiError::new(
                ErrorCode::BillingElsewhere,
                "Another portal sells and bills for this platform, so this is not done here.",
            ),
            BillingError::NotWritten => ApiError {
                retry_after: Some(FILE_SECONDS),
                ..ApiError::new(
                    ErrorCode::ServiceUnavailable,
                    "The PDF file of this document is not ready yet. Try again in a minute.",
                )
            },
            BillingError::Rbac(error) => return error.into(),
            BillingError::Auth(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<CloudflareError> for Failure {
    fn from(error: CloudflareError) -> Self {
        Self(match error {
            CloudflareError::Unauthorized => {
                ApiError::invalid("token", "Cloudflare does not accept this token.")
            }
            CloudflareError::Forbidden => ApiError::invalid(
                "token",
                "This token lacks a permission. It needs Zone Read and DNS Edit for this domain.",
            ),
            CloudflareError::ZoneNotFound => ApiError::invalid(
                "token",
                "This token cannot see the domain. Is it managed at Cloudflare?",
            ),
            CloudflareError::Changed => ApiError::new(
                ErrorCode::Conflict,
                "The DNS records have changed since the preview. Look at it again.",
            ),
            CloudflareError::RateLimited { retry_after } => {
                ApiError::rate_limited(retry_after.unwrap_or(60))
            }
            CloudflareError::Refused(message) => ApiError::new(
                ErrorCode::Conflict,
                format!("Cloudflare refused the change: {message}"),
            ),
            CloudflareError::Unavailable(_) | CloudflareError::Protocol(_) => {
                tracing::warn!(%error, "cloudflare");
                ApiError::new(
                    ErrorCode::ServiceUnavailable,
                    "No clear answer from Cloudflare. Look at the preview again to see what was \
                     changed.",
                )
            }
            CloudflareError::Invalid(_) => ApiError::internal(error),
        })
    }
}

impl From<MoveError> for Failure {
    fn from(error: MoveError) -> Self {
        Self(match error {
            MoveError::NotFound => not_found(),
            MoveError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            MoveError::Invalid { field, message } => ApiError::invalid(field, message),
            MoveError::Rbac(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<ImportError> for Failure {
    fn from(error: ImportError) -> Self {
        Self(match error {
            ImportError::NotFound => not_found(),
            ImportError::Conflict(message) | ImportError::Off(message) => {
                ApiError::new(ErrorCode::Conflict, message)
            }
            ImportError::Invalid { field, message } => ApiError::invalid(field, message),
            ImportError::Rows(rows) => ApiError::invalid_fields(rows),
            ImportError::Rbac(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<NodeError> for Failure {
    fn from(error: NodeError) -> Self {
        Self(match error {
            NodeError::NotFound | NodeError::Mail(MailError::NotFound) => not_found(),
            NodeError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            NodeError::Invalid { field, message } => ApiError::invalid(field, message),
            NodeError::Rbac(error) => return error.into(),
            NodeError::Mail(MailError::Busy) => ApiError::new(
                ErrorCode::Conflict,
                "The mail server is delivering this message right now. Try again in a moment.",
            ),
            NodeError::Mail(error @ (MailError::Unreached(_) | MailError::Unavailable(_))) => {
                tracing::warn!(%error, "mail queue");
                ApiError::new(
                    ErrorCode::ServiceUnavailable,
                    "The mail server does not answer. Try again in a few minutes.",
                )
            }
            other => ApiError::internal(other),
        })
    }
}

impl From<WebhookError> for Failure {
    fn from(error: WebhookError) -> Self {
        Self(match error {
            WebhookError::NotFound => not_found(),
            WebhookError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            WebhookError::Invalid { field, message } => ApiError::invalid(field, message),
            WebhookError::Rbac(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<RecoveryError> for Failure {
    fn from(error: RecoveryError) -> Self {
        match error {
            RecoveryError::Rbac(error) => error.into(),
            other => Self(ApiError::internal(other)),
        }
    }
}

/// A limit, with the same code wherever it is met.
fn refused(refusal: Refusal) -> ApiError {
    let code = match refusal.kind {
        RefusalKind::LimitReached => ErrorCode::LimitReached,
        RefusalKind::DoesNotFit => ErrorCode::DoesNotFit,
        RefusalKind::Unpaid => ErrorCode::Unpaid,
        RefusalKind::NoPlan => ErrorCode::NoPlan,
    };
    let mut error = ApiError::new(code, refusal.message);
    let fields = refusal.fields.into_iter();
    error
        .error
        .fields
        .extend(fields.map(|(limit, sentence)| (limit.into(), sentence)));
    error
}

/// Also the answer for things that exist outside the caller's scope.
pub fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Not found.")
}
