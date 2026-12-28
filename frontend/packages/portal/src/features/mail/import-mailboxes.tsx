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
import { Button, buttonLook } from "../../ui/button";
import { Input } from "../../ui/input";
import { Progress } from "../../ui/progress";

type Result = Data<"/api/v1/mailboxes/import", "post">;

const COLUMNS = [
  ["address", "The complete email address. Its domain must be ready here.", "asha@example.com"],
  ["name", "Name that receivers see. May be empty.", "Asha Sen"],
  ["invite", "Another email address of the person, such as a private one. A link goes there, and the person chooses the password. Best for most.", "asha@example.org"],
  ["password", "Only without “invite”. At least 12 characters. If both are empty, we make one and show it to you.", ""],
  ["quota_mb", "Size in megabytes. If empty, 1 GB.", "5120"],
  ["aliases", "Further names in the same domain, separated by spaces. May be empty.", "info orders"],
] as const;
const EXAMPLE = [
  COLUMNS.map(([name]) => name).join(","),
  COLUMNS.map(([, , value]) => value).join(","),
  "ravi@example.com,Ravi Das,,,,",
  "",
].join("\n");

/** A small file that is made here. */
export function save(name: string, content: string) {
  const address = URL.createObjectURL(new Blob([content], { type: "text/csv" }));
  const link = document.createElement("a");
  link.href = address;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(address), 60_000);
}

/** Small tables inside a card or a window. */
export const TABLE =
  "w-full text-sm [&_td]:border-t [&_td]:px-3 [&_td]:py-2 [&_th]:h-9 [&_th]:bg-muted/60 [&_th]:px-3 [&_th]:text-left [&_th]:font-medium [&_th]:text-muted-foreground";

/** Creates many mailboxes from a file. All or nothing. */
export function ImportMailboxes() {
  const links = useLinks();
  const [result, setResult] = useState<Result | null>(null);
  const [saved, setSaved] = useState(false);
  const made = result?.mailboxes.filter((box) => box.password) ?? [];
  return (
    <>
      <PageHeader
        title="Create many mailboxes"
        hint="Up to 200 new mailboxes at once, from a table. To copy mail from another provider, use “Bring old mail”."
        back={links.mailboxes ? { href: links.mailboxes, label: "Mailboxes" } : undefined}
      />
      {result && <Created result={result} again={() => { setResult(null); setSaved(false); }} />}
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
      <div className="space-y-4 text-sm">
        <p>
          Write one mailbox in each row, for example in Excel or Google Sheets. The first row has the names of the columns. Only the address
          is needed.
        </p>
        <dl className="grid gap-x-6 gap-y-2 sm:grid-cols-[auto_1fr]">
          {COLUMNS.map(([name, what]) => (
            <div key={name} className="contents">
              <dt className="font-mono text-[13px]">{name}</dt>
              <dd className="text-muted-foreground max-sm:mb-2">{what}</dd>
            </div>
          ))}
        </dl>
        <Button variant="outline" onClick={() => save("mailboxes-example.csv", EXAMPLE)}>
          <Download className="size-4" aria-hidden />
          Download an example
        </Button>
        <p className="text-sm text-muted-foreground">Then save it as “CSV UTF-8 (comma delimited)”. Semicolons work as well.</p>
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
    <Card title="2. Choose the file">
      <form method="post" onSubmit={onSubmit} className="space-y-4 text-sm">
        <ErrorAlert>{message ?? fields.csv ?? (cells.length > 0 && "Nothing was created. Correct these cells and choose the file again.")}</ErrorAlert>
        {cells.length > 0 && (
          <div className="overflow-x-auto rounded-lg border" role="region" aria-label="Errors in the file" tabIndex={0}>
            <table className={TABLE}>
              <thead>
                <tr><th scope="col">Row</th><th scope="col">Column</th><th scope="col">What is wrong</th></tr>
              </thead>
              <tbody>
                {cells.map(({ row, column, text }) => (
                  <tr key={`${row}.${column}`}>
                    <td className="tabular-nums">{row}</td>
                    <td className="font-mono text-[13px]">{column}</td>
                    <td>{text}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        <div className="space-y-1.5">
          <label htmlFor="import-file" className="block text-sm font-medium">CSV file</label>
          <Input id="import-file" name="file" type="file" accept=".csv,text/csv" className="max-w-md" required aria-describedby="import-note" />
          <p id="import-note" className="text-sm text-muted-foreground">If one row has an error, nothing is created.</p>
        </div>
        <SubmitButton pending={pending} small>
          <FileUp className="size-4" aria-hidden />
          Create mailboxes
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
      <Button variant="outline" onClick={() => save("mailbox-passwords.csv", `address,password\n${rows.join("\n")}\n`)}>
        <Download className="size-4" aria-hidden />
        Download as a file
      </Button>
      <div className="max-h-64 overflow-auto rounded-lg border" role="region" aria-label="Passwords" tabIndex={0}>
        <table className={TABLE}>
          <thead><tr><th scope="col">Address</th><th scope="col">Password</th></tr></thead>
          <tbody>
            {boxes.map((box) => (
              <tr key={box.id}>
                <td className="break-all">{box.address}</td>
                <td className="font-mono text-[13px]">{box.password}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </SecretDialog>
  );
}

function Created({ result, again }: { result: Result; again: () => void }) {
  const links = useLinks();
  const latest = useApi("/api/v1/mailboxes/imports/{id}", { path: { id: result.id } }, (data) => (data.done < data.total ? 1500 : null));
  const { done, total } = latest.data ?? result;
  const invited = result.mailboxes.filter((box) => box.invited).length;
  return (
    <Card title={done < total ? "The mailboxes are being created" : "All mailboxes are ready"}>
      <div className="space-y-4 text-sm">
        {latest.error ? <ErrorAlert>{errorText(latest.error)}</ErrorAlert> : null}
        <p role="status">{number(done)} of {number(total)} ready. {done < total && "This goes on even if you leave this page."}</p>
        <Progress value={done} max={total} aria-label="Ready mailboxes" />
        {invited > 0 && (
          <p>
            {number(invited)} {invited === 1 ? "invitation is" : "invitations are"} on the way. Under “Mailboxes”, choose “Only: Waiting for the
            owner” to see who has not chosen a password yet.
          </p>
        )}
        {result.mailboxes.length === 0 && (
          <p>This file was used before, so nothing was created twice. Passwords are only shown the first time; set a new one where it is missing.</p>
        )}
        <div className="flex flex-wrap gap-2">
          {links.mailboxes && <Link href={`${links.mailboxes}?import=${result.id}`} className={buttonLook()}>Show these mailboxes</Link>}
          <Button variant="outline" onClick={again}>Use another file</Button>
        </div>
      </div>
    </Card>
  );
}
