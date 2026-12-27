"use client";

import { DataTable } from "@resellermail/portal/components/table";
import { StatusBadge } from "@resellermail/portal/components/ui";
import type { MailMove } from "@resellermail/portal/lib/api-types";
import { dateTime } from "@resellermail/portal/lib/format";
import { LinkTo } from "@resellermail/portal/lib/links";
import { useList } from "@resellermail/portal/lib/use-api";
import type { ComponentProps, ReactNode } from "react";
import { StartWorker, waitingFor } from "./parts";
import { MOVE_STATUS, pace } from "./states";

/** Moves, newest first. Read again by itself while something happens. */
export function useMoves(query: Parameters<typeof useList<"/api/v1/mail-moves">>[1]) {
  return useList("/api/v1/mail-moves", query, {
    refresh: (rows) => Math.max(5000, rows.reduce((soonest, move) => Math.min(soonest, pace(move) ?? soonest), 60_000)),
  });
}

export function MovesTable({ list, empty }: {
  list: Pick<ComponentProps<typeof DataTable<MailMove>>, "list">["list"];
  empty: ReactNode;
}) {
  const waiting = waitingFor(list.rows);
  return (
    <>
      {waiting > 0 && <StartWorker waiting={waiting} />}
      <DataTable
        list={list}
        label="Moves"
        empty={empty}
        columns={[
          {
            header: "Domain",
            cell: (row) => (
              <>
                <LinkTo to="mailMove" id={row.id}>{row.domain_name}</LinkTo>
                {row.second_domains.length > 0 && <span className="mt-1 block max-w-prose text-muted-foreground">with {row.second_domains.join(", ")}</span>}
              </>
            ),
          },
          { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
          { header: "From", cell: (row) => row.source.name },
          { header: "To", cell: (row) => row.target.name },
          {
            header: "Status",
            cell: (row) => (
              <>
                <StatusBadge value={row.status} map={MOVE_STATUS} />
                {row.waits_for_worker && <span className="mt-1 block text-muted-foreground">Waits for the move worker</span>}
                {row.failures > 0 && !row.waits_for_worker && <span className="mt-1 block text-muted-foreground">Tried again after a failure</span>}
              </>
            ),
          },
          { header: "Closed at", cell: (row) => <span className="whitespace-nowrap">{dateTime(row.closed_at ?? row.close_at)}</span> },
        ]}
      />
    </>
  );
}
