"use client";

import { Shell, useMe } from "@resellermail/portal/components/shell";
import { LinksProvider, type PortalLinks } from "@resellermail/portal/lib/links";
import type { Portal } from "@resellermail/portal/lib/portal";
import { isSupport, type Viewer } from "@resellermail/portal/lib/support";
import {
  Activity, ArrowRightLeft, AtSign, BellRing, Building2, ChartColumn, ChartLine, DatabaseBackup, Forward, Globe, HandCoins, HardDrive, Inbox,
  IndianRupee, KeyRound, LayoutDashboard,
  ListOrdered, ListTree, Mail, MailPlus, MessagesSquare, Package, Palette, Percent, Plug, ReceiptIndianRupee, Repeat, ScrollText, Server, Settings, ShoppingCart,
  Shield, ShieldAlert, Signpost, SquareUser, Store, Tag, UserCog, Users, Wallet, CreditCard, Headset, LifeBuoy,
} from "lucide-react";
import type { ReactNode } from "react";
import { RecoveryNotice } from "./app/(app)/backups/recovery";
import { useAttention } from "./app/(app)/dashboard";

const LINKS = {
  reseller: (id: string) => `/resellers/${id}`,
  customer: (id: string) => `/customers/${id}`,
  user: (id: string) => `/staff/${id}`,
  domain: (id: string) => `/domains/${id}`,
  mailbox: (id: string) => `/mailboxes/${id}`,
  sharedMailbox: (id: string) => `/shared-mailboxes/${id}`,
  list: (id: string) => `/lists/${id}`,
  import: (id: string) => `/imports/${id}`,
  newImport: (domain?: string) => `/imports/new${domain ? `?domain=${domain}` : ""}`,
  subscription: (id: string) => `/subscriptions/${id}`,
  invoice: (id: string) => `/invoices/${id}`,
  wallet: (id: string) => `/wallets/${id}`,
  mailNode: (id: string) => `/mail-nodes/${id}`,
  mailMove: (id: string) => `/mail-moves/${id}`,
  order: (customer?: string) => `/subscriptions/new${customer ? `?customer=${customer}` : ""}`,
  abuseCase: (id: string) => `/abuse/${id}`,
  abuseCases: "/abuse",
  resellers: "/resellers",
  customers: "/customers",
  users: "/staff",
  domains: "/domains",
  mailboxes: "/mailboxes",
  sharedMailboxes: "/shared-mailboxes",
  lists: "/lists",
  imports: "/imports",
  aliases: "/aliases",
  forwarders: "/forwarding",
  subscriptions: "/subscriptions",
  invoices: "/invoices",
  wallets: "/wallets",
  importMailboxes: "/mailboxes/import",
} satisfies PortalLinks;

/** Support staff have no lists of tenants, and no page of a reseller. */
const SUPPORT_LINKS: PortalLinks = {
  ...LINKS, resellers: undefined, reseller: undefined, customers: undefined, wallets: undefined, wallet: undefined, mailMove: undefined, order: undefined,
};
/** What the API closes for support staff, also inside a customer that they opened. */
const notSupport = (me: Viewer) => !isSupport(me);

const PORTAL: Portal = {
  badge: "Admin",
  tenants: ["platform"],
  changes: "/changes",
  support: "/support",
  search: {
    resellers: LINKS.reseller,
    customers: LINKS.customer,
    domains: LINKS.domain,
    mailboxes: LINKS.mailbox,
  },
  bar: ["/", "/customers", "/domains", "/alarms", "/support", "/mail-nodes"],
  menu: [
    { label: "Dashboard", href: "/", icon: LayoutDashboard },
    {
      label: "Tenants",
      icon: Building2,
      items: [
        { label: "Resellers", href: "/resellers", icon: Store, needs: ["resellers:read"] },
        { label: "Customers", href: "/customers", icon: Users, needs: ["customers:read"], when: notSupport },
        {
          label: "Open customer", href: "/customers", icon: SquareUser, when: (me) => me.opened !== undefined,
          at: (_, me) => LINKS.customer(me.opened?.customer ?? ""),
        },
        { label: "Usage", href: "/usage", icon: ChartColumn, needs: ["customers:read"], when: notSupport },
        { label: "Staff", href: "/staff", icon: UserCog, needs: ["users:read"] },
      ],
    },
    {
      label: "Mail",
      icon: Mail,
      items: [
        { label: "Domains", href: "/domains", icon: Globe, needs: ["domains:read"] },
        { label: "Mailboxes", href: "/mailboxes", icon: Inbox, needs: ["mailboxes:read"] },
        { label: "Shared mailboxes", href: "/shared-mailboxes", icon: MessagesSquare, needs: ["mailboxes:read"] },
        { label: "Aliases", href: "/aliases", icon: AtSign, needs: ["mailboxes:read"] },
        { label: "Lists", href: "/lists", icon: ListTree, needs: ["mailboxes:read"] },
        { label: "Forwarding", href: "/forwarding", icon: Forward, needs: ["mailboxes:read"] },
        { label: "Bring old mail", href: "/imports", icon: MailPlus, needs: ["mailboxes:read"] },
      ],
    },
    {
      label: "Billing",
      icon: IndianRupee,
      items: [
        { label: "Plans", href: "/plans", icon: Package, billing: "here", needs: ["billing:read"] },
        { label: "Prices", href: "/prices", icon: Tag, billing: "here", needs: ["billing:read"], when: notSupport },
        { label: "Subscriptions", href: "/subscriptions", icon: Repeat, billing: "past", needs: ["billing:read"] },
        { label: "Wallets", href: "/wallets", icon: Wallet, billing: "past", needs: ["billing:read"], when: notSupport },
        { label: "Payments", href: "/payments", icon: CreditCard, billing: "past", needs: ["billing:read"] },
        { label: "Payment requests", href: "/payment-requests", icon: HandCoins, billing: "here", needs: ["billing:read"] },
        { label: "Invoices", href: "/invoices", icon: ReceiptIndianRupee, billing: "past", needs: ["billing:read"] },
        { label: "Tax settings", href: "/tax-settings", icon: Percent, billing: "past", needs: ["billing:read"], when: notSupport },
      ],
    },
    {
      label: "Selling",
      icon: ShoppingCart,
      items: [
        { label: "Plans", href: "/plans", icon: Package, billing: "elsewhere", needs: ["billing:read"] },
        // Only people can open it, and only those who may give plans.
        { label: "Connection to your portal", href: "/connection", icon: Plug, billing: "elsewhere", needs: ["plans:assign"] },
      ],
    },
    {
      label: "Infrastructure",
      icon: Server,
      items: [
        { label: "Mail servers", href: "/mail-nodes", icon: HardDrive, needs: ["mail-nodes:read"] },
        { label: "Moves", href: "/mail-moves", icon: ArrowRightLeft, needs: ["mail-nodes:read"], when: notSupport },
        { label: "DNS entries", href: "/mail-names", icon: Signpost, needs: ["mail-nodes:read"], when: notSupport },
        { label: "Mail queue", href: "/mail-queue", icon: ListOrdered, needs: ["mail-nodes:read", "mail-queue:manage"] },
        { label: "Monitoring", href: "/monitoring", icon: ChartLine, needs: ["monitoring:read"] },
        { label: "Alarms", href: "/alarms", icon: BellRing, needs: ["monitoring:read"] },
        { label: "Backups", href: "/backups", icon: DatabaseBackup, needs: ["backups:read"] },
        { label: "Status", href: "/status", icon: Activity },
      ],
    },
    {
      label: "Security",
      icon: Shield,
      items: [
        { label: "Abuse", href: "/abuse", icon: ShieldAlert, needs: ["abuse:read"] },
        { label: "Support access", href: "/support", icon: Headset, needs: ["support:access"] },
        { label: "Audit log", href: "/audit-log", icon: ScrollText, needs: ["audit:read"] },
        { label: "API keys", href: "/api-keys", icon: KeyRound, needs: ["api-keys:manage"] },
      ],
    },
    {
      label: "Settings",
      icon: Settings,
      items: [
        { label: "Brand of the platform", href: "/brand", icon: Palette, needs: ["branding:manage"] },
        { label: "Support contact", href: "/support-contact", icon: LifeBuoy, needs: ["branding:manage"] },
      ],
    },
  ],
  inner: [
    { label: "New import", href: "/imports/new", needs: ["mailboxes:manage", "domains:read"] },
    { label: "Create many mailboxes", href: "/mailboxes/import", needs: ["mailboxes:manage"] },
    { label: "New subscription", href: "/subscriptions/new", billing: "here", needs: ["billing:manage"] },
  ],
};

function Links({ children }: { children: ReactNode }) {
  return <LinksProvider links={isSupport(useMe()) ? SUPPORT_LINKS : LINKS}>{children}</LinksProvider>;
}

export function PortalShell({ children }: { children: ReactNode }) {
  return (
    <Shell portal={PORTAL} attention={useAttention} above={<RecoveryNotice />}>
      <Links>{children}</Links>
    </Shell>
  );
}
