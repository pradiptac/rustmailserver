"use client";

import { Badge, type Tone } from "../../components/ui";
import type { DomainRecord, RecommendedRecord, RecordPurpose, RecordState } from "../../lib/api-types";
import { CopyValue } from "./parts";

const PURPOSES: Record<RecordPurpose, readonly [title: string, why: string]> = {
  ownership: ["Proof of ownership", "Shows that the domain is yours."],
  mx: ["Receiving mail (MX)", "Tells other mail servers where to deliver mail for this domain."],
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
    <div className="grid gap-4 sm:grid-cols-2">
      <div>
        <p className="text-sm text-base-content/75">Type</p>
        <p className="mt-2 font-mono text-sm">{record.type}</p>
      </div>
      <CopyValue
        label="Name"
        value={short}
        hint={short === "@" ? `Stands for ${domain} itself. Some websites want this field empty.` : `Some websites want the full name: ${record.name}`}
      />
      <div className="sm:col-span-2">
        <CopyValue label={server ? "Mail server" : "Value"} value={server ?? value} />
      </div>
      {priority && <CopyValue label="Priority" value={priority} />}
    </div>
  );
}

/** One record: what it is for, how it is, and what to publish. */
export function DnsRecord({ record, domain }: { record: DomainRecord; domain: string }) {
  const [title, why] = PURPOSES[record.purpose];
  const [tone, label] = record.state ? STATES[record.state] : (["neutral", "Not checked yet"] as const);
  const todo = advice(record);
  const head = (
    <span className="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-2">
      <span className="font-medium">{title}</span>
      <Badge tone={tone}>{label}</Badge>
    </span>
  );
  const late = record.failing_since && record.state !== "provider_failure" && (
    <p className="text-sm text-base-content/75">DNS does not answer at the moment, so this may be out of date.</p>
  );
  // Nothing is left to do about these, so they only take a line.
  if (record.state === "verified") {
    return (
      <details className="collapse-arrow collapse rounded-box border border-base-300">
        <summary className="collapse-title flex min-h-0 py-3">{head}</summary>
        <div className="collapse-content space-y-4">
          <p className="text-base-content/75">{why}</p>
          <Values record={record} domain={domain} />
          {late}
        </div>
      </details>
    );
  }
  return (
    <div className="space-y-4 rounded-box border border-base-300 p-4">
      <h3 className="flex">{head}</h3>
      <p className="text-base-content/75">{why}</p>
      {todo && <p>{todo}</p>}
      {record.state === "incorrect" && record.found.length > 0 && (
        <div>
          <p className="text-sm text-base-content/75">What is there now</p>
          <ul className="mt-1 space-y-1">
            {record.found.map((value) => (
              <li key={value}><code className="font-mono text-sm break-all">{value}</code></li>
            ))}
          </ul>
        </div>
      )}
      <Values record={record} domain={domain} />
      {late}
    </div>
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
    <details className="collapse-arrow collapse rounded-box border border-base-300">
      <summary className="collapse-title flex min-h-0 py-3">
        <span className="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-2">
          <span className="font-medium">Recommended: help for mail programs</span>
          <Badge tone={right === records.length ? "success" : "neutral"}>{right === records.length ? "Right" : "Optional"}</Badge>
        </span>
      </summary>
      <div className="collapse-content space-y-5">
        <p className="text-base-content/75">
          With these records, some mail programs find our servers by themselves. Mail works just as well without them. Where a website asks for
          “Service” and “Protocol”, the name is divided at the dot.
        </p>
        {records.map((record) => {
          const [priority, weight, port, server] = record.value.split(" ");
          const [tone, label] = record.state && record.state !== "missing" ? STATES[record.state] : (["neutral", "Not set"] as const);
          return (
            <div key={record.name} className="space-y-4 border-t border-base-300 pt-4">
              <h3 className="flex flex-wrap items-center justify-between gap-2">
                <span className="font-medium">{SERVICES[record.name.split(".")[0] ?? ""] ?? record.name}</span>
                <Badge tone={tone}>{label}</Badge>
              </h3>
              <div className="grid gap-4 sm:grid-cols-2">
                <CopyValue label="Name" value={shortName(record.name, domain)} hint={`Type SRV. Some websites want the full name: ${record.name}`} />
                <CopyValue label="Target" value={server ?? record.value} hint={`Port ${port}, priority ${priority}, weight ${weight}`} />
              </div>
              {record.state === "incorrect" && (
                <p className="text-sm">
                  There is now: <code className="font-mono break-all">{record.found.join(", ")}</code>
                </p>
              )}
            </div>
          );
        })}
      </div>
    </details>
  );
}
