"use client";

import { Download, X } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { Chart } from "../../components/chart";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, DateFilter, FilterBar } from "../../components/table";
import { Loaded, PageHeader, Screen } from "../../components/ui";
import { address } from "../../lib/api";
import type { TenantUsage, UsagePoint } from "../../lib/api-types";
import { bytes, date, number } from "../../lib/format";
import { LinkTo } from "../../lib/links";
import { messagesIn, periodsIn, rangeOf, type By, type Range } from "../../lib/periods";
import { download, errorText } from "../../lib/session";
import { useApi, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";

type Filters = ReturnType<typeof useFilters>;
const BY = ["day", "month"] as const;
const OF = ["resellers", "customers"] as const;

/** Like a filter, but one of the values always applies. */
function Choose({ label, value, options, choose }: {
  label: string;
  value: string;
  options: readonly (readonly [value: string, text: string])[];
  choose: (value: string) => void;
}) {
  const id = useId();
  return (
    <div>
      <label htmlFor={id} className="sr-only">{label}</label>
      <select id={id} className="select select-sm w-auto" value={value} onChange={(event) => choose(event.target.value)}>
        {options.map(([one, text]) => <option key={one} value={one}>{text}</option>)}
      </select>
    </div>
  );
}

function usePeriod(filters: Filters) {
  const by: By = filters.choice("by", BY) ?? "day";
  return { by, range: rangeOf(by, { from: filters.get("usage_from"), to: filters.get("usage_to") }) };
}

function PeriodFilters({ filters, by }: { filters: Filters; by: By }) {
  return (
    <>
      <Choose label="Figures for" value={by} options={[["day", "By day"], ["month", "By month"]]} choose={(value) => filters.set("by", value === "day" ? "" : value)} />
      <DateFilter filters={filters} name="usage_from" label="From" />
      <DateFilter filters={filters} name="usage_to" label="To" />
    </>
  );
}

function Messages({ usage, by }: { usage: readonly UsagePoint[]; by: By }) {
  const { sum, missing } = messagesIn(usage);
  if (sum === null) return <>Not counted</>;
  return (
    <>
      {number(sum)}
      {missing > 0 && (
        <span className="block text-sm font-normal text-base-content/75">
          {missing === 1 ? `1 ${by} was` : `${missing} ${by}s were`} not counted
        </span>
      )}
    </>
  );
}

const shownRange = ({ from, to }: Range) => `${date(from)} to ${date(to)}`;

/** Four figures of one tenant over time. */
function History({ usage, by, range }: { usage: readonly UsagePoint[]; by: By; range: Range }) {
  const times = periodsIn(by, range);
  const points = new Map(usage.map((point) => [point.period, point]));
  const values = (pick: (point: UsagePoint) => number | null | undefined) =>
    times.map((time) => {
      const point = points.get(time);
      return point ? (pick(point) ?? null) : null;
    });
  const each = by === "day" ? "for each day" : "at the end of each month";
  const empty = "Nothing was recorded in this time.";
  return (
    <div className="grid gap-8 md:grid-cols-2">
      <Chart title="Mailboxes" unit={each} times={times} lines={[{ values: values((point) => point.mailboxes) }]} empty={empty} />
      <Chart
        title="Storage"
        unit={each}
        binary
        format={bytes}
        times={times}
        lines={[
          { name: "Used", values: values((point) => point.storage_used_bytes) },
          { name: "Booked", values: values((point) => point.storage_booked_bytes) },
        ]}
        empty={empty}
      />
      <Chart
        title="Messages sent"
        unit={by === "day" ? "in each day, counted when it is over" : "in each month, without the running day"}
        kind="bars"
        times={times}
        lines={[{ values: values((point) => point.messages_sent) }]}
        empty="Nobody counted them in this time."
      />
      <Chart title="Domains" unit={each} times={times} lines={[{ values: values((point) => point.domains) }]} empty={empty} />
    </div>
  );
}

const nameOf = (row: TenantUsage) => row.name ?? "Direct customers of the platform";
/** The direct customers of the platform are a row without an ID. */
const keyOf = (row: TenantUsage) => row.id ?? "direct";

function ExportButton({ query }: { query: object }) {
  const notify = useNotice();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const get = async () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await download(address("/api/v1/usage/export", { query }));
      notify("The file with all rows was downloaded.");
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      setBusy(false);
    }
  };
  return (
    <span className="inline-flex flex-col items-end gap-1">
      <button type="button" className="btn btn-sm" aria-disabled={busy} onClick={() => void get()}>
        {busy ? <span className="loading loading-spinner loading-xs" aria-hidden /> : <Download className="size-4" aria-hidden />}
        Download as CSV
      </button>
      <span role="alert" className={error ? "max-w-64 text-right text-sm text-error" : "sr-only"}>{error}</span>
    </span>
  );
}

/** What resellers and customers used in the past, for whoever is above them. */
export function UsageReport() {
  const me = useMe();
  const filters = useFilters();
  const { by, range } = usePeriod(filters);
  const { kind } = me.tenant;
  const reseller = filters.get("reseller");
  const both = kind !== "reseller";
  const of = both ? (filters.choice("of", OF) ?? (reseller || kind !== "platform" ? "customers" : "resellers")) : "customers";
  const query = { from: range.from, to: range.to, by, of, reseller };
  const list = useList("/api/v1/usage", { ...query, limit: 50 });
  const [chosen, setChosen] = useState<string | null>(null);
  const shown = list.rows.find((row) => keyOf(row) === chosen);
  return (
    <>
      <PageHeader
        title="Usage"
        hint="Domains, mailboxes and storage are those of the last recorded day of the period. Messages are the sum of all its days, without today."
      >
        <ExportButton query={query} />
      </PageHeader>
      <FilterBar>
        {both && (
          <Choose
            label="Show"
            value={of}
            options={[["resellers", "Resellers"], ["customers", "Customers"]]}
            choose={(value) => {
              setChosen(null);
              filters.set("of", value);
            }}
          />
        )}
        <PeriodFilters filters={filters} by={by} />
        {reseller && (
          <button type="button" className="btn btn-sm" onClick={() => filters.set("reseller", "")}>
            Only {list.rows[0]?.reseller_name ?? (of === "resellers" ? list.rows[0]?.name : null) ?? "one reseller"}: show all
          </button>
        )}
      </FilterBar>
      {shown && <Chosen key={keyOf(shown)} row={shown} by={by} range={range} close={() => setChosen(null)} />}
      <DataTable
        list={{ ...list, rows: list.rows.map((row) => ({ ...row, id: keyOf(row) })) }}
        label="Usage"
        empty={of === "resellers" ? "There is no reseller yet." : "There is no customer yet."}
        columns={[
          {
            header: of === "resellers" ? "Reseller" : "Customer",
            cell: (row) => (row.name ? <LinkTo to={of === "resellers" ? "reseller" : "customer"} id={row.id}>{row.name}</LinkTo> : nameOf(row)),
          },
          of === "customers" && both && { header: "Reseller", cell: (row) => row.reseller_name ?? "Direct" },
          { header: "Domains", right: true, cell: ({ usage }) => last(usage, (point) => number(point.domains)) },
          { header: "Mailboxes", right: true, cell: ({ usage }) => last(usage, (point) => number(point.mailboxes)) },
          { header: "Storage used", right: true, cell: ({ usage }) => last(usage, (point) => bytes(point.storage_used_bytes)) },
          { header: "Storage booked", right: true, cell: ({ usage }) => last(usage, (point) => bytes(point.storage_booked_bytes)) },
          { header: "Messages sent", right: true, cell: ({ usage }) => <Messages usage={usage} by={by} /> },
          {
            header: "History",
            actions: true,
            cell: (row) => (
              <button type="button" className="btn btn-sm whitespace-nowrap" onClick={() => setChosen(row.id)}>
                Show history<span className="sr-only"> of {nameOf({ ...row, name: row.name ?? null })}</span>
              </button>
            ),
          },
        ]}
      />
    </>
  );
}

const last = (usage: readonly UsagePoint[], show: (point: UsagePoint) => string) => {
  const point = usage.at(-1);
  return point ? show(point) : "–";
};

function Chosen({ row, by, range, close }: { row: TenantUsage; by: By; range: Range; close: () => void }) {
  const title = useRef<HTMLHeadingElement>(null);
  // It appears above the button that opened it.
  useEffect(() => {
    title.current?.focus();
    title.current?.scrollIntoView({ block: "center" });
  }, []);
  return (
    <section className="space-y-5 rounded-box border border-base-300 bg-base-100 p-5 sm:p-6">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 ref={title} tabIndex={-1} className="text-lg font-semibold break-words">{nameOf(row)}</h2>
          <p className="text-sm text-base-content/75">{shownRange(range)}</p>
        </div>
        <button type="button" className="btn btn-square btn-ghost btn-sm" aria-label={`Close the history of ${nameOf(row)}`} onClick={close}>
          <X className="size-4" aria-hidden />
        </button>
      </div>
      <History usage={row.usage} by={by} range={range} />
    </section>
  );
}

/** The past of one customer or reseller, as a part of its page. */
export function UsageOf({ kind, id }: { kind: "customer" | "reseller"; id: string }) {
  const filters = useFilters();
  const { by, range } = usePeriod(filters);
  const query = { ...range, by };
  const customer = useApi("/api/v1/customers/{id}/usage", kind === "customer" ? { path: { id }, query } : null);
  const reseller = useApi("/api/v1/usage", kind === "reseller" ? { query: { ...query, of: "resellers", reseller: id } } : null);
  const from = kind === "customer" ? customer : { ...reseller, data: reseller.data?.[0] };
  return (
    <Screen title="Usage" section>
      <p className="max-w-prose text-base-content/75">
        {kind === "reseller" && "The sum of its own customers, without those of resellers below it. "}
        {shownRange(range)}, by the calendar of India.
      </p>
      <FilterBar><PeriodFilters filters={filters} by={by} /></FilterBar>
      <Loaded from={from}>
        {({ usage }) => (
          <div className="rounded-box border border-base-300 bg-base-100 p-5 sm:p-6"><History usage={usage} by={by} range={range} /></div>
        )}
      </Loaded>
    </Screen>
  );
}
