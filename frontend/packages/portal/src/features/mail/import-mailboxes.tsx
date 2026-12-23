"use client";

import { Download, FileUp } from "lucide-react";
import Link from "next/link";
import { useState } from "react";
import { SecretDialog } from "../../components/dialog";
import { ErrorAlert, SubmitButton, useSubmit } from "../../components/form";
import { Card, PageHeader } from "../../components/ui";
import { api, type Data } from "../../lib/api";
import { number } from "../../lib/format";
import { useLinks } from "../../lib/links";
import { ApiFailure, errorText } from "../../lib/session";
import { useApi, useAttempt } from "../../lib/use-api";

type Result = Data<"/api/v1/mailboxes/import", "post">;

const COLUMNS = [
  ["address", "The complete email address. Its domain must be ready here.", "asha@example.com"],
  ["name", "Name that receivers see. May be empty.", "Asha Sen"],
  ["password", "At least 12 characters. If empty, we make one and show it to you.", ""],
  ["quota_mb", "Size in megabytes. If empty, 1 GB.", "5120"],
  ["aliases", "Further names in the same domain, separated by spaces. May be empty.", "info orders"],
] as const;
const EXAMPLE = [
  COLUMNS.map(([name]) => name).join(","),
  COLUMNS.map(([, , value]) => value).join(","),
  "ravi@example.com,Ravi Das,,,",
  "",
].join("\n");

function save(name: string, content: string) {
  const address = URL.createObjectURL(new Blob([content], { type: "text/csv" }));
  const link = document.createElement("a");
  link.href = address;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(address), 60_000);
}

/** Creates many mailboxes from a file. All or nothing. */
export function ImportMailboxes() {
  const links = useLinks();
  const [result, setResult] = useState<Result | null>(null);
  const [saved, setSaved] = useState(false);
  const made = result?.mailboxes.filter((box) => box.password) ?? [];
  return (
    <>
      <PageHeader
        title="Import mailboxes"
        hint="Create up to 200 mailboxes at once from a table."
        back={links.mailboxes ? { href: links.mailboxes, label: "Mailboxes" } : undefined}
      />
      {result && <Progress result={result} again={() => { setResult(null); setSaved(false); }} />}
      {!result && (
        <>
          <Prepare />
          <Upload done={setResult} />
        </>
      )}
      {result && made.length > 0 && !saved && <Passwords boxes={made} close={() => setSaved(true)} />}
    </>
  );
}

function Prepare() {
  return (
    <Card title="1. Prepare the table">
      <div className="space-y-4">
        <p>
          Write one mailbox in each row, for example in Excel or Google Sheets. The first row has the names of the columns. Only the address
          is needed.
        </p>
        <dl className="grid gap-x-6 gap-y-2 sm:grid-cols-[auto_1fr]">
          {COLUMNS.map(([name, what]) => (
            <div key={name} className="contents">
              <dt className="font-mono text-sm sm:py-0.5">{name}</dt>
              <dd className="text-base-content/75 max-sm:mb-2">{what}</dd>
            </div>
          ))}
        </dl>
        <button type="button" className="btn btn-sm" onClick={() => save("mailboxes-example.csv", EXAMPLE)}>
          <Download className="size-4" aria-hidden />
          Download an example
        </button>
        <p className="text-sm text-base-content/75">Then save it as “CSV UTF-8 (comma delimited)”. Semicolons work as well.</p>
      </div>
    </Card>
  );
}

function Upload({ done }: { done: (result: Result) => void }) {
  const attempt = useAttempt();
  const [problems, setProblems] = useState<Record<string, string>>({});
  const { onSubmit, pending, message, fields } = useSubmit(async (data) => {
    setProblems({});
    const file = data.get("file");
    if (!(file instanceof File) || file.size === 0) throw new ApiFailure(0, "INVALID", "Choose a file first.");
    const csv = await file.text();
    // What a file in another encoding turns into.
    if (csv.includes("\uFFFD")) throw new ApiFailure(0, "INVALID", "This file is not in UTF-8. Save it as “CSV UTF-8” and try again.");
    try {
      done(await api("post", "/api/v1/mailboxes/import", { body: { csv }, idempotencyKey: attempt.keyFor(csv) }));
    } catch (error) {
      if (error instanceof ApiFailure) setProblems(error.fields);
      throw error;
    }
  });
  const cells = Object.entries(problems)
    .filter(([key]) => /^\d+\./.test(key))
    .map(([key, text]) => ({ row: parseInt(key, 10), column: key.slice(key.indexOf(".") + 1), text }))
    .sort((a, b) => a.row - b.row);
  return (
    <Card title="2. Import the file">
      <form onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message ?? fields.csv ?? (cells.length > 0 && "Nothing was imported. Correct these cells and choose the file again.")}</ErrorAlert>
        {cells.length > 0 && (
          <div className="overflow-x-auto rounded-box border border-base-300" role="region" aria-label="Errors in the file" tabIndex={0}>
            <table className="table">
              <thead>
                <tr><th scope="col">Row</th><th scope="col">Column</th><th scope="col">What is wrong</th></tr>
              </thead>
              <tbody>
                {cells.map(({ row, column, text }) => (
                  <tr key={`${row}.${column}`}>
                    <td className="tabular-nums">{row}</td>
                    <td className="font-mono">{column}</td>
                    <td>{text}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        <div className="space-y-1">
          <label htmlFor="import-file" className="block text-sm font-medium">CSV file</label>
          <input id="import-file" name="file" type="file" accept=".csv,text/csv" className="file-input w-full max-w-md" required aria-describedby="import-note" />
          <p id="import-note" className="text-sm text-base-content/75">If one row has an error, nothing is created.</p>
        </div>
        <SubmitButton pending={pending} small>
          <FileUp className="size-4" aria-hidden />
          Import mailboxes
        </SubmitButton>
      </form>
    </Card>
  );
}

function Passwords({ boxes, close }: { boxes: Result["mailboxes"]; close: () => void }) {
  const rows = boxes.map((box) => `${box.address},${box.password}`);
  return (
    <SecretDialog title="Passwords we made" close={close}>
      <p>Only now you can see them. Save the file, and delete it once everybody has a password.</p>
      <button type="button" className="btn btn-sm" onClick={() => save("mailbox-passwords.csv", `address,password\n${rows.join("\n")}\n`)}>
        <Download className="size-4" aria-hidden />
        Download as a file
      </button>
      <div className="max-h-64 overflow-auto rounded-box border border-base-300" role="region" aria-label="Passwords" tabIndex={0}>
        <table className="table table-sm">
          <thead><tr><th scope="col">Address</th><th scope="col">Password</th></tr></thead>
          <tbody>
            {boxes.map((box) => (
              <tr key={box.id}>
                <td className="break-all">{box.address}</td>
                <td className="font-mono text-sm">{box.password}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </SecretDialog>
  );
}

function Progress({ result, again }: { result: Result; again: () => void }) {
  const links = useLinks();
  const latest = useApi("/api/v1/mailboxes/imports/{id}", { path: { id: result.id } }, (data) => (data.done < data.total ? 1500 : null));
  const { done, total } = latest.data ?? result;
  return (
    <Card title={done < total ? "The mailboxes are being created" : "All mailboxes are ready"}>
      <div className="space-y-4">
        {latest.error ? <ErrorAlert>{errorText(latest.error)}</ErrorAlert> : null}
        <p role="status">{number(done)} of {number(total)} ready. {done < total && "This goes on even if you leave this page."}</p>
        <progress className="progress progress-primary w-full" value={done} max={total} aria-label="Ready mailboxes" />
        {result.mailboxes.length === 0 && (
          <p>This file was imported before, so nothing was created twice. Passwords are only shown the first time; set a new one where it is missing.</p>
        )}
        <div className="flex flex-wrap gap-2">
          {links.mailboxes && <Link href={`${links.mailboxes}?import=${result.id}`} className="btn btn-primary btn-sm">Show these mailboxes</Link>}
          <button type="button" className="btn btn-sm" onClick={again}>Import another file</button>
        </div>
      </div>
    </Card>
  );
}
