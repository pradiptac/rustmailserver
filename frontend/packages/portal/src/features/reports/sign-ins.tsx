"use client";

import { useState } from "react";
import { CountrySource, From } from "../../components/country";
import { Picker } from "../../components/picker";
import { DataTable } from "../../components/table";
import { Card, Facts, Loaded, PageHeader, StatusBadge } from "../../components/ui";
import { api } from "../../lib/api";
import { ago, country, date, dateTime, number } from "../../lib/format";
import { useApi } from "../../lib/use-api";
import { NativeSelect } from "../../ui/input";
import { WhatIsMissing } from "./known";
import type { MailboxSignIn } from "../../lib/api-types";
import type { MailboxFilters } from "./filters";
import { periodOf, RESULTS, WAYS } from "./words";

/** For the customer: choose a mailbox, then see who opened it. */
export function SignIns() {
  const [box, setBox] = useState<{ id: string; name: string } | null>(null);
  return (
    <>
      <PageHeader title="Sign-ins" hint="When and from where a mailbox was opened, and which attempts failed." />
      <div className="max-w-md">
        <Picker
          label="Mailbox"
          name="mailbox"
          hint="Looking at the sign-ins of a mailbox is recorded in the audit log."
          required={false}
          find={async (search) => {
            // A shared mailbox has none: its members sign in as themselves.
            const query: MailboxFilters = { search, limit: 50, kind: "person" };
            return (await api("get", "/api/v1/mailboxes", { query })).map((row) => ({ id: row.id, name: row.address, detail: row.display_name }));
          }}
          onChoose={setBox}
        />
      </div>
      {box && <SignInsOf key={box.id} mailbox={box.id} />}
    </>
  );
}

const PERIODS = [["1", "Last 24 hours"], ["7", "Last 7 days"], ["30", "Last 30 days"]] as const;

/** Reading them is recorded, so they are read once and not again by themselves. */
export function SignInsOf({ mailbox }: { mailbox: string }) {
  const [chosen, setChosen] = useState(() => ({ days: "7", ...periodOf("7", "", "") }));
  const found = useApi("/api/v1/mailboxes/{id}/sign-ins", { path: { id: mailbox }, query: { from: chosen.from, to: chosen.to } });
  return (
    <section className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-lg font-semibold tracking-tight">Sign-ins</h2>
        <NativeSelect aria-label="Time" look="sm" className="w-auto" value={chosen.days} onChange={(event) => setChosen({ days: event.target.value, ...periodOf(event.target.value, "", "") })}>
          {PERIODS.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
        </NativeSelect>
      </div>
      <Loaded from={found}>
        {(data) => data.since === null ? <WhatIsMissing known={data} what="Sign-ins" /> : (
          <>
            <Card title="Last sign-in" hint="Also if it was longer ago than the log is kept.">
              {data.last.length > 0 ? (
                <Facts items={data.last.map(({ way, at }) => [WAYS[way], `${dateTime(at)} (${ago(at)})`] as const)} />
              ) : (
                <p className="text-sm">Nobody has signed in since the log began.</p>
              )}
            </Card>
            {data.countries.length > 0 && (
              <Card title="Countries" hint="Where the mailbox was opened with the right password. Kept for a year after the last time.">
                <Facts items={data.countries.map((one) => [country(one.country), `${date(one.last_at)}, first on ${date(one.first_at)}`] as const)} />
              </Card>
            )}
            <CountrySource source={data.country_source} />
            <WhatIsMissing known={data} from={chosen.from} what="Sign-ins" />
            <DataTable<MailboxSignIn & { id: string }>
              list={{
                rows: data.sign_ins.map((row, index) => ({ ...row, id: String(index) })),
                error: null, loading: false, more: null, loadingMore: false, reload: found.reload,
              }}
              label="Sign-ins of the mailbox"
              empty="No sign-in is known for this time, and no attempt."
              columns={[
                { header: "Day", cell: (row) => <span className="xl:whitespace-nowrap">{date(row.day)}</span> },
                { header: "How", cell: (row) => <>{WAYS[row.way]}{row.app_password && <span className="block text-muted-foreground">with an app password</span>}</> },
                { header: "From the address", cell: (row) => <From address={row.address} code={row.country} /> },
                { header: "Result", cell: (row) => <StatusBadge value={row.result} map={RESULTS} /> },
                { header: "How often", right: true, cell: (row) => number(row.count) },
                { header: "Last time", cell: (row) => <span className="tabular-nums xl:whitespace-nowrap">{dateTime(row.last_at)}</span> },
              ]}
            />
            {data.sign_ins.length >= 500 && <p className="text-sm text-muted-foreground">Only the newest 500 lines are shown. Choose a shorter time to see others.</p>}
            {data.sign_ins.some((row) => row.result === "code_missing") && (
              <p className="max-w-prose text-sm text-muted-foreground">
                “Needs an app password”: two-step sign-in is on, and this mail program cannot ask for the code. The owner of the mailbox makes
                an app password on the page “Security of my mailbox” and enters it in the program.
              </p>
            )}
            {data.sign_ins.some((row) => row.result === "wrong_network") && (
              <p className="max-w-prose text-sm text-muted-foreground">
                “Right password, network not allowed”: your sign-in rules open mailboxes only from certain networks. If it was not the owner,
                somebody else knows the password: set a new one.
              </p>
            )}
          </>
        )}
      </Loaded>
    </section>
  );
}
