"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { DataTable } from "@resellermail/portal/components/table";
import { PageHeader, StatusBadge, type Tone } from "@resellermail/portal/components/ui";
import type { MailNodeFailure, MailNodeState } from "@resellermail/portal/lib/api-types";
import { ago, dateTime, number } from "@resellermail/portal/lib/format";
import { may } from "@resellermail/portal/lib/roles";
import { useList } from "@resellermail/portal/lib/use-api";
import Link from "next/link";

const STATE: Record<MailNodeState, readonly [Tone, string]> = {
  up: ["success", "Running"],
  down: ["error", "Down"],
  unknown: ["warning", "Not checked lately"],
};

const FAILURES: Partial<Record<MailNodeFailure, string>> = {
  unauthorized: "It did not accept our key.",
  forbidden: "Our key may not do this there.",
  busy: "It is overloaded.",
  unavailable: "It did not answer.",
};

export function MailNodes() {
  const queue = may(useMe(), "mail-queue:manage");
  const list = useList("/api/v1/mail-nodes", undefined, { refresh: () => 20_000 });
  return (
    <>
      <PageHeader title="Mail nodes" hint="The servers that keep the mailboxes. Each is checked once a minute, and is down after three failed checks in a row." />
      <DataTable
        list={list}
        label="Mail nodes"
        empty="There is no mail node yet. It is entered when the platform is installed."
        columns={[
          {
            header: "Node",
            cell: (row) => (
              <>
                {row.name}
                <span className="block font-normal break-all text-base-content/75">{row.hostname}</span>
              </>
            ),
          },
          {
            header: "State",
            cell: (row) => (
              <>
                <StatusBadge value={row.state} map={STATE} />
                {row.down_since && <span className="block text-sm">since {dateTime(row.down_since)}</span>}
              </>
            ),
          },
          {
            header: "Last check",
            cell: ({ last_check: check }) =>
              check ? (
                <>
                  {ago(check.checked_at)}
                  {!check.reachable && <span className="block text-sm">{(check.error && FAILURES[check.error]) ?? "It gave an unexpected answer."}</span>}
                </>
              ) : (
                "Never"
              ),
          },
          { header: "Answers in", right: true, cell: ({ last_check: check }) => (check?.response_ms == null ? "–" : `${number(check.response_ms)} ms`) },
          {
            header: "Waiting messages",
            right: true,
            cell: ({ id, last_check: check }) => {
              if (check?.queue_length == null) return "–";
              const count = number(check.queue_length);
              return queue ? <Link href={`/mail-queue?node=${id}`} className="link">{count}<span className="sr-only"> waiting messages, show them</span></Link> : count;
            },
          },
        ]}
      />
    </>
  );
}
