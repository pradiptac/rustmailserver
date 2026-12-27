"use client";

import { Fragment } from "react";
import { StatusBadge, type Tone } from "../../components/ui";
import { number } from "../../lib/format";
import { Input } from "../../ui/input";
import { Progress } from "../../ui/progress";
import { TABLE } from "../mail/import-mailboxes";
import { rowErrors } from "./words";
import type { MailImport, MailImportMailbox, MailImportState } from "../../lib/api-types";

const STATES: Record<MailImportState, readonly [Tone, string]> = {
  checking: ["info", "Not started"],
  running: ["info", "Copying"],
  waiting_for_mx: ["warning", "Change the MX record"],
  finishing: ["info", "Last look"],
  ended: ["success", "Ended"],
  stopped: ["neutral", "Stopped"],
};
export const STATE_OPTIONS = Object.entries(STATES).map(([value, [, text]]) => [value, text] as const);

export function ImportBadge({ item }: { item: Pick<MailImport, "state" | "platform_stopped" | "switched_at"> }) {
  // What has ended is not paused.
  if (item.platform_stopped && item.state !== "ended" && item.state !== "stopped") return <StatusBadge value="paused" map={{ paused: ["neutral", "Paused"] }} />;
  // The MX record was seen after the badge was made: what is left is late mail.
  if (item.switched_at && (item.state === "running" || item.state === "waiting_for_mx")) {
    return <StatusBadge value="late" map={{ late: ["info", "Collecting late mail"] }} />;
  }
  return <StatusBadge value={item.state} map={STATES} />;
}

const MAILBOX: Record<MailImportMailbox["state"], readonly [Tone, string]> = {
  checking: ["info", "Signing in"],
  ready: ["success", "Ready"],
  running: ["info", "Copying"],
  ended: ["success", "Ended"],
  stopped: ["neutral", "Stopped"],
};
export const MailboxState = ({ state, needs, waits }: { state: MailImportMailbox["state"]; needs: boolean; waits: boolean }) =>
  needs ? <StatusBadge value="needs" map={{ needs: ["warning", "Needs you"] }} />
    : waits ? <StatusBadge value="waits" map={{ waits: ["neutral", "Trying again"] }} />
      : <StatusBadge value={state} map={MAILBOX} />;

/** An address or the name of a server, which breaks only behind a dot or an @. */
export const Name = ({ children }: { children: string }) => (
  <span className="break-words">
    {children.split(/(?<=[.@])/).map((part, index) => <Fragment key={index}>{index > 0 && <wbr />}{part}</Fragment>)}
  </span>
);

/** Of a whole import, or of one mailbox. */
export function Copied({ here, total, label }: { here: number; total: number; label: string }) {
  return (
    <span className="block min-w-28 tabular-nums">
      {number(here)} of {number(total)}
      <Progress className="mt-1.5 h-1.5" value={here} max={Math.max(total, 1)} aria-label={label} />
    </span>
  );
}

/** What is wrong in the rows of a file, which cannot be shown next to fields. */
export function FileErrors({ fields }: { fields: Record<string, string> }) {
  const cells = rowErrors(fields);
  if (cells.length === 0) return null;
  return (
    <div className="overflow-x-auto rounded-lg border" role="region" aria-label="Errors in the file" tabIndex={0}>
      <table className={TABLE}>
        <thead>
          <tr><th scope="col">Row</th><th scope="col">Column</th><th scope="col">What is wrong</th></tr>
        </thead>
        <tbody>
          {cells.map(({ row, column, text }) => (
            <tr key={`${row}.${column}`}>
              <td className="tabular-nums">{row}</td>
              {/* As the column is called in the file. */}
              <td className="font-mono text-[13px]">{column === "source_user" ? "user" : column}</td>
              <td>{text}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** A password of another provider: browsers must neither fill it in nor offer to keep it. */
export function OldPassword(props: { name: string; "aria-label"?: string; id?: string; required?: boolean; "aria-invalid"?: true; "aria-describedby"?: string }) {
  return <Input type="password" autoComplete="off" data-1p-ignore data-lpignore="true" spellCheck={false} maxLength={500} {...props} />;
}
