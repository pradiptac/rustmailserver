"use client";

import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SelectFilter } from "../../components/table";
import { Tabs } from "../../components/tabs";
import { Badge, PageHeader, StatusBadge } from "../../components/ui";
import { dateTime } from "../../lib/format";
import { LinkTo } from "../../lib/links";
import { may } from "../../lib/roles";
import { useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { known, options } from "../tenants/labels";
import { Blocklists } from "./blocklists";
import { KIND, mainSign, SEVERITY, STATE } from "./words";

/** Mailboxes that may be in the wrong hands. Customers never see this. */
export function Abuse() {
  const me = useMe();
  const platform = me.tenant.kind === "platform";
  return (
    <>
      <PageHeader title="Abuse" hint="Mailboxes that somebody else may be using, and complaints about mail. Customers do not see this page." />
      {platform && may(me, "mail-nodes:read") ? (
        <Tabs label="Abuse" tabs={[
          { id: "cases", label: "Cases", content: <Cases /> },
          { id: "blocklists", label: "Blocklists", content: <Blocklists /> },
        ]} />
      ) : (
        <Cases />
      )}
    </>
  );
}

function Cases() {
  const filters = useFilters();
  const state = filters.choice("state", known(STATE));
  const kind = filters.choice("kind", known(KIND));
  const severity = filters.choice("severity", known(SEVERITY));
  const list = useList("/api/v1/abuse-cases", { state, kind, severity }, { refresh: () => 60_000 });
  return (
    <>
      <FilterBar>
        <SelectFilter filters={filters} name="state" label="State" options={options(STATE)} />
        <SelectFilter filters={filters} name="kind" label="Kind" options={options(KIND)} />
        <SelectFilter filters={filters} name="severity" label="Severity" options={options(SEVERITY)} />
      </FilterBar>
      <DataTable
        list={list}
        label="Cases of abuse"
        empty={
          state || kind || severity
            ? "No case matches these filters."
            : "There is no case. If a mailbox sends unusually much, or many of its recipients are refused, a case appears here by itself."
        }
        columns={[
          {
            header: "About",
            cell: (row) => (
              <LinkTo to="abuseCase" id={row.id}>
                <span className="break-all">{row.mailbox?.address ?? `All mail of ${row.customer.name}`}</span>
              </LinkTo>
            ),
          },
          { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer.id}>{row.customer.name}</LinkTo> },
          { header: "What was noticed", cell: (row) => mainSign(row) },
          { header: "Severity", cell: (row) => <StatusBadge value={row.severity} map={SEVERITY} /> },
          {
            header: "State",
            cell: (row) => (
              <span className="inline-flex flex-wrap gap-1 max-sm:justify-end sm:flex-col">
                <StatusBadge value={row.state} map={STATE} />
                {row.platform_only && row.state === "blocked" && <Badge>Platform decides</Badge>}
              </span>
            ),
          },
          { header: "Opened", cell: (row) => <span className="whitespace-nowrap">{dateTime(row.opened_at)}</span> },
        ]}
      />
    </>
  );
}
