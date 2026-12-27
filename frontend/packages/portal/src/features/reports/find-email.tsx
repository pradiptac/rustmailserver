"use client";

import { Search } from "lucide-react";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { Dialog, DialogActions } from "../../components/dialog";
import { Checkbox, ErrorAlert, Field, optional, Select, text } from "../../components/form";
import { DataTable } from "../../components/table";
import { Facts, Loading, PageHeader, StatusBadge } from "../../components/ui";
import { bytes, dateTime } from "../../lib/format";
import { ApiFailure, errorText } from "../../lib/session";
import { useList } from "../../lib/use-api";
import { Button } from "../../ui/button";
import { Spinner } from "../../ui/spinner";
import { WhatIsMissing } from "./known";
import type { MailLogMessage as LogMessage } from "../../lib/api-types";
import { DIRECTIONS, outcome, periodOf } from "./words";

export function FindEmail() {
  return (
    <>
      <PageHeader title="Find an email" hint="Was it sent, did it arrive, and if not, why? You see addresses and times, never subjects or contents." />
      <MailLog />
    </>
  );
}

type Asked = { address?: string; other?: string; direction?: LogMessage["direction"]; problems?: boolean; from?: string; to?: string };
const isDirection = (value: string): value is LogMessage["direction"] => value in DIRECTIONS;

/**
 * Searches the log of the mail server. Only after "Search", because each search is
 * recorded; and not in the address of the page, which browsers keep and send again.
 */
export function MailLog({ addresses }: {
  /** Only these: on the page of a mailbox, and for everybody who is not of the customer. */
  addresses?: readonly string[];
}) {
  const [asked, setAsked] = useState<Asked | null>(null);
  const [days, setDays] = useState("7");
  const list = useList("/api/v1/mail-log", asked);
  const form = useRef<HTMLFormElement>(null);
  const failure = asked ? list.error : null;
  const fields = failure instanceof ApiFailure ? failure.fields : {};
  useEffect(() => {
    if (failure) form.current?.querySelector<HTMLElement>("[aria-invalid=true]")?.focus();
  }, [failure]);
  const search = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (list.loading) return;
    const data = new FormData(event.currentTarget);
    const direction = text(data, "direction");
    setAsked({
      address: optional(data, "address"),
      other: optional(data, "other"),
      direction: isDirection(direction) ? direction : undefined,
      problems: data.has("problems") || undefined,
      // The end is a moment, so that "Show more" goes on in the same time.
      ...periodOf(text(data, "period"), text(data, "from"), text(data, "to")),
    });
  };
  const periods = [["1", "Last 24 hours"], ["7", "Last 7 days"], ["30", "Last 30 days"], ["days", "Choose the days"]] as const;
  return (
    <div className="space-y-5">
      <form method="post" ref={form} onSubmit={search} role="search" aria-label="Find an email" className="space-y-4 rounded-xl border bg-card p-5">
        <div className="grid gap-4 sm:grid-cols-2">
          {!addresses ? (
            <Field label="Address in your company (optional)" name="address" type="email" placeholder="asha@example.com" hint="A mailbox, an alias, a list or a forwarding address." error={fields.address} autoComplete="off" />
          ) : addresses.length > 1 ? (
            <Select label="Address" name="address" error={fields.address}>
              {addresses.map((one) => <option key={one} value={one}>{one}</option>)}
            </Select>
          ) : (
            <>
              <input type="hidden" name="address" value={addresses[0] ?? ""} />
              <div className="text-sm">
                <p className="mb-1.5 font-medium">Address</p>
                <p className="break-all sm:pt-1.5">{addresses[0]}</p>
                {fields.address && <p className="text-destructive">{fields.address}</p>}
              </div>
            </>
          )}
          <Field label="Address of the other side (optional)" name="other" placeholder="ravi@ or example.org" hint="A part is enough." error={fields.other} minLength={3} maxLength={254} autoCapitalize="none" autoComplete="off" spellCheck={false} />
          <Select label="Time" name="period" value={days} error={fields.from ?? fields.to} onChange={(event) => setDays(event.target.value)}>
            {periods.map(([value, label]) => <option key={value} value={value}>{label}{value === "30" && !addresses && " (needs an address)"}</option>)}
          </Select>
          <Select label="Which emails" name="direction">
            <option value="">All</option>
            {Object.entries(DIRECTIONS).map(([value, label]) => <option key={value} value={value}>{label}{value === "passed_on" && " by a list or forwarding address"}</option>)}
          </Select>
          {days === "days" && (
            <>
              <Field label="From" name="from" type="date" required />
              <Field label="To" name="to" type="date" required />
            </>
          )}
        </div>
        <Checkbox name="problems" label="Only delayed and undelivered ones" />
        <ErrorAlert>{failure && Object.keys(fields).length === 0 ? errorText(failure) : null}</ErrorAlert>
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <Button type="submit" aria-disabled={list.loading}>
            {list.loading ? <Spinner /> : <Search aria-hidden />}
            Search
          </Button>
          <p className="text-sm text-muted-foreground">Each search is recorded in the audit log: who searched, in which mailbox, for which days.</p>
        </div>
      </form>
      {asked && list.loading && <Loading />}
      {asked && !list.loading && !failure && <Found list={list} from={asked.from} />}
    </div>
  );
}

function Found({ list, from }: { list: ReturnType<typeof useList<"/api/v1/mail-log">>; from?: string }) {
  const [shown, setShown] = useState<LogMessage | null>(null);
  return (
    <section className="space-y-4">
      <h2 className="text-lg font-semibold tracking-tight">Result</h2>
      {list.whole && <WhatIsMissing known={list.whole} from={from} what="Mail" />}
      {list.whole?.since !== null && <DataTable<LogMessage>
        list={list}
        label="Emails that were found"
        empty="No email was found. Check the spelling of the addresses, or choose a longer time. Perhaps it was refused, see below."
        columns={[
          { header: "Time", cell: (row) => <span className="tabular-nums sm:whitespace-nowrap">{dateTime(row.at)}</span> },
          {
            header: "Email",
            cell: (row) => (
              <span className="block font-normal break-all sm:min-w-52">
                {/* An email between two mailboxes of the company is here twice. */}
                <span className="block font-medium">{DIRECTIONS[row.direction]}</span>
                <span className="block"><span className="text-muted-foreground">From</span> {row.from ?? "the mail server (automatic notice)"}</span>
                <span className="block"><span className="text-muted-foreground">To</span> {row.to}</span>
                {row.list && <span className="block"><span className="text-muted-foreground">By</span> {row.list}</span>}
              </span>
            ),
          },
          { header: "What happened", cell: (row) => <Outcome message={row} /> },
          {
            header: "Details",
            actions: true,
            cell: (row) => (
              <Button variant="ghost" size="sm" onClick={() => setShown(row)}>
                Details<span className="sr-only"> of the email to {row.to}, {dateTime(row.at)}</span>
              </Button>
            ),
          },
        ]}
      />}
      {list.whole?.since !== null && (
        <p className="max-w-prose text-sm text-muted-foreground">
          An email that our server refused at once is not listed here, for example one to a list that only takes email of your own
          people. The sender got an error message with the reason: ask for it. Refused email to an address that nobody has is on the
          page of the domain, under “Refused: unknown addresses”.
        </p>
      )}
      {shown && <Message message={shown} close={() => setShown(null)} />}
    </section>
  );
}

function Outcome({ message }: { message: LogMessage }) {
  const { tone, word, text } = outcome(message);
  return (
    <span className="block space-y-1 sm:min-w-52">
      <StatusBadge value="state" map={{ state: [tone, word] }} />
      <span className="block">{text}</span>
    </span>
  );
}

function Message({ message, close }: { message: LogMessage; close: () => void }) {
  return (
    <Dialog title="Details of the email" close={close}>
      <Outcome message={message} />
      <Facts items={[
        ["From", message.from ?? "The mail server, as an automatic notice"],
        ["To", message.to],
        Boolean(message.list) && ["List or forwarding address", message.list],
        ["Kind", `${DIRECTIONS[message.direction]}${message.automatic ? ", by a forwarding rule of the mailbox" : ""}`],
        ["Our mail server took it", dateTime(message.at)],
        ["Last news", dateTime(message.changed_at)],
        Boolean(message.next_try) && ["Next try", dateTime(message.next_try ?? "")],
        typeof message.size === "number" && ["Size", bytes(message.size)],
      ]} />
      {message.answer && (
        <div>
          <p className="text-muted-foreground">Answer of the other server, word for word</p>
          {/* From a stranger: only ever a text. */}
          <p className="mt-1.5 rounded-lg border bg-muted/60 px-3 py-2 font-mono text-[13px] break-all whitespace-pre-wrap">
            {message.answer.code} {message.answer.text}
          </p>
        </div>
      )}
      <DialogActions><Button variant="outline" onClick={close}>Close</Button></DialogActions>
    </Dialog>
  );
}
