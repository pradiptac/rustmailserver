"use client";

import { Chart } from "../../components/chart";
import { Card } from "../../components/ui";
import { number } from "../../lib/format";
import { useList } from "../../lib/use-api";
import { everyDay } from "./words";

/** What other providers report about mail with this domain. Nothing is shown while there is no report. */
export function DmarcFigures({ domain }: { domain: string }) {
  const { rows } = useList("/api/v1/domains/{id}/dmarc", undefined, { path: { id: domain } });
  if (rows.length === 0) return null;
  const sum = (pick: (row: (typeof rows)[number]) => number) => rows.reduce((total, row) => total + pick(row), 0);
  const [ours, oursFailed, others, othersFailed] = [
    sum((row) => row.ours), sum((row) => row.ours_failed), sum((row) => row.others), sum((row) => row.others_failed),
  ];
  const days = everyDay(rows, 90);
  return (
    <Card title="Who sends with this domain">
      <div className="space-y-5 text-sm">
        <p className="max-w-prose text-muted-foreground">
          Large mail providers report how much mail with this domain as its sender reached them, and whether it was genuine. The figures are a
          hint: not everybody reports, and anybody can send a report.
        </p>
        <Chart
          title="Messages by origin"
          unit="as reported for each day"
          kind="bars"
          times={days.map(([day]) => day)}
          lines={[
            { name: "From our mail servers", values: days.map(([, row]) => row?.ours ?? null) },
            { name: "From elsewhere", values: days.map(([, row]) => row?.others ?? null) },
          ]}
          empty="No report came in the last 90 days."
        />
        <ul className="max-w-prose list-disc space-y-1 pl-5 marker:text-muted-foreground">
          <li>
            From our mail servers: {number(ours)}
            {oursFailed > 0 ? `, of them ${number(oursFailed)} failed the check. Look at the DNS records above.` : ", all of them genuine."}
          </li>
          <li>
            From elsewhere: {number(others)}
            {othersFailed > 0
              ? `, of them ${number(othersFailed)} failed the check. That is somebody who forges the domain, or a service that the owner uses, such as for newsletters, and that is missing in the DNS records.`
              : others > 0 ? ", all of them genuine: services that the owner uses." : "."}
          </li>
        </ul>
      </div>
    </Card>
  );
}
