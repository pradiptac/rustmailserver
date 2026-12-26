/** Everything the audit log can contain, grouped as in the filter. */
const ACTIONS = {
  "Sign-in and account": {
    "session.signed_in": "Signed in",
    "session.signed_out": "Signed out",
    "session.ended": "Ended a session",
    "session.refresh_token_reused": "Session ended for safety",
    "session.mfa_guessing_stopped": "Too many wrong codes",
    "password.changed": "Changed the password",
    "password.reset": "Set a new password by email",
    "mfa.setup_code_sent": "Asked for a code to set up two-step sign-in",
    "mfa.enabled": "Set up two-step sign-in",
    "mfa.disabled": "Turned two-step sign-in off",
    "mfa.recovery_code_used": "Used a recovery code",
    "mfa.recovery_codes_replaced": "Made new recovery codes",
    "user.email_change_requested": "Asked for a new sign-in address",
    "user.email_changed": "Changed the sign-in address",
    "api_key.created": "Created an API key",
    "api_key.revoked": "Revoked an API key",
  },
  Staff: {
    "user.invited": "Invited a person",
    "user.invitation_accepted": "Accepted the invitation",
    "user.invitation_cancelled": "Cancelled an invitation",
    "user.renamed": "Changed a name",
    "user.role_changed": "Changed a role",
    "user.permissions_changed": "Changed permissions",
    "user.blocked": "Blocked a person",
    "user.restored": "Lifted the block of a person",
    "user.mfa_reset": "Reset two-step sign-in",
    "user.sessions_ended": "Ended all sessions of a person",
  },
  "Resellers and customers": {
    "reseller.created": "Created a reseller",
    "reseller.changed": "Changed a reseller",
    "reseller.suspended": "Suspended a reseller",
    "reseller.restored": "Restored a reseller",
    "reseller.closed": "Closed a reseller",
    "customer.created": "Created a customer",
    "customer.changed": "Changed a customer",
    "customer.sending_blocked": "Stopped a customer from sending",
    "customer.sending_allowed": "Allowed a customer to send again",
    "customer.erasure_requested": "Asked to erase a customer's data",
    "customer.erased": "Erased a customer's data",
    "customer.exported": "Exported a customer's data",
    "customer.suspended": "Suspended a customer",
    "customer.restored": "Restored a customer",
    "customer.closed": "Closed a customer",
    "customer.moved": "Moved a customer here",
    "customer.moved_away": "Moved a customer away",
    "usage.exported": "Downloaded the usage of all",
  },
  Support: {
    "support.opened": "Support opened the customer to look at it",
    "support.ended": "Support stopped looking at the customer",
  },
  Abuse: {
    "abuse_case.changed": "Changed who may end a block",
    "abuse_case.closed": "Closed a case of abuse",
  },
  Domains: {
    "domain.added": "Added a domain",
    "domain.verified": "Domain ownership proven",
    "domain.claim_expired": "Domain removed, never proven",
    "domain.suspended": "Suspended a domain",
    "domain.restored": "Restored a domain",
    "domain.deletion_requested": "Asked to delete a domain",
    "domain.deleted": "Domain deleted",
    "domain.cloudflare_requested": "Set DNS records at Cloudflare",
    "domain.cloudflare_failed": "Setting records at Cloudflare failed",
  },
  "Mailboxes and forwarding": {
    "mailbox.created": "Created a mailbox",
    "mailbox.changed": "Changed a mailbox",
    "mailbox.password_reset": "Set a mailbox password",
    "mailbox.app_passwords_revoked": "Removed the app passwords of a mailbox",
    "mailbox.suspended": "Suspended a mailbox",
    "mailbox.restored": "Restored a mailbox",
    "mailbox.mail_restore_started": "Opened a backup to bring back lost mail",
    "mailbox.mail_restored": "Brought back lost mail from a backup",
    "mailbox.mail_restore_failed": "Could not bring back all lost mail",
    "mailbox.deletion_requested": "Deleted a mailbox",
    "mailbox.deletion_cancelled": "Took the deletion of a mailbox back",
    "mailbox.deleted": "Mailbox destroyed with its mail",
    "mailbox.sending_blocked": "Blocked a mailbox from sending",
    "mailbox.sending_allowed": "Allowed a mailbox to send again",
    "mailbox.imported": "Imported mailboxes",
    "forwarder.created": "Created a forwarding address",
    "forwarder.changed": "Changed a forwarding address",
    "forwarder.deletion_requested": "Deleted a forwarding address",
    "forwarder.deleted": "Forwarding address removed",
  },
  "Old mail": {
    "mail_import.created": "Set up an import of old mail",
    "mail_import.mailboxes_added": "Added mailboxes to an import",
    "mail_import.mailbox_changed": "Changed the sign-in of an old mailbox",
    "mail_import.mailbox_removed": "Stopped the import of a mailbox",
    "mail_import.started": "Started an import of old mail",
    "mail_import.finish_requested": "Asked to finish an import",
    "mail_import.stopped": "Stopped an import of old mail",
    "mail_import.ended": "The import of old mail has ended",
  },
  "Reports and files": {
    "mail_log.searched": "Searched for an email",
    "mail_log.sign_ins_viewed": "Looked at the sign-ins of a mailbox",
    "mailbox.list_exported": "Downloaded the list of mailboxes",
    "audit_log.exported": "Downloaded the audit log",
    "customer.list_exported": "Downloaded the list of customers",
  },
  Billing: {
    "plan.created": "Created a plan",
    "plan.changed": "Changed a plan",
    "price.set": "Set a price",
    "price.ended": "Ended a price",
    "tax_settings.added": "Added tax settings",
    "billing_profile.changed": "Changed a billing address",
    "subscription.ordered": "Ordered a subscription",
    "subscription.started": "Subscription started",
    "subscription.changed": "Subscription changed",
    "subscription.cancelled": "Cancelled a subscription",
    "subscription.renewed": "Subscription renewed",
    "subscription.unpaid": "Subscription unpaid",
    "subscription.blocked": "Subscription blocked, unpaid",
    "subscription.ended": "Subscription ended",
    "wallet.adjusted": "Entered a wallet payment or correction",
    "wallet.credit_limit_changed": "Changed a credit limit",
    "wallet.top_up_requested": "Started a wallet top-up",
    "payment.received": "Payment received",
    "payment.unmatched": "Payment could not be assigned",
    "payment.disputed": "Payment disputed",
    "refund.requested": "Asked for a refund",
    "refund.finished": "Refund finished",
    "credit_note.issued": "Issued a credit note",
  },
  Brand: {
    "brand.changed": "Changed a brand",
    "brand.logo_changed": "Changed a logo",
    "brand.logo_removed": "Removed a logo",
    "brand.blocked": "Switched a brand off",
    "brand.unblocked": "Switched a brand on",
    "support_contact.changed": "Changed the support contact",
  },
  "Mail servers": {
    "mail_node.changed": "Changed a mail server",
    "mail_node.removed": "Removed a mail server",
    "mail_node.shows_secrets": "Mail server shows password hashes",
    "mail_node.masks_secrets": "Mail server hides password hashes again",
    "domain.mail_node_chosen": "Chose the mail server of a domain",
    "mail_move.planned": "Planned a move",
    "mail_move.changed": "Changed the time of a move",
    "mail_move.cancelled": "Move cancelled",
    "mail_move.closed": "Domain closed for its move",
    "mail_move.opened": "Domain open on its new server",
    "mail_move.finished": "Old copy of a moved domain deleted",
  },
  "Mail queue": {
    "mail_queue.viewed": "Looked at waiting messages",
    "mail_queue.retry_requested": "Asked to deliver a message now",
    "mail_queue.cancel_requested": "Asked to cancel a message",
    "mail_queue.request_failed": "Request about a message failed",
  },
  "After a restore": {
    "recovery.changed": "Set something right after a restore",
    "recovery.finished": "The restore was finished",
    "database_upgrade.announced": "Announced the upgrade of a database",
    "database_upgrade.accepted": "Went on with an upgraded database",
    "database_upgrade.cancelled": "Cancelled the upgrade of a database",
    "database_upgrade.lost": "Said that an upgraded database has lost something",
    "clock.confirmed": "Confirmed the clock, so bills and old records go on",
  },
} as const;

type Group = keyof typeof ACTIONS;

/**
 * What a customer or reseller can never find in its log: the platform or
 * somebody above has the entry. Whole groups, or the beginning of an action.
 */
const ELSEWHERE: Record<"customer" | "reseller", { groups: readonly Group[]; actions: readonly string[] }> = {
  customer: {
    groups: ["Abuse", "Brand", "Mail servers", "Mail queue", "After a restore"],
    actions: ["reseller.", "customer.moved_away", "plan.", "price.", "tax_settings.", "wallet.", "payment.unmatched", "usage.", "customer.list_exported"],
  },
  reseller: { groups: ["Mail servers", "Mail queue", "After a restore"], actions: ["plan.", "tax_settings.", "payment.unmatched"] },
};

/** The groups of the filter for the log of a customer, of a reseller with its customers, or of everything. */
export function actionsFor(kind: "platform" | "reseller" | "customer") {
  const groups = Object.entries(ACTIONS).map(([group, actions]) => [group, Object.entries(actions)] as const);
  if (kind === "platform") return groups;
  const hidden = ELSEWHERE[kind];
  return groups
    .filter(([group]) => !hidden.groups.some((name) => name === group))
    .map(([group, actions]) => [group, actions.filter(([action]) => !hidden.actions.some((begin) => action.startsWith(begin)))] as const);
}

const TEXTS = new Map<string, string>(Object.values(ACTIONS).flatMap((group) => Object.entries(group)));
export const actionText = (action: string) => TEXTS.get(action);
