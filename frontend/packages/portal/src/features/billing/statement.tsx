"use client";

import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SelectFilter, type Column } from "../../components/table";
import { Badge, Screen } from "../../components/ui";
import type { Statement as Charge } from "../../lib/api-types";
import { date, money } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { monthName } from "./invoices";
import { period } from "./parts";

const KINDS: Record<string, string> = {
  start: "New subscription",
  renewal: "Renewal",
  change: "Change",
  grace: "Days before a late payment",
};

/** The present month in India and the 23 before it. */
function lastMonths() {
  const now = new Intl.DateTimeFormat("en-CA", { timeZone: "Asia/Kolkata", year: "numeric", month: "2-digit" }).format(new Date());
  const [year = 0, month = 1] = now.split("-").map(Number);
  return Array.from({ length: 24 }, (_, back) => {
    const value = new Date(Date.UTC(year, month - 1 - back, 1)).toISOString().slice(0, 7);
    return [value, monthName(value)] as const;
  });
}

/** Everything that was charged: bought, and sold to those right below. */
export function Statement({ reseller, section }: { reseller?: string; section?: boolean }) {
  const me = useMe();
  const links = useLinks();
  const filters = useFilters();
  const months = lastMonths();
  const month = filters.choice("month", months.map(([value]) => value));
  const list = useList("/api/v1/charges", { reseller, month });
  // Only a master buys and sells here; the platform only sells, a reseller only buys.
  const both = me.tenant.kind === "master" && !reseller;
  const columns: Column<Charge>[] = [
    { header: "Date", cell: (row) => <span className="whitespace-nowrap font-normal">{date(row.created_at)}</span> },
    {
      header: "What",
      cell: (row) => (
        <>
          <LinkTo to="customer" id={row.customer}>{row.description}</LinkTo>
          <span className="block text-sm text-muted-foreground">
            {KINDS[row.kind]} · {period(row.period_start, row.period_end)}
          </span>
        </>
      ),
    },
    ...(both
      ? [{
          header: "Kind",
          cell: (row: Charge) => (row.side === "sale" ? <Badge tone="success">You sold</Badge> : <Badge>You bought</Badge>),
        }]
      : []),
    { header: "Without tax", right: true, cell: (row) => money(row.net_minor) },
    { header: "GST", right: true, cell: (row) => money(row.cgst_minor + row.sgst_minor + row.igst_minor) },
    { header: "With tax", right: true, cell: (row) => <span className="font-medium">{money(row.total_minor)}</span> },
    ...(links.invoice
      ? [{ header: "Invoice", cell: (row: Charge) => row.invoice && <LinkTo to="invoice" id={row.invoice}>Show invoice</LinkTo> }]
      : []),
  ];
  return (
    <Screen
      section={section}
      title="Statement"
      hint={
        both
          ? "Each charge for a subscription: what you paid, and what your resellers paid you."
          : me.tenant.kind === "platform"
            ? "Each charge for a subscription."
            : "Each charge for the subscriptions of your customers, as it left your wallet."
      }
    >
      <FilterBar>
        <SelectFilter filters={filters} name="month" label="Month" options={months} />
      </FilterBar>
      <DataTable
        list={list}
        label="Charges"
        columns={columns}
        empty={month ? `Nothing was charged in ${monthName(month)}.` : "Nothing was charged yet. Orders, renewals and changes of subscriptions appear here."}
      />
    </Screen>
  );
}
