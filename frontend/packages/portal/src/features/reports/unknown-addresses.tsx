"use client";

import { useState } from "react";
import { useMe } from "../../components/shell";
import { Card, Loaded } from "../../components/ui";
import type { MailArrives } from "../../lib/api-types";
import { dateTime, number } from "../../lib/format";
import { may } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { Button } from "../../ui/button";
import { nobodyWrote } from "../mail/arrives";
import { TABLE } from "../mail/import-mailboxes";
import { WhatIsMissing } from "./known";
import { periodOf } from "./words";

/** On the page of a domain: mail that was refused because nobody has the address. */
export function UnknownAddresses({ domain, arrives }: { domain: string; arrives?: MailArrives | null }) {
  const allowed = may(useMe(), "mail-log:read");
  const [period, setPeriod] = useState<ReturnType<typeof periodOf> | null>(null);
  const found = useApi("/api/v1/domains/{id}/unknown-recipients", period ? { path: { id: domain }, query: period } : null);
  if (!allowed) return null;
  return (
    <Card title="Refused: unknown addresses" hint="Mail of the last 7 days to addresses that nobody has here, such as spelling mistakes.">
      {!period ? (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-sm">
          <Button variant="outline" onClick={() => setPeriod(periodOf("7", "", ""))}>Show</Button>
          <p className="text-muted-foreground">Looking at them is recorded in the audit log.</p>
        </div>
      ) : (
        <Loaded from={found}>
          {(data) => (
            <div className="space-y-4 text-sm">
              <WhatIsMissing known={data} from={period.from} what="Attempts" />
              {data.addresses.length === 0 ? (
                // Before the first report, the sentence above says that nothing is known.
                data.since && <p className="max-w-prose">{nobodyWrote(arrives)}</p>
              ) : (
                <>
                  <div className="overflow-x-auto rounded-lg border" role="region" aria-label="Unknown addresses" tabIndex={0}>
                    <table className={TABLE}>
                      <thead>
                        <tr><th scope="col">Address</th><th scope="col">Attempts</th><th scope="col">Last time</th></tr>
                      </thead>
                      <tbody>
                        {data.addresses.map((row) => (
                          <tr key={row.address}>
                            <td className="break-all">{row.address}</td>
                            <td className="tabular-nums">{number(row.tries)}{row.servers > 1 && <span className="block text-muted-foreground">from {number(row.servers)} servers</span>}</td>
                            <td className="tabular-nums">{dateTime(row.last_at)}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                  <p className="max-w-prose text-muted-foreground">
                    The senders got an error. If a real person is meant, add the name as an alias of the right mailbox. Many different names
                    from one side are usually junk.
                  </p>
                </>
              )}
            </div>
          )}
        </Loaded>
      )}
    </Card>
  );
}
