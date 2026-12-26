"use client";

import { DataTable } from "@resellermail/portal/components/table";
import { CopyButton, StatusBadge, type Tone } from "@resellermail/portal/components/ui";
import type { MailName, RecordState } from "@resellermail/portal/lib/api-types";
import { ago } from "@resellermail/portal/lib/format";
import { LinkTo } from "@resellermail/portal/lib/links";
import type { ComponentProps, ReactNode } from "react";

const STATES: Record<RecordState | "new" | "leaving", readonly [Tone, string]> = {
  missing: ["warning", "Missing"],
  incorrect: ["error", "Wrong"],
  propagating: ["info", "Spreading"],
  verified: ["success", "Right"],
  provider_failure: ["neutral", "Could not check"],
  new: ["neutral", "Not checked yet"],
  leaving: ["info", "To be deleted"],
};

const PROBLEMS: Record<string, string> = {
  in_the_way: "Somebody made another entry at this name. Delete it at Cloudflare, then the platform can write its own.",
  refused: "Cloudflare refused this entry. Look at the limits of your plan there.",
};

/** What to do, or what the platform is doing. */
function todo(entry: MailName, byHand: boolean) {
  if (entry.error) return PROBLEMS[entry.error] ?? "Cloudflare did not take this entry.";
  if (!entry.value) return byHand ? "Delete this entry: nobody needs it any more." : "The platform is removing it.";
  if (entry.state === "missing") return byHand ? "Make this entry." : "The platform writes it. It can take some minutes until it is visible.";
  if (entry.state === "incorrect") return byHand ? "Change this entry to the value shown here." : "The platform corrects it.";
  if (entry.state === "propagating") return "It is right, but not visible everywhere yet.";
  return null;
}

function Copyable({ value, label, byHand }: { value: string; label: string; byHand: boolean }) {
  return (
    <span className="flex items-center gap-1 max-sm:justify-end">
      <code className="min-w-0 font-mono text-sm wrap-anywhere sm:wrap-break-word">{value}</code>
      {byHand && <CopyButton value={value} label={label} />}
    </span>
  );
}

/** Entries of the platform in its own DNS zone. `byHand`: a person makes them, so the values can be copied. */
export function NameEntries({ rows, list, byHand, label, empty = "" }: {
  rows?: MailName[];
  list?: ComponentProps<typeof DataTable<MailName>>["list"];
  byHand: boolean;
  label: string;
  empty?: ReactNode;
}) {
  return (
    <DataTable
      list={list ?? { rows: rows ?? [], error: null, loading: false, more: null, loadingMore: false, reload: () => undefined }}
      label={label}
      empty={empty}
      columns={[
        { header: "Name", cell: (row) => <Copyable value={row.name} label={`name ${row.name}`} byHand={byHand} /> },
        { header: "Type", cell: (row) => row.type },
        { header: "Value", cell: (row) => (row.value ? <Copyable value={row.value} label={`value of ${row.name}`} byHand={byHand} /> : "–") },
        { header: "For", cell: (row) => (row.domain ? <LinkTo to="domain" id={row.domain}>{row.domain_name}</LinkTo> : "All mail servers (SPF)") },
        {
          header: "State",
          cell: (row) => {
            const hint = todo(row, byHand);
            return (
              <>
                <StatusBadge value={!row.value ? "leaving" : (row.state ?? "new")} map={STATES} />
                {hint && <span className="mt-1 block text-sm">{hint}</span>}
                {row.state === "incorrect" && row.found.length > 0 && (
                  <span className="block text-sm break-all">There now: {row.found.join(", ")}</span>
                )}
                {row.checked_at && <span className="block text-sm text-muted-foreground">Checked {ago(row.checked_at)}</span>}
              </>
            );
          },
        },
      ]}
    />
  );
}
