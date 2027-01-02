import type { Me, Permission } from "../../lib/api-types";

const PERMISSIONS: Record<Permission, string> = {
  "users:read": "See staff",
  "users:manage": "Invite, change and block users of customers",
  "users:support": "Help users who cannot sign in: reset two-step sign-in, end sessions",
  "audit:read": "See the audit log",
  "resellers:read": "See resellers",
  "resellers:manage": "Create, change and suspend resellers",
  "customers:read": "See customers",
  "customers:manage": "Create, change, suspend and close customers",
  "domains:read": "See domains",
  "domains:manage": "Add, change and delete domains",
  "mailboxes:read": "See mailboxes, lists, aliases and forwarding",
  "mailboxes:manage": "Create, change and delete mailboxes, lists, aliases and forwarding, set passwords",
  "mail-log:read": "Search what became of emails, and see sign-ins to mailboxes. Each look is recorded",
  "mail-nodes:read": "See mail servers and their state",
  "mail-nodes:manage": "Set up mail servers and move domains between them",
  "mail-queue:manage": "See and manage waiting messages",
  "monitoring:read": "See alarms and figures of the platform",
  "backups:read": "See backups and what can be restored",
  "billing:read": "See prices, subscriptions, payments and invoices",
  "billing:manage": "Order and change subscriptions",
  "plans:manage": "Set prices",
  "wallets:manage": "Enter payments and set credit limits",
  "plans:assign": "Give plans and totals, for a portal of your own that sells. Also say who has not paid, and invite the first administrator",
  "api-keys:manage": "Create and revoke API keys",
  "branding:manage": "Change name, colour, logo and address of the brand",
  "abuse:read": "See cases of abuse",
  "abuse:manage": "Handle cases of abuse, block and release mailboxes",
  "support:access": "Look at one customer for an hour after giving a reason",
};

/** If another portal sells, these are about less. */
const SOLD_ELSEWHERE: Partial<Record<Permission, string>> = {
  "billing:read": "See plans, and invoices and payments from before",
  "billing:manage": "Change billing addresses",
  "plans:manage": "Create, change and retire plans",
  "wallets:manage": "Settle wallets from before",
};

/** What a permission lets somebody do. */
export const permissionText = (permission: Permission, me: Me) =>
  (me.billing_elsewhere && SOLD_ELSEWHERE[permission]) || PERMISSIONS[permission];
