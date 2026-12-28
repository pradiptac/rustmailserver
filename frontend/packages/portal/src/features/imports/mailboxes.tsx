"use client";

import { Download } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { text } from "../../components/form";
import { LoadError, Loading } from "../../components/ui";
import type { Mailbox } from "../../lib/api-types";
import { number } from "../../lib/format";
import { ApiFailure } from "../../lib/session";
import { useList } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { CheckboxInput, Input } from "../../ui/input";
import { save } from "../mail/import-mailboxes";
import { Choice } from "../mail/parts";
import { FileErrors, OldPassword } from "./parts";
import { rowErrors, tableFor } from "./words";

/** The most that the API takes at once. */
const MOST = 200;

/** Mailboxes that can take old mail: of this domain, and not in this import yet. */
function useMailboxes(domain: string, without: readonly string[]) {
  const list = useList("/api/v1/mailboxes", { domain, limit: MOST });
  const rows = list.rows
    .filter((box) => (box.status === "active" || box.status === "provisioning") && !without.includes(box.id))
    .sort((a, b) => a.address.localeCompare(b.address));
  return { ...list, rows };
}

const invalid = (message: string) => new ApiFailure(0, "INVALID", message);

/** What was typed or chosen, as the API wants it. `rows` are the IDs in the order in which they are sent. */
export async function readMailboxes(data: FormData, microsoft: boolean) {
  if (text(data, "way") === "file") {
    const file = data.get("file");
    if (!(file instanceof File) || file.name === "") throw invalid("Choose a file first.");
    if (file.size === 0) throw invalid("This file is empty. Choose the table that you filled in.");
    const csv = await file.text();
    // What a file in another encoding turns into.
    if (csv.includes("\uFFFD")) throw invalid("This file is not in UTF-8. Save it as “CSV UTF-8” and try again.");
    return { rows: [], body: { csv } };
  }
  const rows = data
    .getAll("box")
    .filter((id) => typeof id === "string")
    .filter((id) => (microsoft ? data.has(`take-${id}`) : text(data, `password-${id}`) !== ""));
  if (rows.length === 0) throw invalid(microsoft ? "Choose at least one mailbox." : "Enter the old password of at least one mailbox.");
  return {
    rows,
    body: {
      mailboxes: rows.map((id) => ({
        address: text(data, `address-${id}`),
        source_user: text(data, `user-${id}`).trim() || undefined,
        password: microsoft ? undefined : text(data, `password-${id}`),
      })),
    },
  };
}

/**
 * The part of a form that says which old mailboxes come along: typed here, or as a file.
 * `sent` are the rows of the last attempt, to which the numbers in `fields` belong.
 */
export function MailboxFields({ domain, domainName, microsoft, without = [], sent, fields, first }: {
  domain: string;
  domainName: string;
  /** No passwords: the connection to Microsoft opens the old mailboxes. */
  microsoft: boolean;
  /** IDs of mailboxes that are left out. */
  without?: readonly string[];
  sent: readonly string[];
  fields: Record<string, string>;
  /** The first fields of a window: they take the focus, which went to a button while they were loading. */
  first?: boolean;
}) {
  const boxes = useMailboxes(domain, without);
  const [file, setFile] = useState(false);
  const here = useRef<HTMLDivElement>(null);
  const ready = !boxes.loading;
  useEffect(() => {
    // On a phone the keyboard would cover the window.
    if (first && ready && window.matchMedia("(pointer: fine)").matches) here.current?.querySelector<HTMLInputElement>("input:not([type=hidden])")?.focus();
  }, [first, ready]);
  if (boxes.loading) return <Loading />;
  if (boxes.error && boxes.rows.length === 0) return <LoadError error={boxes.error} retry={boxes.reload} />;
  if (boxes.rows.length === 0) {
    return (
      <Alert tone="info">
        {without.length > 0
          ? `Every mailbox of ${domainName} is in this import already.`
          : `There is no mailbox in ${domainName} yet. Create the mailboxes first: old mail needs a place to go.`}
      </Alert>
    );
  }
  return (
    <div ref={here} className="space-y-4">
      <fieldset className="grid gap-2 sm:grid-cols-2">
        <legend className="sr-only">How to enter the mailboxes</legend>
        <Choice name="way" value="here" label="Enter them here" hint="Good for a few mailboxes." checked={!file} onChange={() => setFile(false)} />
        <Choice name="way" value="file" label="With a table" hint={`A CSV file with up to ${MOST} mailboxes.`} checked={file} onChange={() => setFile(true)} />
      </fieldset>
      {fields.mailboxes && <p className="text-sm text-destructive">{fields.mailboxes}</p>}
      {file ? (
        <AsFile boxes={boxes.rows} domainName={domainName} microsoft={microsoft} fields={sent.length === 0 ? fields : {}} />
      ) : (
        <Typed boxes={boxes.rows} more={boxes.more !== null} microsoft={microsoft} sent={sent} fields={fields} />
      )}
    </div>
  );
}

function Typed({ boxes, more, microsoft, sent, fields }: {
  boxes: Mailbox[];
  more: boolean;
  microsoft: boolean;
  sent: readonly string[];
  fields: Record<string, string>;
}) {
  const errors = sent.length === 0 ? [] : rowErrors(fields);
  const errorOf = (id: string, ...columns: string[]) =>
    columns.map((column) => errors.find((one) => sent[one.row - 1] === id && one.column === column)).find(Boolean);
  return (
    <div className="space-y-3">
      <p className="max-w-prose text-sm text-muted-foreground">
        {microsoft
          ? "Take the tick away from mailboxes whose old mail should not come along."
          : "Fill in the old password of each mailbox whose mail should come along. The others are left out."}
        {" "}The address at the old provider is usually the same.
      </p>
      {more && <Alert tone="info">Only the first {number(boxes.length)} mailboxes are shown. Use a table for the others.</Alert>}
      <ul className="@container divide-y rounded-lg border">
        {boxes.map((box) => (
          <li key={box.id} className={`grid gap-x-4 gap-y-2.5 px-3.5 py-3 text-sm @2xl:items-start ${microsoft ? "@2xl:grid-cols-2" : "@2xl:grid-cols-3"}`}>
            <input type="hidden" name="box" value={box.id} />
            <input type="hidden" name={`address-${box.id}`} value={box.address} />
            {microsoft ? (
              <label className="flex min-w-0 items-start gap-3 font-medium @2xl:pt-7">
                <CheckboxInput name={`take-${box.id}`} defaultChecked className="mt-px" />
                <span className="min-w-0 break-all">{box.address}</span>
              </label>
            ) : (
              <span className="min-w-0 font-medium break-all @2xl:pt-7">{box.address}</span>
            )}
            <Cell id={`user-${box.id}`} label="Address at the old provider" of={box.address} error={errorOf(box.id, "source_user", "address")}>
              {(props) => <Input {...props} defaultValue={box.address} autoCapitalize="none" autoComplete="off" spellCheck={false} maxLength={320} />}
            </Cell>
            {!microsoft && (
              <Cell id={`password-${box.id}`} label="Old password" of={box.address} error={errorOf(box.id, "password")}>
                {(props) => <OldPassword {...props} />}
              </Cell>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}

/** One field of a row. Its label names the row too, because many look the same. */
function Cell({ id, label, of, error, children }: {
  id: string;
  label: string;
  of: string;
  error?: { row: number; column: string; text: string };
  children: (props: { id: string; name: string; "aria-invalid": true | undefined; "aria-describedby": string | undefined }) => ReactNode;
}) {
  return (
    <div data-about={error && `${error.row}.${error.column}`} className="min-w-0 space-y-1">
      <label htmlFor={id} className="block text-muted-foreground">{label}<span className="sr-only"> of {of}</span></label>
      {children({ id, name: id, "aria-invalid": error ? true : undefined, "aria-describedby": error ? `${id}-note` : undefined })}
      {error && <p id={`${id}-note`} className="text-destructive">{error.text}</p>}
    </div>
  );
}

function AsFile({ boxes, domainName, microsoft, fields }: { boxes: Mailbox[]; domainName: string; microsoft: boolean; fields: Record<string, string> }) {
  return (
    <div className="space-y-4 text-sm">
      <ol className="max-w-prose list-decimal space-y-2 pl-5">
        <li>
          Download the table. It has the addresses of {domainName} already.
          <span className="mt-2 block">
            <Button variant="outline" size="sm" onClick={() => save(`old-mail-${domainName}.csv`, tableFor(boxes.map((box) => box.address), microsoft))}>
              <Download aria-hidden />
              Download the table
            </Button>
          </span>
        </li>
        <li>
          Open it, for example in Excel.{!microsoft && " Write the old passwords into the column “password”."} Where the old address was
          another one, change the column “user”. Remove the rows that should not come along.
        </li>
        <li>Save it as “CSV UTF-8 (comma delimited)” and choose it here.</li>
      </ol>
      <FileErrors fields={fields} />
      {fields.csv && <p className="text-destructive">{fields.csv}</p>}
      <div className="space-y-1.5">
        <label htmlFor="old-mail-file" className="block font-medium">CSV file</label>
        <Input id="old-mail-file" name="file" type="file" accept=".csv,text/csv" className="max-w-md" required aria-describedby="old-mail-note" />
        <p id="old-mail-note" className="text-muted-foreground">
          If one row has an error, nothing is taken over.{!microsoft && " Delete the file from your computer afterwards, because of the passwords."}
        </p>
      </div>
    </div>
  );
}
