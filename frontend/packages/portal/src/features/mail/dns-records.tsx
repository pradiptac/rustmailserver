"use client";

import type { ReactNode } from "react";
import { Badge, type Tone } from "../../components/ui";
import type { DomainRecord, RecommendedRecord, RecordPurpose, RecordState } from "../../lib/api-types";
import { Disclosure } from "../../ui/disclosure";
import { CopyValue } from "./parts";

const PURPOSES: Record<RecordPurpose, readonly [title: string, why: string]> = {
  ownership: ["Proof of ownership", "Shows that the domain is yours."],
  mx: ["Receiving mail (MX)", "Names the server that gets the mail for this domain. Whoever changes it decides where new mail arrives."],
  spf: ["Allowed senders (SPF)", "Tells receivers which servers may send mail for this domain."],
  dkim: ["Signature (DKIM)", "Lets receivers check that mail really comes from this domain. There are two signatures, and both are needed."],
  dmarc: ["Protection against forgery (DMARC)", "Tells receivers what to do with forged mail."],
};
export const purposeTitle = (purpose: RecordPurpose) => PURPOSES[purpose][0];

const STATES: Record<RecordState, readonly [Tone, string]> = {
  missing: ["warning", "Not found yet"],
  incorrect: ["error", "Needs a change"],
  propagating: ["info", "Spreading"],
  verified: ["success", "Right"],
  provider_failure: ["neutral", "Could not check"],
};

/** What to do about a record, in one or two sentences. */
function advice(record: DomainRecord) {
  switch (record.state) {
    case "missing":
      return "Create this record where the DNS is managed. If you just did, wait a little: it can take from minutes to a day until it is visible everywhere.";
    case "propagating":
      return "The record is right. It is not visible everywhere yet; this passes by itself.";
    case "provider_failure":
      return "Create this record where the DNS is managed. We could not look it up yet, because DNS did not answer; we try again by ourselves.";
    case "incorrect":
      if (record.purpose === "mx") {
        return "Mail for this domain still goes elsewhere, or to two places. Delete the other MX records and keep only this one.";
      }
      if (record.purpose === "spf") {
        return record.suggestion
          ? "There is an SPF record already, and only one may exist. Change it to the value below: it keeps the other senders and adds ours."
          : "The SPF record that exists does not allow our server, and only one may exist. Replace it with this one. If other services send mail for this domain, ask your support how to keep them.";
      }
      return "There is a record with this name, but with another value. Replace it with this one, and copy it completely.";
    default:
      return null;
  }
}

/** The name as most websites for DNS want it: without the domain, and @ for the domain itself. */
const shortName = (name: string, domain: string) =>
  name === domain ? "@" : name.endsWith(`.${domain}`) ? name.slice(0, -domain.length - 1) : name;

function Values({ record, domain }: { record: DomainRecord; domain: string }) {
  const value = record.suggestion ?? record.value;
  // `10 mail.example.net`: websites have a field for each part.
  const [, priority, server] = (record.type === "MX" && /^(\d+) (\S+)$/.exec(value)) || [];
  const short = shortName(record.name, domain);
  return (
    <div className="grid gap-4 sm:grid-cols-[4rem_minmax(0,1fr)]">
      <div>
        <p className="text-muted-foreground">Type</p>
        <p className="mt-1.5 font-mono text-[13px] sm:py-2">{record.type}</p>
      </div>
      <CopyValue
        label="Name"
        value={short}
        hint={short === "@" ? `Stands for ${domain} itself. Some websites want this field empty.` : `Some websites want the full name: ${record.name}`}
      />
      <div className={`sm:col-start-2 ${priority ? "grid gap-4 sm:grid-cols-[minmax(0,1fr)_8rem]" : ""}`}>
        <CopyValue label={server ? "Mail server" : "Value"} value={server ?? value} />
        {priority && <CopyValue label="Priority" value={priority} />}
      </div>
    </div>
  );
}

/** One line of the card with the records, with what belongs to it below. */
function Row({ title, detail, state, open, children }: {
  title: string;
  /** Tells two with the same title apart. */
  detail?: ReactNode;
  state: ReactNode;
  open?: boolean;
  children: ReactNode;
}) {
  return (
    <Disclosure
      open={open}
      className="rounded-none border-x-0 border-b-0 text-sm first:border-t-0 [&>div]:space-y-4 [&>div]:border-0 [&>div]:px-5 [&>div]:pt-1 [&>div]:pb-5 [&>summary]:rounded-none [&>summary]:px-5 [&>summary]:py-3.5 [&>summary]:-outline-offset-2"
      title={
        <span className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
          <span className="min-w-0">
            <h3>{title}</h3>
            {detail && <span className="block font-mono text-xs font-normal break-all text-muted-foreground">{detail}</span>}
          </span>
          {state}
        </span>
      }
    >
      {children}
    </Disclosure>
  );
}

/** One record: what it is for, how it is, and what to publish. */
export function DnsRecord({ record, domain, wait }: {
  record: DomainRecord;
  domain: string;
  /** Old mail is still being copied: the MX record is not to be changed yet. */
  wait?: boolean;
}) {
  const later = Boolean(wait) && record.purpose === "mx";
  const [title, why] = PURPOSES[record.purpose];
  const [tone, label] = later ? (["info", "Not yet"] as const) : record.state ? STATES[record.state] : (["neutral", "Not checked yet"] as const);
  const todo = later ? "Leave the MX record as it is for now. When the old mail is here, change it to this one." : advice(record);
  const late = record.failing_since && record.state !== "provider_failure" && (
    <p className="text-muted-foreground">DNS does not answer at the moment, so this may be out of date.</p>
  );
  return (
    // Nothing is left to do about those that are right, so they only take a line.
    <Row title={title} detail={record.purpose === "dkim" && shortName(record.name, domain)} state={<Badge tone={tone}>{label}</Badge>} open={record.state !== "verified"}>
      <div className="max-w-prose space-y-1">
        <p className="text-muted-foreground">{why}</p>
        {todo && <p>{todo}</p>}
      </div>
      {record.state === "incorrect" && record.found.length > 0 && (
        <div>
          <p className="text-muted-foreground">What is there now</p>
          <ul className="mt-1 space-y-1">
            {record.found.map((value) => (
              <li key={value}><code className="font-mono text-[13px] break-all">{value}</code></li>
            ))}
          </ul>
        </div>
      )}
      <Values record={record} domain={domain} />
      {late}
    </Row>
  );
}

const SERVICES: Record<string, string> = {
  _imaps: "Reading mail (IMAP)",
  _pop3s: "Reading mail (POP3)",
  _submissions: "Sending mail",
  _submission: "Sending mail, second way",
};

/** Records that make life easier but that nothing depends on, so they stay closed. */
export function RecommendedRecords({ records, domain }: { records: RecommendedRecord[]; domain: string }) {
  if (records.length === 0) return null;
  const right = records.filter((record) => record.state === "verified").length;
  return (
    <Row
      title="Recommended: help for mail programs"
      state={<Badge tone={right === records.length ? "success" : "neutral"}>{right === records.length ? "Right" : "Optional"}</Badge>}
    >
      <p className="max-w-prose text-muted-foreground">
        With these records, some mail programs find our servers by themselves. Mail works just as well without them. Where a website asks for
        “Service” and “Protocol”, the name is divided at the dot.
      </p>
      {records.map((record) => {
        const [priority, weight, port, server] = record.value.split(" ");
        const [tone, label] = record.state && record.state !== "missing" ? STATES[record.state] : (["neutral", "Not set"] as const);
        return (
          <div key={record.name} className="space-y-3 border-t pt-4">
            <h4 className="flex flex-wrap items-center justify-between gap-2">
              <span className="font-medium">{SERVICES[record.name.split(".")[0] ?? ""] ?? record.name}</span>
              <Badge tone={tone}>{label}</Badge>
            </h4>
            <div className="grid gap-4 sm:grid-cols-2">
              <CopyValue label="Name" value={shortName(record.name, domain)} hint={`Type SRV. Some websites want the full name: ${record.name}`} />
              <CopyValue label="Target" value={server ?? record.value} hint={`Port ${port}, priority ${priority}, weight ${weight}`} />
            </div>
            {record.state === "incorrect" && (
              <p>
                There is now: <code className="font-mono text-[13px] break-all">{record.found.join(", ")}</code>
              </p>
            )}
          </div>
        );
      })}
    </Row>
  );
}
