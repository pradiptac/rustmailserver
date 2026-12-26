"use client";

import { DataTable } from "../../components/table";
import { Badge } from "../../components/ui";
import type { BlocklistEntry } from "../../lib/api-types";
import { dateTime } from "../../lib/format";
import { useList } from "../../lib/use-api";

function State({ entry: { state, ended_at } }: { entry: BlocklistEntry }) {
  if (state === "listed") return ended_at ? <Badge>Was listed</Badge> : <Badge tone="error">Listed</Badge>;
  if (state === "clean") return <Badge tone={ended_at ? "neutral" : "success"}>{ended_at ? "Was not listed" : "Not listed"}</Badge>;
  return <Badge tone={ended_at ? "neutral" : "warning"}>{ended_at ? "Gave no answer" : "No answer"}</Badge>;
}

/** What other mail servers may think of ours. Only for the platform. */
export function Blocklists() {
  const list = useList("/api/v1/blocklists", undefined, { refresh: () => 60_000 });
  return (
    <>
      <p className="max-w-prose text-sm text-muted-foreground">
        Other providers ask these lists before they take mail. If a list has the address of a mail server, find the mailbox that sent the
        spam, block it, and then ask on the page of the list to be removed.
      </p>
      <DataTable
        list={list}
        label="Blocklists"
        empty="Nothing is known yet. The monitoring asks the lists by itself, as soon as a mail server has a public address and lists are set up."
        columns={[
          { header: "Address", cell: (row) => <span className="break-all">{row.address}</span> },
          { header: "Mail server", cell: (row) => row.node },
          { header: "List", cell: (row) => <span className="break-all">{row.list}</span> },
          {
            header: "Answer",
            cell: (row) => (
              <>
                <State entry={row} />
                {row.codes.length > 0 && <span className="mt-1 block text-sm break-all text-muted-foreground">Codes: {row.codes.join(", ")}</span>}
              </>
            ),
          },
          { header: "Since", cell: (row) => dateTime(row.since) },
          { header: "Until", cell: (row) => (row.ended_at ? dateTime(row.ended_at) : `now, asked ${dateTime(row.checked_at)}`) },
        ]}
      />
    </>
  );
}
