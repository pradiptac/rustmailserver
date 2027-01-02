"use client";

import { Chart } from "../../components/chart";
import { Ring } from "../../components/ring";
import { useMe } from "../../components/shell";
import { DataTable } from "../../components/table";
import { Card, Change, Limits, Loaded, LoadError, Loading, ShortList, Stat, StatusBadge } from "../../components/ui";
import { HardDrive } from "lucide-react";
import type { SubscriptionCounts, UsagePoint } from "../../lib/api-types";
import { bytes, date } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { periodsIn, rangeOf } from "../../lib/periods";
import { may } from "../../lib/roles";
import { useApi, useList } from "../../lib/use-api";
import { mailboxesOf, plural, STATUS } from "../billing/parts";
import { Name } from "../imports/parts";
import { DomainBadge } from "../mail/states";
import { isShared } from "../reports/filters";

/** What the dashboards of several portals show. Each part asks only for what the person may read. */

const DAY = 86_400_000;

/** Everything in the scope of the person, day by day for 30 days. Nothing for who may not read it. */
export function useTotalUsage(wanted = true) {
  const allowed = may(useMe(), "customers:read");
  const read = useApi("/api/v1/usage/total", wanted && allowed ? {} : null);
  const first = read.data?.[0];
  const last = read.data?.at(-1);
  return {
    ...read,
    first,
    last,
    /** Between them: fewer than 29 on a young platform, and the text says how many. */
    days: first && last ? Math.round((Date.parse(last.day) - Date.parse(first.day)) / DAY) : 0,
  };
}

/** Value and change are both from the record of the days. The other figures count now, and count other things. */
export function BookedStorage({ of: { first, last, days } }: { of: ReturnType<typeof useTotalUsage> }) {
  if (!last || !first?.storage_booked_bytes || days < 1) return null;
  return (
    <Stat
      label="Booked storage"
      icon={HardDrive}
      href="/usage"
      value={bytes(last.storage_booked_bytes)}
      detail={<Change from={first.storage_booked_bytes} to={last.storage_booked_bytes} days={days} />}
    />
  );
}

export function StorageCard({ of }: { of: ReturnType<typeof useTotalUsage> }) {
  const times = periodsIn("day", rangeOf("day", {}));
  const { data, error, reload } = of;
  const values = (points: UsagePoint[], pick: (point: UsagePoint) => number) => {
    const known = new Map(points.map((point) => [point.period, pick(point)]));
    return times.map((time) => known.get(time) ?? null);
  };
  return (
    <Card>
      {data ? (
        <Chart
          title="Storage"
          heading="h2"
          unit="of all mailboxes, for each day"
          binary
          format={bytes}
          latest="now"
          times={times}
          lines={[
            { name: "Booked", values: values(data, (point) => point.storage_booked_bytes) },
            { name: "Used", values: values(data, (point) => point.storage_used_bytes) },
          ]}
          empty="Nothing was recorded in these 30 days."
        />
      ) : error ? <LoadError error={error} retry={reload} /> : <Loading />}
    </Card>
  );
}

/** Active is what most of them are, so it has the colour of the brand; unpaid ones have that of a warning. */
export function SubscriptionRing({ counts }: { counts: SubscriptionCounts }) {
  const links = useLinks();
  const { billing_elsewhere } = useMe();
  if (billing_elsewhere) {
    return (
      <Card title="Plans of customers" all={links.customers ? { href: links.customers, label: "View all customers" } : undefined}>
        <Ring
          label="Plans of customers"
          unit="plans"
          parts={[
            // Those who ordered here before and have not paid are in the days of grace, and mail works.
            { name: "Active", value: counts.active + counts.grace, slot: 0 },
            { name: "Blocked, not paid", value: counts.blocked, slot: 3 },
          ]}
        />
      </Card>
    );
  }
  return (
    <Card title="Subscriptions" all={links.subscriptions ? { href: links.subscriptions, label: "View all subscriptions" } : undefined}>
      <Ring
        label="Subscriptions"
        unit="subscriptions"
        parts={[
          { name: "Active", value: counts.active, slot: 0 },
          { name: "Not paid yet", value: counts.pending, slot: 1 },
          { name: "Unpaid", value: counts.grace, slot: 2 },
          { name: "Blocked", value: counts.blocked, slot: 3 },
        ]}
      />
      {counts.renewals_in_7_days > 0 && (
        <p className="mt-3 text-center text-sm text-muted-foreground">{plural(counts.renewals_in_7_days, "renews", "renew")} within 7 days</p>
      )}
    </Card>
  );
}

export function NewestDomains() {
  const list = useList("/api/v1/domains", { limit: 5 });
  const { domains } = useLinks();
  return (
    <Card title="Newest domains" flush all={domains && list.rows.length > 0 ? { href: domains, label: "View all domains" } : undefined}>
      <Loaded from={{ ...list, data: list.whole }}>
        {() => (
          <ShortList
            empty="No domains yet."
            items={list.rows.slice(0, 5).map((row) => ({
              key: row.id,
              title: <LinkTo to="domain" id={row.id}><Name>{row.name}</Name></LinkTo>,
              state: <DomainBadge domain={row} />,
            }))}
          />
        )}
      </Loaded>
    </Card>
  );
}

/** A full mailbox receives nothing, so whoever is in charge sees them before that. */
export function FullestMailboxes({ all }: { all?: { href: string; label: string } }) {
  const list = useList("/api/v1/mailboxes", { nearly_full: true, limit: 4 });
  return (
    <Card title="Nearly full mailboxes" flush all={list.rows.length > 0 ? all : undefined}>
      <Loaded from={{ ...list, data: list.whole }}>
        {() => list.rows.length === 0 ? <ShortList items={[]} empty="No mailbox uses 80 % of its storage." /> : (
          <Limits
            items={list.rows.slice(0, 4).map((box) => ({
              key: box.id,
              title: <LinkTo to={isShared(box) ? "sharedMailbox" : "mailbox"} id={box.id}><Name>{box.address}</Name></LinkTo>,
              used: box.used_bytes ?? 0,
              most: box.quota_bytes,
              text: `${bytes(box.used_bytes ?? 0)} of ${bytes(box.quota_bytes)}`,
              what: `Used storage of ${box.address}`,
            }))}
          />
        )}
      </Loaded>
    </Card>
  );
}

export function NewestSubscriptions() {
  const list = useList("/api/v1/subscriptions", { limit: 5 });
  const { subscriptions } = useLinks();
  return (
    <Card title="Newest subscriptions" flush all={subscriptions && list.rows.length > 0 ? { href: subscriptions, label: "View all" } : undefined}>
      <DataTable
        // Five are enough here.
        list={{ ...list, rows: list.rows.slice(0, 5), more: null }}
        bare
        label="Newest subscriptions"
        empty="No subscriptions yet."
        columns={[
          { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
          { header: "Plan", cell: (row) => <LinkTo to="subscription" id={row.id}>{row.plan.name}</LinkTo> },
          { header: "Mailboxes", right: true, cell: (row) => mailboxesOf(row).toLocaleString("en-IN") },
          { header: "Since", cell: (row) => <span className="whitespace-nowrap">{date(row.created_at)}</span> },
          { header: "Status", cell: (row) => <StatusBadge value={row.status} map={STATUS} /> },
        ]}
      />
    </Card>
  );
}
