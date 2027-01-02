"use client";

import { ExportButton } from "../../components/export";
import { DataTable } from "../../components/table";
import { PageHeader } from "../../components/ui";
import type { Mailbox } from "../../lib/api-types";
import { bytes, date } from "../../lib/format";
import { LinkTo } from "../../lib/links";
import { today } from "../../lib/periods";
import { ApiFailure } from "../../lib/session";
import { useList } from "../../lib/use-api";
import { usePlanWord } from "../mail/parts";
import { useFilters } from "../../lib/use-filters";
import { Alert } from "../../ui/alert";
import { NativeSelect } from "../../ui/input";
import { Progress } from "../../ui/progress";
import { MailboxBadge } from "../mail/states";
import { isShared, type MailboxFilters } from "./filters";

function Table({ list, empty, unused }: {
  list: ReturnType<typeof useList<"/api/v1/mailboxes">>;
  empty: string;
  /** Only the list with `unused_since` knows the last sign-ins. */
  unused?: boolean;
}) {
  return (
    <DataTable<Mailbox>
      list={list}
      label="Mailboxes"
      empty={empty}
      columns={[
        { header: "Address", cell: (row) => <span className="block min-w-44 break-all"><LinkTo to={isShared(row) ? "sharedMailbox" : "mailbox"} id={row.id}>{row.address}</LinkTo></span> },
        unused === true && {
          header: "Last sign-in",
          cell: (row) => row.last_sign_in_at ? <span className="whitespace-nowrap">{date(row.last_sign_in_at)}</span> : <>Never</>,
        },
        { header: "Name", cell: (row) => <span className="block break-words">{row.display_name || "–"}</span> },
        {
          header: "Storage",
          cell: (row) => {
            if (typeof row.used_bytes !== "number") return <>{bytes(row.quota_bytes)}, not measured yet</>;
            const share = row.used_bytes / row.quota_bytes;
            return (
              <span className="block min-w-36 whitespace-nowrap tabular-nums">
                {bytes(row.used_bytes)} of {bytes(row.quota_bytes)} ({Math.floor(share * 100)} %)
                <Progress className="mt-1.5 h-1.5" tone={share >= 0.9 ? "error" : "default"} value={share} max={1} aria-label="Used storage" />
              </span>
            );
          },
        },
        // Two dates beside each other are too wide for tablets.
        !unused && { header: "Created", cell: (row) => <span className="whitespace-nowrap">{date(row.created_at)}</span> },
        { header: "Status", cell: (row) => <MailboxBadge box={row} /> },
      ]}
    />
  );
}

/** Mailboxes that soon receive nothing any more. */
export function NearlyFull() {
  const query: MailboxFilters = { nearly_full: true };
  const list = useList("/api/v1/mailboxes", query);
  return (
    <>
      <PageHeader title="Nearly full" hint="Mailboxes that use 80 % of their storage or more. A full mailbox receives nothing. Storage is measured at least once a day.">
        <ExportButton path="/api/v1/mailboxes/export" query={query} />
      </PageHeader>
      <Table list={list} empty="No mailbox is nearly full." />
      {list.rows.length > 0 && (
        <p className="max-w-prose text-sm text-muted-foreground">
          Open a mailbox and choose “Edit” to make it larger, or ask its owner to delete large emails and to empty the trash.
        </p>
      )}
    </>
  );
}

const TIMES = [["7", "For a week"], ["30", "For 30 days"], ["60", "For 60 days"], ["90", "For 90 days"], ["180", "For half a year"]] as const;
const DAY = 86_400_000;

/** Mailboxes that are paid for but nobody opens. */
export function UnusedMailboxes() {
  const word = usePlanWord();
  const filters = useFilters();
  const chosen = filters.choice("for", TIMES.map(([value]) => value)) ?? "30";
  const since = new Date(Date.parse(today()) - Number(chosen) * DAY).toISOString().slice(0, 10);
  // Members of a shared mailbox sign in as themselves, so nobody ever seems to open it.
  const query: MailboxFilters = { unused_since: since, kind: "person" };
  const list = useList("/api/v1/mailboxes", query);
  // The log began only when this version was installed.
  const tooEarly = list.error instanceof ApiFailure && Boolean(list.error.fields.unused_since);
  return (
    <>
      <PageHeader title="Unused mailboxes" hint={`Active mailboxes that nobody has opened for a while. Each counts in the ${word}.`}>
        {!tooEarly && <ExportButton path="/api/v1/mailboxes/export" query={query} />}
      </PageHeader>
      <div role="search">
        <NativeSelect aria-label="Unused for how long" look="sm" className="w-auto max-w-full sm:w-52" value={chosen} onChange={(event) => filters.set("for", event.target.value === "30" ? "" : event.target.value)}>
          {TIMES.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
        </NativeSelect>
      </div>
      {tooEarly ? (
        <Alert role="status" tone="info">
          <p className="font-medium">This is not known yet for such a long time.</p>
          <p>
            {(list.error as ApiFailure).fields.unused_since}{" "}
            {chosen === TIMES[0][0] ? "Come back in a few days." : "Choose a shorter time, or come back later."}
          </p>
        </Alert>
      ) : (
        <Table unused list={list} empty={`Every mailbox was opened since ${date(since)}.`} />
      )}
      {list.rows.length > 0 && (
        <p className="max-w-prose text-sm text-muted-foreground">
          “Never” means: not since we record sign-ins. Mail still arrives in these mailboxes. Before you delete one, ask who it belongs to: some only collect mail, for example for a machine.
        </p>
      )}
    </>
  );
}
