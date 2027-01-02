"use client";

import { Shell } from "@resellermail/portal/components/shell";
import { LinksProvider, type PortalLinks } from "@resellermail/portal/lib/links";
import type { Portal } from "@resellermail/portal/lib/portal";
import {
  AtSign,
  BriefcaseBusiness,
  ChartPie,
  CircleUser,
  ExternalLink,
  FileChartColumn,
  FileUp,
  Forward,
  Gauge,
  Globe,
  Inbox,
  IndianRupee,
  KeyRound,
  LayoutDashboard,
  LifeBuoy,
  ListChecks,
  ListTree,
  LogIn,
  Mail,
  MailMinus,
  MailPlus,
  MailSearch,
  MessagesSquare,
  Package,
  ReceiptIndianRupee,
  Repeat,
  ScrollText,
  ShieldCheck,
  UserCog,
} from "lucide-react";
import type { ReactNode } from "react";
import { useAttention } from "./dashboard";

const LINKS = {
  domain: (id: string) => `/domains/${id}`,
  mailbox: (id: string) => `/mailboxes/${id}`,
  sharedMailbox: (id: string) => `/shared-mailboxes/${id}`,
  list: (id: string) => `/lists/${id}`,
  import: (id: string) => `/imports/${id}`,
  newImport: (domain?: string) => `/imports/new${domain ? `?domain=${domain}` : ""}`,
  user: (id: string) => `/staff/${id}`,
  invoice: (id: string) => `/invoices/${id}`,
  domains: "/domains",
  mailboxes: "/mailboxes",
  sharedMailboxes: "/shared-mailboxes",
  lists: "/lists",
  imports: "/imports",
  aliases: "/aliases",
  forwarders: "/forwarding",
  importMailboxes: "/mailboxes/import",
  users: "/staff",
  invoices: "/invoices",
  support: "/support",
} satisfies PortalLinks;

const PORTAL: Portal = {
  tenants: ["customer"],
  search: { domains: LINKS.domain, mailboxes: LINKS.mailbox },
  bar: ["/", "/mailboxes", "/domains", "/support", "/subscription", "/invoices"],
  menu: [
    { label: "Dashboard", href: "/", icon: LayoutDashboard },
    {
      label: "Email",
      icon: Mail,
      items: [
        { label: "Mailboxes", href: "/mailboxes", icon: Inbox, needs: ["mailboxes:read"] },
        { label: "Shared mailboxes", href: "/shared-mailboxes", icon: MessagesSquare, needs: ["mailboxes:read"] },
        { label: "Aliases", href: "/aliases", icon: AtSign, needs: ["mailboxes:read"] },
        { label: "Lists", href: "/lists", icon: ListTree, needs: ["mailboxes:read"] },
        { label: "Forwarding", href: "/forwarding", icon: Forward, needs: ["mailboxes:read"] },
        { label: "Mail rules", href: "/mail-rules", icon: ListChecks, needs: ["mailboxes:read"] },
        { label: "Bring old mail", href: "/imports", icon: MailPlus, needs: ["mailboxes:read"] },
        { label: "Create many mailboxes", href: "/mailboxes/import", icon: FileUp, needs: ["mailboxes:manage"] },
      ],
    },
    { label: "Domains", href: "/domains", icon: Globe, needs: ["domains:read"] },
    {
      label: "Reports",
      icon: FileChartColumn,
      items: [
        { label: "Find an email", href: "/reports/find-email", icon: MailSearch, needs: ["mail-log:read"] },
        { label: "Sign-ins", href: "/reports/sign-ins", icon: LogIn, needs: ["mail-log:read", "mailboxes:read"] },
        { label: "Nearly full", href: "/reports/nearly-full", icon: Gauge, needs: ["mailboxes:read"] },
        { label: "Unused mailboxes", href: "/reports/unused", icon: MailMinus, needs: ["mail-log:read", "mailboxes:read"] },
        { label: "Usage", href: "/usage", icon: ChartPie, needs: ["mailboxes:read"] },
        { label: "Audit log", href: "/audit-log", icon: ScrollText, needs: ["audit:read"] },
      ],
    },
    {
      label: "Billing",
      icon: IndianRupee,
      items: [
        { label: "Subscription", href: "/subscription", icon: Repeat, billing: "here", needs: ["billing:read"] },
        // Customers of a reseller get their invoices from it.
        { label: "Invoices", href: "/invoices", icon: ReceiptIndianRupee, billing: "past", needs: ["billing:read"], when: (me) => me.direct === true },
      ],
    },
    { label: "Plan", href: "/subscription", icon: Package, billing: "elsewhere", needs: ["billing:read"] },
    {
      label: "Account",
      icon: CircleUser,
      items: [
        { label: "Company", href: "/company", icon: BriefcaseBusiness, when: (me) => me.role === "CUSTOMER_ADMIN" },
        { label: "Staff", href: "/staff", icon: UserCog, needs: ["users:read"] },
        // One half needs a right to mailboxes, the other one to people.
        { label: "Sign-in rules", href: "/sign-in-rules", icon: ShieldCheck, when: (me) => me.permissions.includes("mailboxes:read") || me.permissions.includes("users:read") },
        { label: "API keys", href: "/api-keys", icon: KeyRound, needs: ["api-keys:manage"] },
      ],
    },
    { label: "Support", href: "/support", icon: LifeBuoy },
    { label: "Open webmail", href: "", at: (home) => home.webmail_url, icon: ExternalLink, external: true },
  ],
  inner: [
    { label: "New import", href: "/imports/new", needs: ["mailboxes:manage", "domains:read"] },
  ],
};

export function PortalShell({ children }: { children: ReactNode }) {
  return (
    <Shell portal={PORTAL} attention={useAttention}>
      <LinksProvider links={LINKS}>{children}</LinksProvider>
    </Shell>
  );
}
