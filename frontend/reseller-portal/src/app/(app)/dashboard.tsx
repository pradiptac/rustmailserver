"use client";

import { FirstSteps, type Step } from "@resellermail/portal/components/first-steps";
import { useMe } from "@resellermail/portal/components/shell";
import { Card, Loaded, PageHeader, Stat } from "@resellermail/portal/components/ui";
import { DataTable } from "@resellermail/portal/components/table";
import { TenantState } from "@resellermail/portal/features/tenants/tenant-status";
import type { Dashboard as Figures } from "@resellermail/portal/lib/api-types";
import { date, money, number } from "@resellermail/portal/lib/format";
import { LinkTo } from "@resellermail/portal/lib/links";
import { may } from "@resellermail/portal/lib/roles";
import { useApi, useList } from "@resellermail/portal/lib/use-api";
import { ChevronRight, CircleAlert, CircleCheck, CircleX, Globe, Inbox, Repeat, Store, Users, WalletCards } from "lucide-react";
import Link from "next/link";

const some = (count: number, one: string, many: string) => `${number(count)} ${count === 1 ? one : many}`;

/** What somebody has to look at, the worst first. */
function tasks({ domains, subscriptions, wallet }: Figures) {
  const left = wallet && wallet.balance_minor + wallet.credit_limit_minor;
  const renewals = subscriptions?.renewals_in_7_days ?? 0;
  return [
    subscriptions && {
      count: subscriptions.blocked,
      bad: true,
      href: "/subscriptions?status=blocked",
      text: some(subscriptions.blocked, "customer is blocked because nothing was paid", "customers are blocked because nothing was paid"),
      hint: "Nobody there can read or send mail. They go on once your wallet covers it.",
    },
    subscriptions && {
      count: subscriptions.grace,
      bad: false,
      href: "/subscriptions?status=grace",
      text: some(subscriptions.grace, "subscription is unpaid", "subscriptions are unpaid"),
      hint: "Mail still works for 7 days after the end of the period.",
    },
    // The API does not say what the renewals cost, so nothing more is claimed.
    left != null && {
      count: left <= 0 && renewals > 0 ? 1 : 0,
      bad: true,
      href: "/wallet",
      text: `Your wallet is empty, and ${some(renewals, "subscription renews", "subscriptions renew")} within 7 days`,
      hint: "Add money, so that they can be renewed.",
    },
    domains && {
      count: domains.problems,
      bad: false,
      href: "/domains?status=problems",
      text: some(domains.problems, "domain has DNS problems", "domains have DNS problems"),
      hint: "Mail may not arrive, or arrive as spam.",
    },
  ].filter((task) => task != null && task !== false && task.count > 0) as { bad: boolean; href: string; text: string; hint: string }[];
}

function Attention({ figures }: { figures: Figures }) {
  const open = tasks(figures);
  return (
    <Card title="Needs attention">
      {open.length === 0 ? (
        <p className="flex items-center gap-3">
          <CircleCheck className="size-5 shrink-0 text-success-foreground" aria-hidden />
          Nothing at the moment.
        </p>
      ) : (
        <ul className="-my-2 divide-y divide-border">
          {open.map(({ bad, href, text, hint }) => (
            <li key={href}>
              <Link href={href} className="group flex items-center gap-3 py-3">
                {bad ? <CircleX className="size-5 shrink-0 text-destructive" aria-hidden /> : <CircleAlert className="size-5 shrink-0 text-warning-foreground" aria-hidden />}
                <span className="min-w-0 flex-1">
                  <span className="block font-medium group-hover:underline">{text}</span>
                  <span className="block text-sm text-muted-foreground">{hint}</span>
                </span>
                <ChevronRight className="size-5 shrink-0" aria-hidden />
              </Link>
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}

/**
 * What a new reseller needs before it can sell. Only the steps that this person
 * can do, and only while one of them is left.
 */
function Begin({ figures: { wallet, customers, subscriptions } }: { figures: Figures }) {
  const me = useMe();
  // The page with the address is for administrators only, and only those who buy from the platform get invoices from it.
  const invoiced = me.direct === true && me.role !== "RESELLER_STAFF" && may(me, "billing:manage");
  const brands = may(me, "branding:manage");
  const path = { id: me.tenant.id ?? "" };
  const profile = useApi("/api/v1/billing-profiles/{id}", invoiced ? { path } : null);
  const brand = useApi("/api/v1/brands/{id}", brands ? { path } : null);
  // Without an answer nothing is claimed; the rest of the dashboard does not need it.
  if (profile.loading || profile.error || brand.loading || brand.error) return null;
  const sold = subscriptions && subscriptions.active + subscriptions.grace + subscriptions.blocked > 0;
  const steps = [
    invoiced && {
      title: "Enter your billing address",
      done: Boolean(profile.data),
      text: "It is on your invoices, and its state decides which tax applies.",
      link: { href: "/company", label: "Enter address" },
    },
    wallet && may(me, "billing:manage") && {
      title: "Put money into your wallet",
      done: Boolean(sold) || wallet.balance_minor + wallet.credit_limit_minor > 0,
      text: "The subscriptions of your customers are paid from it.",
      link: { href: "/wallet", label: "Open wallet" },
    },
    brands && {
      title: "Set up your brand",
      done: Boolean(brand.data?.own),
      text: "Your customers then see your name, logo and colour, and a portal address of your own.",
      link: { href: "/brand", label: "Set up brand" },
    },
    customers && may(me, "customers:manage") && {
      title: "Create your first customer",
      done: customers.active + customers.suspended + customers.closed > 0,
      text: "Then order a subscription for it and invite its administrator.",
      link: { href: "/customers", label: "Open customers" },
    },
  ].filter((step): step is Step & { link: NonNullable<Step["link"]> } => Boolean(step));
  return steps.every((step) => step.done) ? null : <FirstSteps steps={steps} anyOrder />;
}

function NewestCustomers() {
  const me = useMe();
  const list = useList("/api/v1/customers", { limit: 5 });
  return (
    <section className="space-y-4">
      <h2 className="text-lg font-semibold">Newest customers</h2>
      <DataTable
        // Five are enough here; all of them are under "Customers".
        list={{ ...list, more: null }}
        label="Newest customers"
        empty="No customers yet. Create the first one under “Customers”."
        columns={[
          { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.id}>{row.name}</LinkTo> },
          may(me, "billing:read") && { header: "Plan", cell: (row) => row.plan_name },
          { header: "Since", cell: (row) => date(row.created_at) },
          { header: "Status", cell: (row) => <TenantState of={row} /> },
        ]}
      />
    </section>
  );
}

export function Dashboard() {
  const me = useMe();
  const summary = useApi("/api/v1/summary", {}, () => 60_000);
  return (
    <>
      <PageHeader title="Dashboard" />
      <Loaded from={summary}>
        {(figures) => {
          const { resellers, customers, domains, mailboxes, subscriptions, wallet } = figures;
          return (
            <>
              {(subscriptions || domains) && <Attention figures={figures} />}
              <Begin figures={figures} />
              <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-3">
                {wallet && (
                  <Stat
                    label="Wallet"
                    icon={WalletCards}
                    href="/wallet"
                    value={money(wallet.balance_minor)}
                    detail={wallet.credit_limit_minor > 0 ? `${money(Math.max(wallet.balance_minor + wallet.credit_limit_minor, 0))} can be spent, with your credit limit` : "for orders and renewals"}
                  />
                )}
                {subscriptions && <Stat label="Subscriptions" icon={Repeat} href="/subscriptions" value={number(subscriptions.active)} detail={`active, ${number(subscriptions.renewals_in_7_days)} renew within 7 days`} />}
                {customers && <Stat label="Customers" icon={Users} href="/customers" value={number(customers.active)} detail={`active, ${number(customers.new_this_month)} new this month`} />}
                {resellers && <Stat label="Resellers" icon={Store} href="/resellers" value={number(resellers.active)} detail={`active, ${number(resellers.suspended)} suspended`} />}
                {domains && <Stat label="Domains" icon={Globe} href="/domains" value={number(domains.active)} detail={`active, ${number(domains.pending + domains.verified)} being set up`} />}
                {mailboxes && <Stat label="Mailboxes" icon={Inbox} href="/mailboxes" value={number(mailboxes.active)} detail={`active, ${number(mailboxes.suspended)} suspended`} />}
              </div>
              {may(me, "customers:read") && <NewestCustomers />}
            </>
          );
        }}
      </Loaded>
    </>
  );
}
