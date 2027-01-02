//! The audit trail. Entries are written in the transaction of the action they
//! describe, so one never exists without the other. The database role of the
//! application can insert and read entries, not change them.

use ipnetwork::IpNetwork;
use resellermail_core::{Client, CsvError, CsvFile, LINES_AT_ONCE, Page, PageRequest, UserId};
use resellermail_rbac::{ScopedTx, Tenant};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

macro_rules! actions {
    ($($variant:ident = $text:literal, $category:literal, $words:literal;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Action { $($variant),+ }
        impl Action {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            const fn category(self) -> &'static str {
                match self { $(Self::$variant => $category),+ }
            }
        }
        /// For people who read a file. The portals say the same; a test compares them.
        fn action_words(action: &str) -> String {
            match action { $($text => $words.to_owned(),)+ _ => words(action) }
        }
    };
}

actions! {
    SignedIn = "session.signed_in", "security", "Signed in";
    SignedOut = "session.signed_out", "security", "Signed out";
    SessionEnded = "session.ended", "security", "Ended a session";
    RefreshTokenReused = "session.refresh_token_reused", "security", "Session ended for safety";
    MfaGuessingStopped = "session.mfa_guessing_stopped", "security", "Too many wrong codes";
    PasswordChanged = "password.changed", "security", "Changed the password";
    PasswordReset = "password.reset", "security", "Set a new password by email";
    MfaSetupCodeSent = "mfa.setup_code_sent", "security", "Asked for a code to set up two-step sign-in";
    MfaEnabled = "mfa.enabled", "security", "Set up two-step sign-in";
    MfaDisabled = "mfa.disabled", "security", "Turned two-step sign-in off";
    RecoveryCodeUsed = "mfa.recovery_code_used", "security", "Used a recovery code";
    RecoveryCodesReplaced = "mfa.recovery_codes_replaced", "security", "Made new recovery codes";
    UserEmailChangeRequested = "user.email_change_requested", "security", "Asked for a new sign-in address";
    UserEmailChanged = "user.email_changed", "security", "Changed the sign-in address";
    InvitationAccepted = "user.invitation_accepted", "security", "Accepted the invitation";
    UserInvited = "user.invited", "admin", "Invited a person";
    UserRenamed = "user.renamed", "admin", "Changed a name";
    UserRoleChanged = "user.role_changed", "admin", "Changed a role";
    UserBlocked = "user.blocked", "admin", "Blocked a person";
    UserRestored = "user.restored", "admin", "Lifted the block of a person";
    UserMfaReset = "user.mfa_reset", "admin", "Reset two-step sign-in";
    UserSessionsEnded = "user.sessions_ended", "admin", "Ended all sessions of a person";
    UserPermissionsChanged = "user.permissions_changed", "admin", "Changed permissions";
    PortalRulesChanged = "sign_in_rules.portal_changed", "security", "Changed the rules for signing in to the portal";
    UserInvitationCancelled = "user.invitation_cancelled", "admin", "Cancelled an invitation";
    ResellerCreated = "reseller.created", "admin", "Created a reseller";
    ResellerChanged = "reseller.changed", "admin", "Changed a reseller";
    ResellerSuspended = "reseller.suspended", "admin", "Suspended a reseller";
    ResellerRestored = "reseller.restored", "admin", "Restored a reseller";
    ResellerClosed = "reseller.closed", "admin", "Closed a reseller";
    CustomerCreated = "customer.created", "admin", "Created a customer";
    CustomerChanged = "customer.changed", "admin", "Changed a customer";
    CustomerSuspended = "customer.suspended", "admin", "Suspended a customer";
    CustomerRestored = "customer.restored", "admin", "Restored a customer";
    CustomerSendingBlocked = "customer.sending_blocked", "admin", "Stopped a customer from sending";
    CustomerSendingAllowed = "customer.sending_allowed", "admin", "Allowed a customer to send again";
    CustomerClosed = "customer.closed", "admin", "Closed a customer";
    CustomerPasswordHelpChanged = "customer.password_help_changed", "security", "Changed whether owners can replace a forgotten mailbox password";
    CustomerErasureRequested = "customer.erasure_requested", "security", "Asked to erase a customer's data";
    // The database writes it when it is done.
    CustomerErased = "customer.erased", "security", "Erased a customer's data";
    CustomerExported = "customer.exported", "security", "Exported a customer's data";
    CustomerMoved = "customer.moved", "admin", "Moved a customer here";
    CustomerMovedAway = "customer.moved_away", "admin", "Moved a customer away";
    // If another portal sells. A plan comes from the platform, a share from the total of the
    // reseller. None of them says from whom, because they move along with the customer.
    CustomerPlanGiven = "customer.plan_given", "admin", "Gave a customer a plan";
    CustomerPlanChanged = "customer.plan_changed", "admin", "Changed the plan of a customer";
    CustomerPlanEnded = "customer.plan_ended", "admin", "Ended the plan of a customer";
    CustomerShareGiven = "customer.share_given", "admin", "Gave a customer a share";
    CustomerShareChanged = "customer.share_changed", "admin", "Changed the share of a customer";
    CustomerShareEnded = "customer.share_ended", "admin", "Ended the share of a customer";
    ResellerTotalGiven = "reseller.total_given", "admin", "Gave a reseller a total";
    ResellerTotalChanged = "reseller.total_changed", "admin", "Changed the total of a reseller";
    ResellerTotalEnded = "reseller.total_ended", "admin", "Ended the total of a reseller";
    DomainAdded = "domain.added", "admin", "Added a domain";
    DomainVerified = "domain.verified", "admin", "Domain ownership proven";
    DomainClaimExpired = "domain.claim_expired", "admin", "Domain removed, never proven";
    DomainSuspended = "domain.suspended", "admin", "Suspended a domain";
    DomainRestored = "domain.restored", "admin", "Restored a domain";
    DomainMailNodeChosen = "domain.mail_node_chosen", "admin", "Chose the mail server of a domain";
    DomainDeletionRequested = "domain.deletion_requested", "admin", "Asked to delete a domain";
    DomainDeleted = "domain.deleted", "admin", "Domain deleted";
    DomainMainChanged = "domain.main_changed", "admin", "Changed whether a domain is a second name of another";
    DomainCatchAllChanged = "domain.catch_all_changed", "admin", "Changed who gets mail to unknown names";
    // Written before Cloudflare is asked.
    DomainCloudflareRequested = "domain.cloudflare_requested", "admin", "Set DNS records at Cloudflare";
    DomainCloudflareFailed = "domain.cloudflare_failed", "admin", "Setting records at Cloudflare failed";
    MailboxCreated = "mailbox.created", "admin", "Created a mailbox";
    MailboxChanged = "mailbox.changed", "admin", "Changed a mailbox";
    MailboxRenamed = "mailbox.renamed", "admin", "Gave a mailbox another address";
    MailboxAddressReleased = "mailbox.address_released", "admin", "Address of a mailbox is free for others";
    MailboxHandedOver = "mailbox.handed_over", "admin", "Handed a mailbox over to colleagues";
    MailboxHandoverUndone = "mailbox.handover_undone", "admin", "Took the hand-over of a mailbox back";
    MailboxPasswordReset = "mailbox.password_reset", "security", "Set a mailbox password";
    MailboxAppPasswordsRevoked = "mailbox.app_passwords_revoked", "security", "Removed the app passwords of a mailbox";
    MailboxAbsenceSet = "mailbox.absence_set", "admin", "Set an automatic reply";
    MailboxAbsenceEnded = "mailbox.absence_ended", "admin", "Ended an automatic reply";
    MailboxSuspended = "mailbox.suspended", "admin", "Suspended a mailbox";
    MailboxRestored = "mailbox.restored", "admin", "Restored a mailbox";
    MailboxDeletionRequested = "mailbox.deletion_requested", "admin", "Deleted a mailbox";
    MailboxDeletionCancelled = "mailbox.deletion_cancelled", "admin", "Took the deletion of a mailbox back";
    MailboxDeleted = "mailbox.deleted", "admin", "Mailbox destroyed with its mail";
    MailboxSendingBlocked = "mailbox.sending_blocked", "security", "Blocked a mailbox from sending";
    MailboxSendingAllowed = "mailbox.sending_allowed", "security", "Allowed a mailbox to send again";
    AbuseCaseChanged = "abuse_case.changed", "security", "Changed who may end a block";
    AbuseCaseClosed = "abuse_case.closed", "security", "Closed a case of abuse";
    // An administrator brought mail back from a backup. The first one is written before the
    // backup is opened; without one of the others it was cut off. The customer reads the
    // reason.
    MailboxMailRestoreStarted = "mailbox.mail_restore_started", "admin", "Opened a backup to bring back lost mail";
    MailboxMailRestored = "mailbox.mail_restored", "admin", "Brought back lost mail from a backup";
    MailboxMailRestoreFailed = "mailbox.mail_restore_failed", "admin", "Could not bring back all lost mail";
    MailboxMembersChanged = "mailbox.members_changed", "security", "Changed who opens a shared mailbox";
    // Of links for owners of mailboxes. Private addresses stand there only as a hint.
    MailboxInvited = "mailbox.invited", "security", "Invited the owner of a mailbox to choose a password";
    MailboxInvitationCancelled = "mailbox.invitation_cancelled", "security", "Cancelled the invitation to a mailbox";
    MailboxPasswordChosen = "mailbox.password_chosen", "security", "Owner chose a mailbox password with an invitation";
    MailboxPasswordRecovered = "mailbox.password_recovered", "security", "Owner replaced a forgotten mailbox password";
    MailboxRecoverySet = "mailbox.recovery_set", "security", "Owner added a private address to a mailbox";
    MailboxRecoveryRemoved = "mailbox.recovery_removed", "security", "Removed the private address of a mailbox";
    // What the owner did on the page "Security of my mailbox", and what the time did.
    MailboxTwoStepSet = "mailbox.two_step_set", "security", "Owner set up two-step sign-in of a mailbox";
    MailboxTwoStepOff = "mailbox.two_step_off", "security", "Owner turned two-step sign-in of a mailbox off";
    MailboxTwoStepLink = "mailbox.two_step_link", "security", "Made a link to set up two-step sign-in of a mailbox";
    MailboxCopiesChanged = "mailbox.copies_changed", "security", "Changed who gets copies of the mail of a mailbox";
    MailRulesChanged = "mail_rules.changed", "admin", "Changed the mail rules of a company";
    MailRulesOff = "mail_rules.off", "admin", "Switched off a part of the mail rules of a company";
    MailRulesSenderAdded = "mail_rules.sender_added", "admin", "Blocked or allowed a sender";
    MailRulesSenderRemoved = "mail_rules.sender_removed", "admin", "Took a sender off the blocked or allowed ones";
    MailboxRecoveryCodeUsed = "mailbox.recovery_code_used", "security", "Owner used a recovery code of a mailbox";
    MailboxAppPasswordCreated = "mailbox.app_password_created", "security", "Owner made an app password";
    MailboxAppPasswordRemoved = "mailbox.app_password_removed", "security", "Owner removed an app password";
    MailboxPasswordChangedByOwner = "mailbox.password_changed_by_owner", "security", "Owner changed the mailbox password";
    MailboxPhoneRemoved = "mailbox.phone_removed", "security", "Removed a phone from a mailbox";
    MailboxPhoneProfile = "mailbox.phone_profile_made", "security", "Owner asked for the settings for an iPhone";
    MailboxTwoStepReminded = "mailbox.two_step_reminded", "admin", "Reminded the owner of a mailbox of two-step sign-in";
    MailboxLocked = "mailbox.locked", "security", "Mailbox waits for two-step sign-in";
    MailboxUnlocked = "mailbox.unlocked", "security", "Mailbox no longer waits for two-step sign-in";
    PhoneRulesChanged = "sign_in_rules.phones_changed", "security", "Changed whether phones can use ActiveSync";
    MailboxesSignInRulesChanged = "sign_in_rules.mailboxes_changed", "security", "Changed how owners of mailboxes sign in";
    MailboxesImported = "mailbox.imported", "admin", "Created many mailboxes";
    ForwarderCreated = "forwarder.created", "admin", "Created a forwarding address";
    ForwarderChanged = "forwarder.changed", "admin", "Changed a forwarding address";
    ForwarderDeletionRequested = "forwarder.deletion_requested", "admin", "Deleted a forwarding address";
    ForwarderDeleted = "forwarder.deleted", "admin", "Forwarding address removed";
    ListCreated = "list.created", "admin", "Created a list";
    ListChanged = "list.changed", "admin", "Changed a list";
    ListMembersChanged = "list.members_changed", "admin", "Changed the members of a list";
    ListDeletionRequested = "list.deletion_requested", "admin", "Deleted a list";
    ListDeleted = "list.deleted", "admin", "List removed";
    CustomerBillingBlocked = "customer.billing_blocked", "admin", "Blocked a customer that has not paid";
    CustomerBillingFreed = "customer.billing_freed", "admin", "Ended the block of a customer that has paid";
    ResellerBillingBlocked = "reseller.billing_blocked", "admin", "Blocked a reseller that has not paid";
    ResellerBillingFreed = "reseller.billing_freed", "admin", "Ended the block of a reseller that has paid";
    PlanCreated = "plan.created", "admin", "Created a plan";
    PlanChanged = "plan.changed", "admin", "Changed a plan";
    PriceSet = "price.set", "admin", "Set a price";
    PriceEnded = "price.ended", "admin", "Ended a price";
    TaxSettingsAdded = "tax_settings.added", "admin", "Added tax settings";
    BillingProfileChanged = "billing_profile.changed", "admin", "Changed a billing address";
    // Of customers. They move along with one, so they never contain amounts.
    SubscriptionOrdered = "subscription.ordered", "admin", "Ordered a subscription";
    SubscriptionStarted = "subscription.started", "admin", "Subscription started";
    SubscriptionChanged = "subscription.changed", "admin", "Subscription changed";
    SubscriptionCancelled = "subscription.cancelled", "admin", "Cancelled a subscription";
    SubscriptionRenewed = "subscription.renewed", "admin", "Subscription renewed";
    SubscriptionUnpaid = "subscription.unpaid", "admin", "Subscription unpaid";
    SubscriptionBlocked = "subscription.blocked", "admin", "Subscription blocked, unpaid";
    SubscriptionEnded = "subscription.ended", "admin", "Subscription ended";
    WalletAdjusted = "wallet.adjusted", "admin", "Entered a wallet payment or correction";
    WalletCreditLimitChanged = "wallet.credit_limit_changed", "admin", "Changed a credit limit";
    WalletTopUpRequested = "wallet.top_up_requested", "admin", "Started a wallet top-up";
    PaymentReceived = "payment.received", "admin", "Payment received";
    PaymentUnmatched = "payment.unmatched", "admin", "Payment could not be assigned";
    PaymentDisputed = "payment.disputed", "admin", "Payment disputed";
    RefundRequested = "refund.requested", "admin", "Asked for a refund";
    RefundFinished = "refund.finished", "admin", "Refund finished";
    CreditNoteIssued = "credit_note.issued", "admin", "Issued a credit note";
    ApiKeyCreated = "api_key.created", "security", "Created an API key";
    ApiKeyRevoked = "api_key.revoked", "security", "Revoked an API key";
    SellingWebhookSet = "selling_webhook.set", "security", "Set the address for messages to the selling portal";
    SellingWebhookRemoved = "selling_webhook.removed", "security", "Removed the address for messages to the selling portal";
    SellingWebhookSecretChanged = "selling_webhook.secret_changed", "security", "Changed the secret of messages to the selling portal";
    SignInCountriesChanged = "sign_in_rules.countries_changed", "security", "Changed the warnings about sign-ins from a new country";
    // The database writes the second one as well, when a session or a customer ends.
    SupportOpened = "support.opened", "security", "Support opened the customer to look at it";
    SupportEnded = "support.ended", "security", "Support stopped looking at the customer";
    UsageExported = "usage.exported", "admin", "Downloaded the usage of all";
    MailLogSearched = "mail_log.searched", "security", "Searched for an email";
    SignInsViewed = "mail_log.sign_ins_viewed", "security", "Looked at sign-ins to mailboxes";
    // The same in the file of the mailboxes that somebody above the customer took.
    SignInsExported = "mail_log.sign_ins_exported", "security", "Downloaded a list of mailboxes with their last sign-ins";
    UnknownAddressesViewed = "mail_log.unknown_viewed", "security", "Looked at mail to unknown addresses";
    MailboxesExported = "mailbox.list_exported", "security", "Downloaded the list of mailboxes";
    AuditLogExported = "audit_log.exported", "security", "Downloaded the audit log";
    CustomersExported = "customer.list_exported", "security", "Downloaded the list of customers";
    // The resource is the reseller, or the nil ID for the platform.
    BrandChanged = "brand.changed", "admin", "Changed a brand";
    BrandLogoChanged = "brand.logo_changed", "admin", "Changed a logo";
    BrandLogoRemoved = "brand.logo_removed", "admin", "Removed a logo";
    BrandBlocked = "brand.blocked", "admin", "Switched a brand off";
    BrandUnblocked = "brand.unblocked", "admin", "Switched a brand on";
    SupportContactChanged = "support_contact.changed", "admin", "Changed the support contact";
    MailNodeChanged = "mail_node.changed", "admin", "Changed a mail server";
    MailNodeRemoved = "mail_node.removed", "admin", "Removed a mail server";
    // The mail server shows password hashes to keys that may read accounts.
    MailNodeShowsSecrets = "mail_node.shows_secrets", "security", "Mail server shows password hashes";
    MailNodeMasksSecrets = "mail_node.masks_secrets", "security", "Mail server hides password hashes again";
    MailQueueViewed = "mail_queue.viewed", "admin", "Looked at waiting messages";
    // Written before the mail server is asked, so they say "requested".
    MailQueueRetryRequested = "mail_queue.retry_requested", "admin", "Asked to deliver a message now";
    MailQueueCancelRequested = "mail_queue.cancel_requested", "admin", "Asked to cancel a message";
    MailQueueRequestFailed = "mail_queue.request_failed", "admin", "Request about a message failed";
    // They name mail servers, so they belong to the platform.
    MailMovePlanned = "mail_move.planned", "admin", "Planned a move";
    MailMoveChanged = "mail_move.changed", "admin", "Changed the time of a move";
    MailMoveCancelled = "mail_move.cancelled", "admin", "Move cancelled";
    MailMoveClosed = "mail_move.closed", "admin", "Domain closed for its move";
    MailMoveOpened = "mail_move.opened", "admin", "Domain open on its new server";
    MailMoveFinished = "mail_move.finished", "admin", "Old copy of a moved domain deleted";
    // Old mail from other providers. Not `mailbox.imported`, which makes mailboxes.
    MailImportCreated = "mail_import.created", "admin", "Set up an import of old mail";
    MailImportMailboxesAdded = "mail_import.mailboxes_added", "admin", "Added mailboxes to an import";
    MailImportMailboxChanged = "mail_import.mailbox_changed", "admin", "Changed the sign-in of an old mailbox";
    MailImportServerChanged = "mail_import.server_changed", "admin", "Changed the old mail server of an import";
    MailImportMailboxRemoved = "mail_import.mailbox_removed", "admin", "Stopped the import of a mailbox";
    MailImportStarted = "mail_import.started", "admin", "Started an import of old mail";
    MailImportFinishRequested = "mail_import.finish_requested", "admin", "Asked to finish an import";
    MailImportStopped = "mail_import.stopped", "admin", "Stopped an import of old mail";
    MailImportEnded = "mail_import.ended", "admin", "The import of old mail has ended";
    MicrosoftConsentGiven = "microsoft_consent.given", "security", "Connected Microsoft 365";
    MicrosoftConsentRemoved = "microsoft_consent.removed", "security", "Disconnected Microsoft 365";
    // For the whole platform.
    MailImportsHalted = "mail_imports.halted", "admin", "Stopped the imports of all customers";
    MailImportsResumed = "mail_imports.resumed", "admin", "Let the imports of all customers go on";
    // After a database was restored. One entry for each thing that was set right.
    RecoveryChanged = "recovery.changed", "admin", "Set something right after a restore";
    RecoveryFinished = "recovery.finished", "admin", "The restore was finished";
    // By scripts/accept-database.sh.
    DatabaseUpgradeAnnounced = "database_upgrade.announced", "admin", "Announced the upgrade of a database";
    DatabaseUpgradeAccepted = "database_upgrade.accepted", "admin", "Went on with an upgraded database";
    DatabaseUpgradeCancelled = "database_upgrade.cancelled", "admin", "Cancelled the upgrade of a database";
    DatabaseUpgradeLost = "database_upgrade.lost", "admin", "Said that an upgraded database has lost something";
    ClockConfirmed = "clock.confirmed", "admin", "Confirmed the clock, so bills and old records go on";
}

pub struct Event<'a> {
    pub action: Action,
    pub actor: Option<UserId>,
    /// For example `("user", id)`. A new kind needs a name in [`record`]; a test looks.
    pub resource: (&'static str, Uuid),
    /// Tenant the resource belongs to; decides who can read the entry.
    pub tenant: Tenant,
    /// `None` for server commands and workers.
    pub client: Option<&'a Client>,
    /// An object. Never put secrets here. [`record`] adds the name of the resource if
    /// there is no `name`, `address`, `email` or `domain`.
    pub detail: serde_json::Value,
}

/// Adds `api_key_id` to `detail` if the transaction belongs to a request with an
/// API key.
pub async fn record(conn: &mut PgConnection, event: Event<'_>) -> Result<(), sqlx::Error> {
    // The name is looked up only if the caller gave none, in the scope of the caller.
    // A subscription is called what the customer's own seller calls the plan: the
    // customer reads the entry as well.
    sqlx::query!(
        r#"INSERT INTO audit.audit_logs (id, category, action, actor_user_id, resource_type,
             resource_id, reseller_id, customer_id, ip, request_id, detail)
         SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, given.detail
             || CASE WHEN current_setting('app.api_key', true) <> ''
                     THEN jsonb_build_object('api_key_id', current_setting('app.api_key', true))
                     ELSE '{}' END
             || CASE WHEN coalesce(given.detail ->> 'name', given.detail ->> 'address',
                         given.detail ->> 'email', given.detail ->> 'domain') IS NOT NULL
                     THEN '{}'
                     ELSE jsonb_strip_nulls(CASE $5
             WHEN 'user' THEN jsonb_build_object('email',
                 (SELECT email FROM identity.users WHERE id = $6))
             WHEN 'api_key' THEN jsonb_build_object('name',
                 (SELECT name FROM identity.api_keys WHERE id = $6))
             WHEN 'reseller' THEN jsonb_build_object('name',
                 (SELECT name FROM reseller.resellers WHERE id = $6))
             WHEN 'wallet' THEN jsonb_build_object('name',
                 (SELECT name FROM reseller.resellers WHERE id = $6))
             WHEN 'customer' THEN jsonb_build_object('name',
                 (SELECT name FROM customer.customers WHERE id = $6))
             WHEN 'brand' THEN jsonb_build_object('name', CASE
                 WHEN $6 = '00000000-0000-0000-0000-000000000000' THEN 'Platform'
                 ELSE (SELECT name FROM reseller.resellers WHERE id = $6) END)
             WHEN 'support_contact' THEN jsonb_build_object('name', CASE
                 WHEN $6 = '00000000-0000-0000-0000-000000000000' THEN 'Platform'
                 ELSE (SELECT name FROM reseller.resellers WHERE id = $6) END)
             WHEN 'usage' THEN jsonb_build_object('name', CASE
                 WHEN $6 = '00000000-0000-0000-0000-000000000000' THEN 'Platform'
                 ELSE (SELECT name FROM reseller.resellers WHERE id = $6) END)
             WHEN 'domain' THEN jsonb_build_object('domain',
                 (SELECT name FROM mail.domains WHERE id = $6))
             WHEN 'mailbox' THEN jsonb_build_object('address',
                 (SELECT m.local_part || '@' || d.name FROM mail.mailboxes m
                  JOIN mail.domains d ON d.id = m.domain_id WHERE m.id = $6))
             -- Without a mailbox it is about the customer as a whole.
             WHEN 'abuse_case' THEN
                 (SELECT CASE WHEN m.id IS NULL THEN jsonb_build_object('name', c.name)
                     ELSE jsonb_build_object('address', m.local_part || '@' || d.name) END
                  FROM abuse.cases k
                  JOIN customer.customers c ON c.id = k.customer_id
                  LEFT JOIN mail.mailboxes m ON m.id = k.mailbox_id
                  LEFT JOIN mail.domains d ON d.id = m.domain_id WHERE k.id = $6)
             WHEN 'forwarder' THEN jsonb_build_object('address',
                 (SELECT f.local_part || '@' || d.name FROM mail.mail_forwarders f
                  JOIN mail.domains d ON d.id = f.domain_id WHERE f.id = $6))
             WHEN 'mailbox_import' THEN jsonb_build_object('name',
                 (SELECT c.name FROM mail.mailbox_imports i
                  JOIN customer.customers c ON c.id = i.customer_id WHERE i.id = $6))
             WHEN 'mail_node' THEN jsonb_build_object('name',
                 (SELECT name FROM infrastructure.mail_nodes WHERE id = $6))
             WHEN 'mail_move' THEN jsonb_build_object('domain',
                 (SELECT d.name FROM infrastructure.mail_moves m
                  JOIN mail.domains d ON d.id = m.domain_id WHERE m.id = $6))
             WHEN 'mail_import' THEN jsonb_build_object('domain',
                 (SELECT d.name FROM imports.jobs i
                  JOIN mail.domains d ON d.id = i.domain_id WHERE i.id = $6))
             WHEN 'plan' THEN jsonb_build_object('name',
                 (SELECT name FROM billing.plans WHERE id = $6))
             WHEN 'price' THEN jsonb_build_object('name',
                 (SELECT coalesce(s.plan_name, p.name) FROM billing.prices s
                  JOIN billing.plans p ON p.id = s.plan_id WHERE s.id = $6))
             WHEN 'subscription' THEN jsonb_build_object('name',
                 (SELECT coalesce((
                      SELECT s.plan_name FROM billing.prices s
                      WHERE s.plan_id = b.plan_id
                        AND s.seller_id IS NOT DISTINCT FROM c.reseller_id
                        AND s.buyer_reseller_id IS NULL
                        AND (s.buyer_customer_id IS NULL OR s.buyer_customer_id = c.id)
                      ORDER BY s.ended_at IS NULL DESC, s.buyer_customer_id IS NOT NULL DESC,
                               s.id DESC
                      LIMIT 1), p.name)
                  FROM billing.subscriptions b
                  JOIN billing.plans p ON p.id = b.plan_id
                  JOIN customer.customers c ON c.id = b.customer_id WHERE b.id = $6))
             WHEN 'payment' THEN jsonb_build_object('name',
                 (SELECT coalesce(r.description, y.provider_payment_id) FROM billing.payments y
                  LEFT JOIN billing.payment_requests r ON r.id = y.request_id WHERE y.id = $6))
             WHEN 'tax_settings' THEN jsonb_build_object('name',
                 (SELECT legal_name FROM billing.tax_settings WHERE id = $6))
             WHEN 'recovery' THEN jsonb_build_object('name',
                 (SELECT string_agg(one ->> 'server', ', ') FROM infrastructure.recoveries r,
                      jsonb_array_elements(r.servers) one WHERE r.id = $6))
             WHEN 'planned_upgrade' THEN jsonb_build_object('name',
                 (SELECT server FROM infrastructure.planned_upgrades WHERE id = $6))
             WHEN 'platform' THEN jsonb_build_object('name', 'Platform')
             ELSE '{}' END) END
         FROM (SELECT $11::jsonb AS detail) given"#,
        Uuid::now_v7(),
        event.action.category(),
        event.action.as_str(),
        event.actor.map(UserId::as_uuid),
        event.resource.0,
        event.resource.1,
        event.tenant.reseller_id(),
        event.tenant.customer_id(),
        event.client.map(|c| IpNetwork::from(c.ip)),
        event.client.and_then(|c| c.request_id.as_deref()),
        event.detail,
    )
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = AuditCategory)]
pub enum Category {
    /// Sign-in, passwords and everything else about the safety of accounts.
    Security,
    Admin,
}

impl Category {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Security => "security",
            Self::Admin => "admin",
        }
    }
}

#[derive(Debug, Default)]
pub struct Filter {
    pub category: Option<Category>,
    pub action: Option<String>,
    pub actor: Option<Uuid>,
    pub resource: Option<Uuid>,
    pub from: Option<time::OffsetDateTime>,
    pub to: Option<time::OffsetDateTime>,
    /// Only entries about this tenant itself. Find it in the scope first.
    pub tenant: Option<Tenant>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[schema(as = AuditEntry)]
pub struct Entry {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
    pub category: String,
    pub action: String,
    /// Absent for the system and for callers who were not signed in.
    pub actor_user_id: Option<Uuid>,
    /// Absent, like `ip` and `request_id`, when the actor is outside the
    /// reader's scope.
    pub actor_email: Option<String>,
    /// Like `actor_email`. "Support" for support access of somebody outside.
    pub actor_name: Option<String>,
    pub resource_type: String,
    pub resource_id: Uuid,
    pub reseller_id: Option<Uuid>,
    pub customer_id: Option<Uuid>,
    pub ip: Option<String>,
    pub request_id: Option<String>,
    #[schema(value_type = Object)]
    pub detail: serde_json::Value,
}

/// Newest first, limited to the scope of the transaction.
pub async fn search(
    tx: &mut ScopedTx,
    filter: &Filter,
    page: PageRequest,
) -> Result<Page<Entry>, sqlx::Error> {
    let scope = tx.scope().filter();
    let category = filter.category.map(Category::as_str);
    let (reseller, customer) = (
        filter.tenant.and_then(Tenant::reseller_id),
        filter.tenant.and_then(Tenant::customer_id),
    );
    // With a tenant, the second query is better for the platform as well: it
    // goes through the index of that tenant.
    let rows = if scope.all && reseller.is_none() && customer.is_none() {
        sqlx::query_as!(
            Entry,
            r#"
        SELECT a.id AS "id!", a.created_at AS "created_at!", a.category AS "category!",
               a.action AS "action!", a.actor_user_id AS "actor_user_id?",
               u.email AS "actor_email?", u.display_name AS "actor_name?", a.resource_type AS "resource_type!",
               a.resource_id AS "resource_id!", a.reseller_id AS "reseller_id?",
               a.customer_id AS "customer_id?",
               host(a.ip) AS "ip?",
               a.request_id AS "request_id?",
               a.detail AS "detail!"
        FROM audit.audit_logs a LEFT JOIN identity.users u ON u.id = a.actor_user_id
        WHERE ($1::text IS NULL OR a.action = $1)
          AND ($2::uuid IS NULL OR a.actor_user_id = $2)
          AND ($3::uuid IS NULL OR a.resource_id = $3)
          AND ($4::timestamptz IS NULL OR a.created_at >= $4)
          AND ($5::timestamptz IS NULL OR a.created_at < $5)
          AND ($6::uuid IS NULL OR a.id < $6)
          AND ($8::text IS NULL OR a.category = $8)
        ORDER BY a.id DESC LIMIT $7
        "#,
            filter.action.as_deref(),
            filter.actor,
            filter.resource,
            filter.from,
            filter.to,
            page.before,
            page.limit + 1,
            category,
        )
        .fetch_all(tx.conn())
        .await?
    } else {
        // Takes the newest entries of each visible tenant through its index.
        // One condition over all tenants would read the log of the whole
        // platform. Address, IP and API key of an actor outside the scope, such
        // as platform staff, stay hidden.
        sqlx::query_as!(
            Entry,
            r#"
        WITH resellers AS MATERIALIZED (
            SELECT descendant_id AS id FROM reseller.reseller_hierarchy WHERE ancestor_id = $1
        ), customers AS MATERIALIZED (
            SELECT id FROM customer.customers
            WHERE id = $2 OR reseller_id IN (SELECT id FROM resellers)
        ), chosen_resellers AS MATERIALIZED (
            SELECT id FROM resellers
            WHERE $11::uuid IS NULL AND $12::uuid IS NULL
            UNION ALL SELECT $11 WHERE $13 OR $11 IN (SELECT id FROM resellers)
        ), chosen_customers AS MATERIALIZED (
            SELECT id FROM customers
            WHERE $11::uuid IS NULL AND $12::uuid IS NULL
            UNION ALL SELECT $12 WHERE $13 OR $12 IN (SELECT id FROM customers)
        ), entries AS (
            SELECT a.* FROM chosen_resellers t CROSS JOIN LATERAL (
                SELECT * FROM audit.audit_logs a WHERE a.reseller_id = t.id
          AND ($3::text IS NULL OR a.action = $3)
          AND ($4::uuid IS NULL OR a.actor_user_id = $4)
          AND ($5::uuid IS NULL OR a.resource_id = $5)
          AND ($6::timestamptz IS NULL OR a.created_at >= $6)
          AND ($7::timestamptz IS NULL OR a.created_at < $7)
          AND ($8::uuid IS NULL OR a.id < $8)
          AND ($10::text IS NULL OR a.category = $10)
                ORDER BY a.id DESC LIMIT $9) a
            UNION ALL
            SELECT a.* FROM chosen_customers t CROSS JOIN LATERAL (
                SELECT * FROM audit.audit_logs a WHERE a.customer_id = t.id
          AND ($3::text IS NULL OR a.action = $3)
          AND ($4::uuid IS NULL OR a.actor_user_id = $4)
          AND ($5::uuid IS NULL OR a.resource_id = $5)
          AND ($6::timestamptz IS NULL OR a.created_at >= $6)
          AND ($7::timestamptz IS NULL OR a.created_at < $7)
          AND ($8::uuid IS NULL OR a.id < $8)
          AND ($10::text IS NULL OR a.category = $10)
                ORDER BY a.id DESC LIMIT $9) a
        ), newest AS (
            SELECT * FROM entries ORDER BY id DESC LIMIT $9
        )
        SELECT a.id AS "id!", a.created_at AS "created_at!", a.category AS "category!",
               a.action AS "action!", a.actor_user_id AS "actor_user_id?",
               u.email AS "actor_email?",
               CASE WHEN u.id IS NULL AND a.action LIKE 'support.%' THEN 'Support'
                    ELSE u.display_name END AS "actor_name?",
               a.resource_type AS "resource_type!",
               a.resource_id AS "resource_id!", a.reseller_id AS "reseller_id?",
               a.customer_id AS "customer_id?",
               CASE WHEN a.actor_user_id IS NULL OR u.id IS NOT NULL THEN host(a.ip) END AS "ip?",
               CASE WHEN a.actor_user_id IS NULL OR u.id IS NOT NULL THEN a.request_id END AS "request_id?",
               CASE WHEN a.actor_user_id IS NULL OR u.id IS NOT NULL THEN a.detail
                    ELSE a.detail - 'api_key_id' END AS "detail!"
        FROM newest a LEFT JOIN identity.users u ON u.id = a.actor_user_id
             AND ($13 OR u.reseller_id IN (SELECT id FROM resellers)
                  OR u.customer_id IN (SELECT id FROM customers))
        ORDER BY a.id DESC LIMIT $9
        "#,
            scope.reseller,
            scope.customer,
            filter.action.as_deref(),
            filter.actor,
            filter.resource,
            filter.from,
            filter.to,
            page.before,
            page.limit + 1,
            category,
            reseller,
            customer,
            scope.all,
        )
        .fetch_all(tx.conn())
        .await?
    };
    Ok(Page::from_rows(rows, page.limit, |entry| entry.id))
}

/// For a cell of a file: `2027-01-31 14:05:00` in Indian time, which spreadsheets understand.
pub fn iso(time: time::OffsetDateTime) -> String {
    let india = time::UtcOffset::from_hms(5, 30, 0).unwrap_or(time::UtcOffset::UTC);
    let time = time.to_offset(india);
    let (hour, minute, second) = time.to_hms();
    format!("{} {hour:02}:{minute:02}:{second:02}", time.date())
}

/// `mail_import` as `Mail import`, for whatever has no better words.
fn words(name: &str) -> String {
    let text = name.replace(['_', '.'], " ");
    let mut letters = text.chars();
    let first = letters.next().map(|first| first.to_uppercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}

fn category_words(category: &str) -> &str {
    match category {
        "security" => "Safety of accounts",
        "admin" => "Changes",
        other => other,
    }
}

/// As the portals say it (`SUBJECTS` in `audit-log.tsx`).
fn subject_words(kind: &str) -> String {
    match kind {
        "user" => "Person",
        "mailbox_import" => "Many mailboxes",
        "mail_import" => "Import of old mail",
        "forwarder" => "Forwarding address",
        "api_key" => "API key",
        "abuse_case" => "Case of abuse",
        "mail_node" => "Mail server",
        "mail_move" => "Move of a domain",
        other => return words(other),
    }
    .to_owned()
}

/// `Address: anna@one.test; With other address: yes`, without what is empty.
fn detail_words(detail: &serde_json::Value) -> String {
    use serde_json::Value;
    fn plain(value: &Value) -> String {
        match value {
            Value::Null => String::new(),
            Value::Bool(yes) => if *yes { "yes" } else { "no" }.to_owned(),
            // Beside the first column, a time in UTC would look like another one.
            Value::String(text) => {
                let rfc3339 = &time::format_description::well_known::Rfc3339;
                time::OffsetDateTime::parse(text, rfc3339).map_or_else(|_| text.clone(), iso)
            }
            Value::Number(number) => number.to_string(),
            Value::Array(all) => all.iter().map(plain).collect::<Vec<_>>().join(", "),
            Value::Object(_) => detail_words(value),
        }
    }
    let Value::Object(fields) = detail else {
        return plain(detail);
    };
    let fields = fields.iter().map(|(name, value)| (name, plain(value)));
    let told: Vec<String> = fields
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| format!("{}: {value}", words(name)))
        .collect();
    told.join("; ")
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error(transparent)]
    File(#[from] CsvError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

/// Everything that [`search`] would show on all its pages, as a CSV file. Whoever takes one
/// is noted as well.
pub async fn export(
    tx: &mut ScopedTx,
    filter: &Filter,
    actor: (UserId, Tenant),
    client: &Client,
) -> Result<Vec<u8>, ExportError> {
    let mut file = CsvFile::new(&[
        "Time (IST)",
        "Category",
        "What",
        "Person",
        "Email",
        "About",
        "ID",
        "IP address",
        "Detail (times in IST)",
    ])?;
    let mut page = PageRequest {
        limit: LINES_AT_ONCE,
        before: None,
    };
    loop {
        let found = search(tx, filter, page).await?;
        for entry in &found.items {
            file.line([
                iso(entry.created_at).as_str(),
                category_words(&entry.category),
                &action_words(&entry.action),
                entry.actor_name.as_deref().unwrap_or(""),
                entry.actor_email.as_deref().unwrap_or(""),
                subject_words(&entry.resource_type).as_str(),
                &entry.resource_id.to_string(),
                entry.ip.as_deref().unwrap_or(""),
                &detail_words(&entry.detail),
            ])?;
        }
        page.before = found.next;
        if page.before.is_none() {
            break;
        }
    }
    let event = Event {
        action: Action::AuditLogExported,
        actor: Some(actor.0),
        resource: actor.1.as_resource(),
        tenant: actor.1,
        client: Some(client),
        detail: serde_json::json!({"lines": file.lines(), "action": filter.action,
            "category": filter.category.map(Category::as_str), "actor": filter.actor,
            "resource": filter.resource, "from": filter.from.map(iso), "to": filter.to.map(iso),
            "tenant": filter.tenant.map(|tenant| tenant.as_resource().1)}),
    };
    record(tx.conn(), event).await?;
    Ok(file.finish()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_says_things_in_words() {
        assert_eq!(
            action_words("mail_log.unknown_viewed"),
            "Looked at mail to unknown addresses"
        );
        // Of a newer version.
        assert_eq!(action_words("some_thing.done"), "Some thing done");
        assert_eq!(subject_words("mail_import"), "Import of old mail");
        assert_eq!(subject_words("domain"), "Domain");
        let detail = serde_json::json!({"address": "a@b.test", "with_other_address": true,
            "aliases": ["x", "y"], "until": "2026-12-26T23:03:32Z", "change": {"from": 1, "to": null}, "reason": null});
        assert_eq!(
            detail_words(&detail),
            "Address: a@b.test; Aliases: x, y; Change: From: 1; Until: 2026-12-27 04:33:32; With other address: yes"
        );
    }
}
