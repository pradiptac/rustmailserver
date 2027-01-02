"use client";

import { AttentionCard, useSummary, type Attention } from "@resellermail/portal/components/attention";
import { Chart } from "@resellermail/portal/components/chart";
import { useMe } from "@resellermail/portal/components/shell";
import { Board, Card, Figures, Limits, Loaded, Loading, PageHeader, ShortList, Stat, StatusBadge } from "@resellermail/portal/components/ui";
import { REQUEST_STATUS } from "@resellermail/portal/features/billing/parts";
import { BookedStorage, NewestDomains, NewestSubscriptions, StorageCard, SubscriptionRing, useTotalUsage } from "@resellermail/portal/features/dashboard/parts";
import type { Dashboard as Summary } from "@resellermail/portal/lib/api-types";
import { bytes, date, money, number } from "@resellermail/portal/lib/format";
import { LinkTo } from "@resellermail/portal/lib/links";
import { may } from "@resellermail/portal/lib/roles";
import { isSupport } from "@resellermail/portal/lib/support";
import { useApi, useList } from "@resellermail/portal/lib/use-api";
import { buttonLook } from "@resellermail/portal/ui/button";
import { CircleX, CreditCard, HardDrive, Inbox, Store, TriangleAlert, Users } from "lucide-react";
import Link from "next/link";
import { useOpenAlarms } from "./alarms/parts";

const some = (count: number, one: string, many: string) => `${number(count)} ${count === 1 ? one : many}`;

/** What somebody has to look at, the worst first. */
function tasks({ mail_nodes, mail_moves, mail_names, domains, subscriptions }: Summary, elsewhere: boolean) {
  return [
    { count: mail_nodes?.down ?? 0, bad: true, href: "/mail-nodes", one: "mail server is down", many: "mail servers are down", hint: "Its mailboxes cannot be reached." },
    { count: mail_nodes?.shows_secrets ?? 0, bad: true, href: "/mail-nodes", one: "mail server shows password hashes", many: "mail servers show password hashes", hint: "A move was cut off. Start the move worker once: it hides them again." },
    { count: mail_nodes?.unknown ?? 0, bad: false, href: "/mail-nodes", one: "mail server was not checked lately", many: "mail servers were not checked lately", hint: "The monitoring may have stopped." },
    { count: mail_nodes?.new ?? 0, bad: false, href: "/mail-nodes", one: "mail server is new", many: "mail servers are new", hint: "Check it and put it into use. Until then it takes no domains." },
    { count: mail_moves?.waiting_for_worker ?? 0, bad: false, href: "/mail-moves", one: "move waits for the move worker", many: "moves wait for the move worker", hint: "Somebody has to start it." },
    { count: mail_names?.problems ?? 0, bad: false, href: "/mail-names", one: "DNS entry of the platform is not right", many: "DNS entries of the platform are not right", hint: "Or not checked yet. Mail programs find the mail servers through them." },
    { count: mail_nodes && domains ? domains.being_prepared : 0, bad: false, href: "/domains?status=being_prepared", one: "domain waits for a mail server with room", many: "domains wait for a mail server with room", hint: "Put another server into use, or raise a limit." },
    { count: elsewhere ? (subscriptions?.blocked ?? 0) : 0, bad: false, href: "/customers", one: "customer is blocked because its plan is not paid", many: "customers are blocked because their plans are not paid", hint: "Your other portal said so. Nobody there can read or send mail until it is paid." },
    { count: elsewhere ? 0 : (subscriptions?.blocked ?? 0), bad: true, href: "/subscriptions?status=blocked", one: "subscription is blocked", many: "subscriptions are blocked", hint: "Unpaid for too long: nobody can read or send mail." },
    { count: elsewhere ? 0 : (subscriptions?.grace ?? 0), bad: false, href: "/subscriptions?status=grace", one: "subscription is unpaid", many: "subscriptions are unpaid", hint: "Mail still works for some days." },
    { count: domains?.problems ?? 0, bad: false, href: "/domains?status=problems", one: "domain has DNS problems", many: "domains have DNS problems", hint: "Mail may not arrive, or arrive as spam." },
  ].filter(({ count }) => count > 0);
}

/** For the bell and the dashboard: what the summary says, and the open alarms. */
export function useAttention(figures: Summary | undefined): Attention {
  const { billing_elsewhere } = useMe();
  const { allowed, data, error, loading } = useOpenAlarms();
  const urgent = data?.filter(({ severity }) => severity === "urgent") ?? [];
  const others = (data?.length ?? 0) - urgent.length;
  const unknown = allowed && !!error;
  const item = (key: string, bad: boolean, href: string, title: string, hint: string) =>
    ({ key, tone: bad ? "error" : "warning", icon: bad ? CircleX : TriangleAlert, href, title, hint }) as const;
  const items = [
    ...urgent.map(({ id, summary, action }) => item(id, true, "/alarms", summary, action)),
    unknown && item("unknown", false, "/alarms", "The alarms could not be read", "There may be more that is wrong."),
    others > 0 && item("others", false, "/alarms", some(others, "important alarm is open", "important alarms are open"), "Not urgent, but to be solved soon."),
    ...(figures ? tasks(figures, billing_elsewhere) : []).map(({ count, bad, href, one, many, hint }) => item(one, bad, href, some(count, one, many), hint)),
  ].filter((task) => task !== false).sort((a, b) => Number(b.tone === "error") - Number(a.tone === "error"));
  // Without the alarms nobody can say that there is nothing.
  return { items, loading };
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

/** The use of the servers against what they may take. */
function MailServers({ moves }: { moves: Summary["mail_moves"] }) {
  const nodes = useApi("/api/v1/mail-nodes", {}, () => 60_000);
  return (
    <Card title="Mail servers" flush all={{ href: "/mail-nodes", label: "View all servers" }}>
      <Loaded from={nodes}>
        {(rows) => {
          const used = rows.filter(({ status }) => status === "active" || status === "draining");
          if (used.length === 0) return <ShortList items={[]} empty="No mail server is in use yet." />;
          return (
            <>
              <Limits
                items={used.slice(0, 3).map((node) => {
                  const title = <LinkTo to="mailNode" id={node.id}>{node.name}</LinkTo>;
                  // The number of mailboxes, or the storage if only that has a limit.
                  return node.max_mailboxes || !node.storage_bytes
                    ? { key: node.id, title, used: node.mailboxes, most: node.max_mailboxes, text: `${number(node.mailboxes)}${node.max_mailboxes ? ` of ${number(node.max_mailboxes)}` : ""} mailboxes`, what: `Mailboxes on ${node.name}` }
                    : { key: node.id, title, used: node.used_bytes, most: node.storage_bytes, text: `${bytes(node.used_bytes)} of ${bytes(node.storage_bytes)}`, what: `Used storage of ${node.name}` };
                })}
              />
              {moves && moves.running > 0 && (
                <p className="px-5 pb-4 text-sm"><Link href="/mail-moves" className="link">{some(moves.running, "domain is being moved", "domains are being moved")}</Link></p>
              )}
            </>
          );
        }}
      </Loaded>
    </Card>
  );
}

/** What the monitoring measured on all servers together. */
function MailFlow({ usage }: { usage: ReturnType<typeof useTotalUsage> }) {
  const figures = useApi("/api/v1/monitoring/figures", { query: { range: "7d" } }, () => 300_000);
  const known = figures.data?.available ? figures.data : null;
  // Prometheus is a choice of whoever installs the platform. The storage is always known.
  if (!known) return figures.loading ? <Card><Loading /></Card> : <StorageCard of={usage} />;
  const sum = (name: string) => {
    const lines = known.figures.find((figure) => figure.name === name)?.lines ?? [];
    const long = Math.max(0, ...lines.map(({ values }) => values.length));
    return Array.from({ length: long }, (_, at) => {
      const values = lines.flatMap((line) => line.values[at] ?? []);
      return values.length > 0 ? values.reduce((all, value) => all + value, 0) : null;
    });
  };
  const lines = [{ name: "Delivered", values: sum("mail_delivered") }, { name: "Refused", values: sum("mail_refused") }];
  const count = Math.max(...lines.map(({ values }) => values.length));
  const from = Date.parse(known.from);
  return (
    <Card>
      <Chart
        title="Mail in 7 days"
        heading="h2"
        unit="messages an hour, on all servers"
        latest="now"
        times={Array.from({ length: count }, (_, at) => new Date(from + at * known.step_seconds * 1000).toISOString())}
        lines={lines.map((line) => ({ ...line, values: Array.from({ length: count }, (_, at) => line.values[at] ?? null) }))}
      />
    </Card>
  );
}

function PaymentRequests() {
  const list = useList("/api/v1/payment-requests", { limit: 4 });
  return (
    <Card title="Payment requests" flush all={list.rows.length > 0 ? { href: "/payment-requests", label: "View all requests" } : undefined}>
      <Loaded from={{ ...list, data: list.whole }}>
        {() => (
          <ShortList
            empty="Nobody was asked to pay online yet."
            items={list.rows.slice(0, 4).map((row) => ({
              key: row.id,
              title: <span className="font-medium tabular-nums">{money(row.amount_minor)}</span>,
              hint: date(row.created_at),
              state: <StatusBadge value={row.status} map={REQUEST_STATUS} />,
            }))}
          />
        )}
      </Loaded>
    </Card>
  );
}

export function Dashboard() {
  const me = useMe();
  const support = isSupport(me);
  const summary = useSummary();
  const usage = useTotalUsage(!support);
  return (
    <>
      <PageHeader title="Dashboard" />
      <Loaded from={summary}>
        {(figures) => {
          const { resellers, customers, mailboxes, subscriptions, domains, payments_this_month, mail_nodes: nodes, mail_moves: moves } = figures;
          const payments = me.billing_elsewhere ? null : payments_this_month;
          const reads = !support || me.opened !== undefined;
          // Three cards share a row. Without the payments the others fill it.
          const third = !me.billing_elsewhere ? "md:col-span-2" : nodes && domains ? "md:col-span-3" : "md:col-span-6";
          return (
            <>
              {support && <OpenCustomer />}
              <Figures>
                {resellers && <Stat label="Resellers" icon={Store} href="/resellers" value={number(resellers.active)} detail={`active, ${number(resellers.suspended)} suspended`} />}
                {customers && <Stat label="Customers" icon={Users} href="/customers" value={number(customers.active)} detail={`active, ${number(customers.new_this_month)} new this month`} />}
                {mailboxes && (
                  <Stat
                    label="Mailboxes"
                    icon={Inbox}
                    href="/mailboxes"
                    value={number(mailboxes.active)}
                    detail={`active, ${number(mailboxes.suspended)} suspended`}
                  />
                )}
                {payments && <Stat label="Online payments this month" icon={CreditCard} href="/payments" value={money(payments.amount_minor)} detail={some(payments.count, "payment", "payments")} />}
                {support && nodes && <Stat label="Mail servers" icon={HardDrive} href="/mail-nodes" value={`${number(nodes.up)} of ${number(nodes.up + nodes.down + nodes.unknown)}`} detail={`running${nodes.maintenance > 0 ? `, ${number(nodes.maintenance)} in maintenance` : ""}`} />}
              </Figures>
              <Board side={<><AttentionCard /><BookedStorage of={usage} /></>}>
                {subscriptions && <div className="*:h-full md:col-span-3"><SubscriptionRing counts={subscriptions} /></div>}
                {may(me, "monitoring:read") && <div className={`*:h-full ${subscriptions ? "md:col-span-3" : "md:col-span-6"}`}><MailFlow usage={usage} /></div>}
                {nodes && <div className={`*:h-full ${reads ? third : "md:col-span-6"}`}><MailServers moves={moves} /></div>}
                {domains && reads && <div className={`*:h-full ${third}`}><NewestDomains /></div>}
                {payments && <div className="*:h-full md:col-span-2"><PaymentRequests /></div>}
              </Board>
              {subscriptions && !me.billing_elsewhere && <NewestSubscriptions />}
            </>
          );
        }}
      </Loaded>
    </>
  );
}
