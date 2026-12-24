"use client";

import { Shell } from "@resellermail/portal/components/shell";
import { LinksProvider, type PortalLinks } from "@resellermail/portal/lib/links";
import type { Portal } from "@resellermail/portal/lib/portal";
import {
  Activity, ArrowRightLeft, AtSign, BellRing, Building2, ChartLine, DatabaseBackup, Forward, Globe, HandCoins, HardDrive, Inbox, IndianRupee, KeyRound, LayoutDashboard,
  ListOrdered, Mail, Package, Palette, Percent, ReceiptIndianRupee, Repeat, ScrollText, Server, Settings,
  Shield, Signpost, Store, Tag, UserCog, Users, Wallet, CreditCard, LifeBuoy,
} from "lucide-react";
import type { ReactNode } from "react";
import { RecoveryNotice } from "./app/(app)/backups/recovery";

const LINKS = {
  reseller: (id: string) => `/resellers/${id}`,
  customer: (id: string) => `/customers/${id}`,
  user: (id: string) => `/staff/${id}`,
  domain: (id: string) => `/domains/${id}`,
  mailbox: (id: string) => `/mailboxes/${id}`,
  subscription: (id: string) => `/subscriptions/${id}`,
  invoice: (id: string) => `/invoices/${id}`,
  wallet: (id: string) => `/wallets/${id}`,
  mailNode: (id: string) => `/mail-nodes/${id}`,
  mailMove: (id: string) => `/mail-moves/${id}`,
  order: (customer?: string) => `/subscriptions/new${customer ? `?customer=${customer}` : ""}`,
  resellers: "/resellers",
  customers: "/customers",
  users: "/staff",
  domains: "/domains",
  mailboxes: "/mailboxes",
  aliases: "/aliases",
  forwarders: "/forwarding",
  subscriptions: "/subscriptions",
  invoices: "/invoices",
  wallets: "/wallets",
  importMailboxes: "/mailboxes/import",
} satisfies PortalLinks;

const PORTAL: Portal = {
  badge: "Admin",
  tenants: ["platform"],
  changes: "/changes",
  search: {
    resellers: LINKS.reseller,
    customers: LINKS.customer,
    domains: LINKS.domain,
    mailboxes: LINKS.mailbox,
  },
  menu: [
    { label: "Dashboard", href: "/", icon: LayoutDashboard },
    {
      label: "Tenants",
      icon: Building2,
      items: [
        { label: "Resellers", href: "/resellers", icon: Store, needs: ["resellers:read"] },
        { label: "Customers", href: "/customers", icon: Users, needs: ["customers:read"] },
        { label: "Staff", href: "/staff", icon: UserCog, needs: ["users:read"] },
      ],
    },
    {
      label: "Mail",
      icon: Mail,
      items: [
        { label: "Domains", href: "/domains", icon: Globe, needs: ["domains:read"] },
        { label: "Mailboxes", href: "/mailboxes", icon: Inbox, needs: ["mailboxes:read"] },
        { label: "Aliases", href: "/aliases", icon: AtSign, needs: ["mailboxes:read"] },
        { label: "Forwarding", href: "/forwarding", icon: Forward, needs: ["mailboxes:read"] },
      ],
    },
    {
      label: "Billing",
      icon: IndianRupee,
      items: [
        { label: "Plans", href: "/plans", icon: Package, needs: ["billing:read"] },
        { label: "Prices", href: "/prices", icon: Tag, needs: ["billing:read"] },
        { label: "Subscriptions", href: "/subscriptions", icon: Repeat, needs: ["billing:read"] },
        { label: "Wallets", href: "/wallets", icon: Wallet, needs: ["billing:read"] },
        { label: "Payments", href: "/payments", icon: CreditCard, needs: ["billing:read"] },
        { label: "Payment requests", href: "/payment-requests", icon: HandCoins, needs: ["billing:read"] },
        { label: "Invoices", href: "/invoices", icon: ReceiptIndianRupee, needs: ["billing:read"] },
        { label: "Tax settings", href: "/tax-settings", icon: Percent, needs: ["billing:read"] },
      ],
    },
    {
      label: "Infrastructure",
      icon: Server,
      items: [
        { label: "Mail servers", href: "/mail-nodes", icon: HardDrive, needs: ["mail-nodes:read"] },
        { label: "Moves", href: "/mail-moves", icon: ArrowRightLeft, needs: ["mail-nodes:read"] },
        { label: "DNS entries", href: "/mail-names", icon: Signpost, needs: ["mail-nodes:read"] },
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
    { label: "Import mailboxes", href: "/mailboxes/import", needs: ["mailboxes:manage"] },
    { label: "New subscription", href: "/subscriptions/new", needs: ["billing:manage"] },
  ],
};

export function PortalShell({ children }: { children: ReactNode }) {
  return (
    <LinksProvider links={LINKS}>
      <Shell portal={PORTAL} above={<RecoveryNotice />}>{children}</Shell>
    </LinksProvider>
  );
}
