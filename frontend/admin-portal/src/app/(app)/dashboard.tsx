"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { Card, Figures, Loaded, Loading, PageHeader, Stat, Tasks } from "@resellermail/portal/components/ui";
import type { Dashboard as Summary } from "@resellermail/portal/lib/api-types";
import { money, number } from "@resellermail/portal/lib/format";
import { isSupport } from "@resellermail/portal/lib/support";
import { useApi } from "@resellermail/portal/lib/use-api";
import { buttonLook } from "@resellermail/portal/ui/button";
import {
  ArrowRightLeft, CircleAlert, CircleCheck, CircleX, CreditCard, Globe, HardDrive, Inbox, Repeat, Store, Users,
} from "lucide-react";
import Link from "next/link";
import { useOpenAlarms } from "./alarms/parts";

const some = (count: number, one: string, many: string) => `${number(count)} ${count === 1 ? one : many}`;

/** What somebody has to look at, the worst first. */
function tasks({ mail_nodes, mail_moves, mail_names, domains, subscriptions }: Summary) {
  return [
    { count: mail_nodes?.down ?? 0, bad: true, href: "/mail-nodes", one: "mail server is down", many: "mail servers are down", hint: "Its mailboxes cannot be reached." },
    { count: mail_nodes?.shows_secrets ?? 0, bad: true, href: "/mail-nodes", one: "mail server shows password hashes", many: "mail servers show password hashes", hint: "A move was cut off. Start the move worker once: it hides them again." },
    { count: mail_nodes?.unknown ?? 0, bad: false, href: "/mail-nodes", one: "mail server was not checked lately", many: "mail servers were not checked lately", hint: "The monitoring may have stopped." },
    { count: mail_nodes?.new ?? 0, bad: false, href: "/mail-nodes", one: "mail server is new", many: "mail servers are new", hint: "Check it and put it into use. Until then it takes no domains." },
    { count: mail_moves?.waiting_for_worker ?? 0, bad: false, href: "/mail-moves", one: "move waits for the move worker", many: "moves wait for the move worker", hint: "Somebody has to start it." },
    { count: mail_names?.problems ?? 0, bad: false, href: "/mail-names", one: "DNS entry of the platform is not right", many: "DNS entries of the platform are not right", hint: "Or not checked yet. Mail programs find the mail servers through them." },
    { count: mail_nodes && domains ? domains.being_prepared : 0, bad: false, href: "/domains?status=being_prepared", one: "domain waits for a mail server with room", many: "domains wait for a mail server with room", hint: "Put another server into use, or raise a limit." },
    { count: subscriptions?.blocked ?? 0, bad: true, href: "/subscriptions?status=blocked", one: "subscription is blocked", many: "subscriptions are blocked", hint: "Unpaid for too long: nobody can read or send mail." },
    { count: subscriptions?.grace ?? 0, bad: false, href: "/subscriptions?status=grace", one: "subscription is unpaid", many: "subscriptions are unpaid", hint: "Mail still works for some days." },
    { count: domains?.problems ?? 0, bad: false, href: "/domains?status=problems", one: "domain has DNS problems", many: "domains have DNS problems", hint: "Mail may not arrive, or arrive as spam." },
  ].filter(({ count }) => count > 0);
}

function Attention({ figures }: { figures: Summary }) {
  const open = tasks(figures);
  const { allowed, data, error, loading } = useOpenAlarms();
  const urgent = data?.filter(({ severity }) => severity === "urgent") ?? [];
  const others = (data?.length ?? 0) - urgent.length;
  const unknown = allowed && !!error;
  const item = (key: string, bad: boolean, href: string, title: string, hint: string) =>
    ({ key, tone: bad ? "error" : "warning", icon: bad ? CircleX : CircleAlert, href, title, hint }) as const;
  const items = [
    ...urgent.map(({ id, summary, action }) => item(id, true, "/alarms", summary, action)),
    unknown && item("unknown", false, "/alarms", "The alarms could not be read", "There may be more that is wrong."),
    others > 0 && item("others", false, "/alarms", some(others, "important alarm is open", "important alarms are open"), "Not urgent, but to be solved soon."),
    ...open.map(({ count, bad, href, one, many, hint }) => item(one, bad, href, some(count, one, many), hint)),
  ].filter((task) => task !== false).sort((a, b) => Number(b.tone === "error") - Number(a.tone === "error"));
  return (
    <Card title="Needs attention" flush>
      {items.length > 0 ? (
        <Tasks items={items} />
      ) : loading ? (
        // Without the alarms nobody can say that there is nothing.
        <Loading />
      ) : (
        <p className="flex items-center gap-3 px-5 py-4 text-sm">
          <CircleCheck className="size-5 shrink-0 text-success-foreground" aria-hidden />
          Nothing at the moment.
        </p>
      )}
    </Card>
  );
}

/** Where the work of a support agent begins. */
function OpenCustomer() {
  return (
    <Card title="Help a customer">
      <p className="max-w-prose text-sm">
        You see names only. To see more of a customer, open it and say why: it stays open for an hour, and the customer can read your reason.
      </p>
      <p className="mt-4"><Link href="/support" className={buttonLook()}>Find a customer</Link></p>
    </Card>
  );
}

export function Dashboard() {
  const support = isSupport(useMe());
  const summary = useApi("/api/v1/summary", {}, () => 60_000);
  return (
    <>
      <PageHeader title="Dashboard" />
      <Loaded from={summary}>
        {(figures) => {
          const { resellers, customers, domains, mailboxes, subscriptions, payments_this_month: payments, mail_nodes: nodes, mail_moves: moves } = figures;
          return (
            <>
              {support && <OpenCustomer />}
              <Attention figures={figures} />
              <Figures>
                {resellers && <Stat label="Resellers" icon={Store} href="/resellers" value={number(resellers.active)} detail={`active, ${number(resellers.suspended)} suspended`} />}
                {customers && <Stat label="Customers" icon={Users} href="/customers" value={number(customers.active)} detail={`active, ${number(customers.new_this_month)} new this month`} />}
                {subscriptions && <Stat label="Subscriptions" icon={Repeat} href="/subscriptions" value={number(subscriptions.active)} detail={`active, ${number(subscriptions.renewals_in_7_days)} renew within 7 days`} />}
                {domains && <Stat label="Domains" icon={Globe} href="/domains" value={number(domains.active)} detail={`active, ${number(domains.pending + domains.verified)} being set up`} />}
                {mailboxes && <Stat label="Mailboxes" icon={Inbox} href="/mailboxes" value={number(mailboxes.active)} detail={`active, ${number(mailboxes.suspended)} suspended`} />}
                {payments && <Stat label="Online payments this month" icon={CreditCard} href="/payments" value={money(payments.amount_minor)} detail={some(payments.count, "payment", "payments")} />}
                {nodes && <Stat label="Mail servers" icon={HardDrive} href="/mail-nodes" value={`${number(nodes.up)} of ${number(nodes.up + nodes.down + nodes.unknown)}`} detail={`running${nodes.maintenance > 0 ? `, ${number(nodes.maintenance)} in maintenance` : ""}`} />}
                {moves && moves.running > 0 && <Stat label="Moves" icon={ArrowRightLeft} href="/mail-moves" value={number(moves.running)} detail={`running, ${number(moves.planned)} planned`} />}
              </Figures>
            </>
          );
        }}
      </Loaded>
    </>
  );
}
