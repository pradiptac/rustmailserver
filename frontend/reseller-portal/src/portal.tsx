"use client";

import { Shell } from "@resellermail/portal/components/shell";
import { LinksProvider, type PortalLinks } from "@resellermail/portal/lib/links";
import type { Portal } from "@resellermail/portal/lib/portal";
import {
  AtSign, BriefcaseBusiness, Building, ChartColumn, ChartPie, FileText, Forward, Globe, Headset, Inbox, KeyRound, LayoutDashboard, LifeBuoy,
  ListTree, Mail, MailPlus, MessagesSquare, Package, Palette, ReceiptIndianRupee, Repeat, ScrollText, Settings, ShieldAlert, ShieldCheck, ShoppingCart, Store, Tag, UserCog, Users,
  Wallet, WalletCards,
} from "lucide-react";
import type { ReactNode } from "react";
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
  order: (customer?: string) => `/subscriptions/new${customer ? `?customer=${customer}` : ""}`,
  ownWallet: "/wallet",
  ownAddress: "/company",
  support: "/support",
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
  importMailboxes: "/mailboxes/import",
  subscriptions: "/subscriptions",
  invoices: "/invoices",
} satisfies PortalLinks;

const PORTAL: Portal = {
  badge: "Reseller",
  tenants: ["master", "reseller"],
  search: {
    resellers: LINKS.reseller,
    customers: LINKS.customer,
    domains: LINKS.domain,
    mailboxes: LINKS.mailbox,
  },
  bar: ["/", "/customers", "/domains", "/mailboxes", "/wallet", "/total"],
  menu: [
    { label: "Dashboard", href: "/", icon: LayoutDashboard },
    {
      label: "Customers",
      icon: Users,
      items: [
        { label: "Customers", href: "/customers", icon: Building, needs: ["customers:read"] },
        { label: "Total", href: "/total", icon: ChartPie, billing: "elsewhere", needs: ["resellers:read", "customers:read"] },
        // Only a master has resellers below it.
        { label: "Resellers", href: "/resellers", icon: Store, needs: ["resellers:read"], when: (me) => me.tenant.kind === "master" },
        { label: "Usage", href: "/usage", icon: ChartColumn, needs: ["customers:read"] },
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
        { label: "Abuse", href: "/abuse", icon: ShieldAlert, needs: ["abuse:read"] },
      ],
    },
    {
      label: "Sales",
      icon: ShoppingCart,
      items: [
        { label: "Plans", href: "/plans", icon: Package, billing: "here", needs: ["billing:read"] },
        { label: "My prices", href: "/prices", icon: Tag, billing: "here", needs: ["billing:read"] },
        { label: "Subscriptions", href: "/subscriptions", icon: Repeat, billing: "past", needs: ["billing:read"] },
      ],
    },
    {
      label: "Finance",
      icon: Wallet,
      items: [
        { label: "Wallet", href: "/wallet", icon: WalletCards, billing: "past", needs: ["billing:read"] },
        { label: "Statement", href: "/statement", icon: FileText, billing: "past", needs: ["billing:read"] },
        // A reseller below a master gets its invoices from the master.
        { label: "Invoices", href: "/invoices", icon: ReceiptIndianRupee, billing: "past", needs: ["billing:read"], when: (me) => me.direct === true },
      ],
    },
    {
      label: "Settings",
      icon: Settings,
      items: [
        { label: "Brand", href: "/brand", icon: Palette, needs: ["branding:manage"] },
        // The API gives it to administrators only, which no permission says.
        { label: "Company", href: "/company", icon: BriefcaseBusiness, when: (me) => me.role !== "RESELLER_STAFF" },
        { label: "Support contact", href: "/support-contact", icon: Headset, needs: ["branding:manage"] },
        { label: "Sign-in rules", href: "/sign-in-rules", icon: ShieldCheck, needs: ["users:read"] },
        { label: "API keys", href: "/api-keys", icon: KeyRound, needs: ["api-keys:manage"] },
        { label: "Audit log", href: "/audit-log", icon: ScrollText, needs: ["audit:read"] },
      ],
    },
    { label: "Support", href: "/support", icon: LifeBuoy },
  ],
  inner: [
    { label: "New import", href: "/imports/new", needs: ["mailboxes:manage", "domains:read"] },
    { label: "Create many mailboxes", href: "/mailboxes/import", needs: ["mailboxes:manage"] },
    { label: "New subscription", href: "/subscriptions/new", billing: "here", needs: ["billing:manage"] },
    { label: "Wallet", href: "/wallets", billing: "past", needs: ["billing:read"] },
  ],
};

export function PortalShell({ children }: { children: ReactNode }) {
  return (
    <LinksProvider links={LINKS}>
      <Shell portal={PORTAL} attention={useAttention}>{children}</Shell>
    </LinksProvider>
  );
}
