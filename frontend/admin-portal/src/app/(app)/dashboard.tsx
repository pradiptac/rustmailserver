"use client";

import { Card, Loaded, PageHeader, Stat } from "@resellermail/portal/components/ui";
import type { Dashboard as Figures } from "@resellermail/portal/lib/api-types";
import { money, number } from "@resellermail/portal/lib/format";
import { useApi } from "@resellermail/portal/lib/use-api";
import {
  ChevronRight, CircleAlert, CircleCheck, CircleX, CreditCard, Globe, HardDrive, Inbox, Repeat, Store, Users,
} from "lucide-react";
import Link from "next/link";

const some = (count: number, one: string, many: string) => `${number(count)} ${count === 1 ? one : many}`;

/** What somebody has to look at, the worst first. */
function tasks({ mail_nodes, domains, subscriptions }: Figures) {
  return [
    { count: mail_nodes?.down ?? 0, bad: true, href: "/mail-nodes", one: "mail server is down", many: "mail servers are down", hint: "Its mailboxes cannot be reached." },
    { count: mail_nodes?.unknown ?? 0, bad: false, href: "/mail-nodes", one: "mail server was not checked lately", many: "mail servers were not checked lately", hint: "The monitoring may have stopped." },
    { count: mail_nodes?.new ?? 0, bad: false, href: "/mail-nodes", one: "mail server is new", many: "mail servers are new", hint: "Check it and put it into use. Until then it takes no domains." },
    { count: subscriptions?.blocked ?? 0, bad: true, href: "/subscriptions?status=blocked", one: "subscription is blocked", many: "subscriptions are blocked", hint: "Unpaid for too long: nobody can read or send mail." },
    { count: subscriptions?.grace ?? 0, bad: false, href: "/subscriptions?status=grace", one: "subscription is unpaid", many: "subscriptions are unpaid", hint: "Mail still works for some days." },
    { count: domains?.problems ?? 0, bad: false, href: "/domains?status=problems", one: "domain has DNS problems", many: "domains have DNS problems", hint: "Mail may not arrive, or arrive as spam." },
  ].filter(({ count }) => count > 0);
}

function Attention({ figures }: { figures: Figures }) {
  const open = tasks(figures);
  return (
    <Card title="Needs attention">
      {open.length === 0 ? (
        <p className="flex items-center gap-3">
          <CircleCheck className="size-5 shrink-0 text-success" aria-hidden />
          Nothing at the moment.
        </p>
      ) : (
        <ul className="-my-2 divide-y divide-base-300">
          {open.map(({ count, bad, href, one, many, hint }) => (
            <li key={one}>
              <Link href={href} className="group flex items-center gap-3 py-3">
                {bad ? <CircleX className="size-5 shrink-0 text-error" aria-hidden /> : <CircleAlert className="size-5 shrink-0 text-warning" aria-hidden />}
                <span className="min-w-0 flex-1">
                  <span className="block font-medium group-hover:underline">{some(count, one, many)}</span>
                  <span className="block text-sm text-base-content/75">{hint}</span>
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

export function Dashboard() {
  const summary = useApi("/api/v1/summary", {}, () => 60_000);
  return (
    <>
      <PageHeader title="Dashboard" />
      <Loaded from={summary}>
        {(figures) => {
          const { resellers, customers, domains, mailboxes, subscriptions, payments_this_month: payments, mail_nodes: nodes } = figures;
          return (
            <>
              <Attention figures={figures} />
              <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-3">
                {resellers && <Stat label="Resellers" icon={Store} href="/resellers" value={number(resellers.active)} detail={`active, ${number(resellers.suspended)} suspended`} />}
                {customers && <Stat label="Customers" icon={Users} href="/customers" value={number(customers.active)} detail={`active, ${number(customers.new_this_month)} new this month`} />}
                {subscriptions && <Stat label="Subscriptions" icon={Repeat} href="/subscriptions" value={number(subscriptions.active)} detail={`active, ${number(subscriptions.renewals_in_7_days)} renew within 7 days`} />}
                {domains && <Stat label="Domains" icon={Globe} href="/domains" value={number(domains.active)} detail={`active, ${number(domains.pending + domains.verified)} being set up`} />}
                {mailboxes && <Stat label="Mailboxes" icon={Inbox} href="/mailboxes" value={number(mailboxes.active)} detail={`active, ${number(mailboxes.suspended)} suspended`} />}
                {payments && <Stat label="Online payments this month" icon={CreditCard} href="/payments" value={money(payments.amount_minor)} detail={some(payments.count, "payment", "payments")} />}
                {nodes && <Stat label="Mail servers" icon={HardDrive} href="/mail-nodes" value={`${number(nodes.up)} of ${number(nodes.up + nodes.down + nodes.unknown)}`} detail={`running${nodes.maintenance > 0 ? `, ${number(nodes.maintenance)} in maintenance` : ""}`} />}
              </div>
            </>
          );
        }}
      </Loaded>
    </>
  );
}
