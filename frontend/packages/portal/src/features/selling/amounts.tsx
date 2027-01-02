"use client";

import { useState } from "react";
import { Field, text } from "../../components/form";
import type { Amount } from "../../lib/api-types";
import { bytes, number } from "../../lib/format";
import { plural, whole, wrong } from "../billing/parts";
import { inGigabytes } from "../mail/parts";

const GIB = 1024 ** 3;
export const mailboxes = (count: number) => plural(count, "mailbox", "mailboxes");
export const both = (amount: Amount) => `${mailboxes(amount.mailboxes)} and ${bytes(amount.storage_bytes)}`;
export const leftOf = (total: { mailboxes: number; storage_bytes: number; given: Amount }): Amount => ({
  mailboxes: Math.max(total.mailboxes - total.given.mailboxes, 0),
  storage_bytes: Math.max(total.storage_bytes - total.given.storage_bytes, 0),
});

/** What was typed. `before` stays exactly as it was if nobody changed the rounded figure. */
export function amountsIn(data: FormData, before?: Amount): Amount {
  const typed = text(data, "storage_gb").trim();
  const size = Number(typed);
  if (before && typed === inGigabytes(before.storage_bytes)) return { mailboxes: whole(data, "mailboxes"), storage_bytes: before.storage_bytes };
  if (!typed || !Number.isFinite(size) || size < 0) throw wrong("storage_bytes", "Enter a size in GB, such as 50.");
  return { mailboxes: whole(data, "mailboxes"), storage_bytes: Math.round(size * GIB) };
}

/** What is left while somebody types, or how much too much it is. */
function After({ most, count, size }: { most: Amount; count: string; size: string }) {
  const [boxes, room] = [most.mailboxes - Number(count || 0), most.storage_bytes - Number(size || 0) * GIB];
  if (!Number.isFinite(boxes) || !Number.isFinite(room)) return null;
  // Rounded figures must not look like too much.
  const over = [boxes < 0 && mailboxes(-boxes), room < -GIB / 100 && bytes(-room)].filter(Boolean);
  return over.length > 0 ? (
    <span className="text-destructive">That is {over.join(" and ")} more than there is.</span>
  ) : (
    <>Left then: {number(boxes)} {boxes === 1 ? "mailbox" : "mailboxes"} and {bytes(Math.max(room, 0))}.</>
  );
}

/** Mailboxes and storage to give. `most`: what there is to give, with what this one has already. */
export function AmountFields({ most, start, least, fields, optional }: {
  most?: Amount;
  start?: Amount;
  /** What is in use or given on, so nobody can get less. */
  least?: Amount;
  fields: Record<string, string>;
  optional?: boolean;
}) {
  const [count, setCount] = useState(start ? String(start.mailboxes) : "");
  const [size, setSize] = useState(start ? inGigabytes(start.storage_bytes) : "");
  const may = optional ? " (optional)" : "";
  const needs = least && (least.mailboxes > 0 || least.storage_bytes > 0) ? least : undefined;
  return (
    <div className="space-y-2">
      <div className="grid gap-4 sm:grid-cols-2">
        <Field
          label={`Mailboxes${may}`} name="mailboxes" type="number" min={0} max={10_000_000} step={1} inputMode="numeric" autoComplete="off"
          value={count} onChange={(event) => setCount(event.target.value)} error={fields.mailboxes} required={!optional || size !== ""}
          hint={needs && `At least ${number(needs.mailboxes)}.`}
        />
        <Field
          label={`Storage in GB${may}`} name="storage_gb" type="number" min={0} step="0.01" inputMode="decimal" autoComplete="off"
          value={size} onChange={(event) => setSize(event.target.value)} error={fields.storage ?? fields.storage_bytes} required={!optional || count !== ""}
          hint={needs && `At least ${bytes(needs.storage_bytes)}.`}
        />
      </div>
      {most && <p role="status" className="text-sm text-muted-foreground"><After most={most} count={count} size={size} /></p>}
    </div>
  );
}
