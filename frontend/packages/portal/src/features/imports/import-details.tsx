"use client";

import { CircleAlert, CircleStop, Clock, CopyCheck, Download, Flag, Play, RefreshCw, Server, UserPlus } from "lucide-react";
import Link from "next/link";
import { useState, type ReactNode } from "react";
import { FormDialog } from "../../components/dialog";
import { ErrorAlert, Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable } from "../../components/table";
import { Card, DetailHeader, DetailPage, Facts, Figures, Screen, Stat } from "../../components/ui";
import { api } from "../../lib/api";
import { bytes, date, dateTime, number } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { errorText } from "../../lib/session";
import { useApi, useList } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button, buttonLook } from "../../ui/button";
import { Progress } from "../../ui/progress";
import { Spinner } from "../../ui/spinner";
import { Steps } from "../../ui/steps";
import { useIsCustomer } from "../mail/parts";
import { MailboxFields, readMailboxes } from "./mailboxes";
import { MicrosoftCommands, MicrosoftConnection } from "./microsoft";
import { Copied, ImportBadge, MailboxState, Name } from "./parts";
import type { MailImportDetail, MailImportFailure, MailImportMailbox } from "../../lib/api-types";
import { ChangeServer } from "./server";
import { canChangeServer, mailFound, nextOf, passwordEnds, problemOfBox, progressOf, STEPS, tooLarge } from "./words";

type Open = "start" | "server" | "finish" | "stop" | "add" | { correct: MailImportMailbox } | { remove: MailImportMailbox } | null;

/** One import: what comes next, how far it is, and what each mailbox needs. */
export function ImportDetails({ id }: { id: string }) {
  const links = useLinks();
  const item = useApi("/api/v1/imports/{id}", { path: { id } }, (data) =>
    data.ended_at ? null : data.mailboxes.some(trying) ? 2500 : data.state === "checking" ? 30_000 : 10_000);
  return (
    <DetailPage kind="Import" back={links.imports ? { href: links.imports, label: "Bring old mail" } : undefined} from={item}>
      {(data) => (
        <>
          <Details item={data} reload={item.reload} />
          {item.error ? <ErrorAlert>{errorText(item.error)}</ErrorAlert> : null}
        </>
      )}
    </DetailPage>
  );
}

function Details({ item, reload }: { item: MailImportDetail; reload: () => Promise<void> }) {
  const own = useIsCustomer();
  const links = useLinks();
  const notify = useNotice();
  const manage = may(useMe(), "mailboxes:manage");
  const [open, setOpen] = useState<Open>(null);
  const close = () => setOpen(null);
  const { counts, state } = item;
  const over = state === "ended" || state === "stopped";
  const started = Boolean(item.started_at);
  const next = nextOf(item, item.mailboxes);
  const wrong = manage && canChangeServer(item);
  const providers = useApi("/api/v1/import-providers", wrong ? {} : null);
  const provider = providers.data?.find((one) => one.id === item.provider);
  const server = { host: item.host, corrects: wrong && Boolean(provider && (provider.enter_server || provider.servers.length > 1)) };
  const large = item.mailboxes.filter(tooLarge);
  const microsoft = item.provider === "microsoft";
  const domain = links.domain?.(item.domain);
  const { act, busy, error } = useAction(reload);
  const path = { id: item.id };
  const start = () => act("start", async () => {
    await api("post", "/api/v1/imports/{id}/start", { path, body: { mailboxes: "ready" } });
    notify("The import has started. It goes on even if you leave this page.");
  });
  const check = () => act("check", () => api("post", "/api/v1/imports/{id}/check", { path }));
  const needPeople = item.mailboxes.some((box) => needsYou(box, server));

  return (
    <>
      <DetailHeader
        name={`Old mail for ${item.domain_name}`}
        hint={<>From {item.host}{!own && <>, for <LinkTo to="customer" id={item.customer}>{item.customer_name}</LinkTo></>}</>}
        status={<ImportBadge item={item} />}
        back={links.imports ? { href: links.imports, label: "Bring old mail" } : undefined}
      >
        {manage && !over && (
          <>
            <Button variant="outline" onClick={() => setOpen("add")}><UserPlus aria-hidden />Add mailboxes</Button>
            {started && state !== "finishing" && <Button variant="outline" onClick={() => setOpen("finish")}><Flag aria-hidden />Finish now</Button>}
            <Button variant="destructive" onClick={() => setOpen("stop")}><CircleStop aria-hidden />Stop</Button>
          </>
        )}
      </DetailHeader>

      {state !== "stopped" && <Steps label="Steps of the import" names={STEPS} current={next.step} />}

      {item.platform_stopped && !over && (
        <Alert role="status" tone="warning">All imports are paused by the operator at the moment. This one goes on by itself afterwards.</Alert>
      )}
      <Alert
        role="status"
        tone={next.tone}
        action={
          manage && state === "checking" && counts.ready > 0 && !item.mailboxes.some(trying) ? (
            <Button aria-disabled={busy !== null} onClick={() => (large.length > 0 ? setOpen("start") : void start())}>
              {busy === "start" ? <Spinner /> : <Play aria-hidden />}
              {counts.ready === counts.mailboxes - counts.stopped ? "Start the import" : `Start with ${number(counts.ready)}`}
            </Button>
          ) : next.action === "domain" && domain ? (
            <Link href={domain} className={buttonLook()}>Show the MX record</Link>
          ) : undefined
        }
      >
        <p className="font-medium">{next.title}</p>
        <p className="max-w-prose">{next.text}</p>
        {!own && state === "checking" && counts.ready > 0 && <p className="max-w-prose">When you start, the administrators of the customer get an email about it.</p>}
      </Alert>
      <ErrorAlert>{error}</ErrorAlert>

      {started ? <Progressed item={item} /> : counts.found_messages > 0 && (
        <p className="text-sm">Found so far: {mailFound(counts.found_messages, counts.found_bytes)}. Imported mail counts as storage.</p>
      )}

      {microsoft && !over && needPeople && (
        <Card title="Connection to Microsoft">
          <div className="text-sm"><MicrosoftConnection customer={own ? undefined : item.customer} /></div>
        </Card>
      )}

      <Screen
        title="Mailboxes"
        section
        actions={manage && !over && (
          <>
            {server.corrects && <Button variant="outline" onClick={() => setOpen("server")}><Server aria-hidden />Change the server</Button>}
            {counts.problems > 0 && !item.mailboxes.some(trying) && (
              <Button variant="outline" aria-disabled={busy !== null} onClick={() => void check()}>
                {busy === "check" ? <Spinner /> : <RefreshCw aria-hidden />}
                Check again
              </Button>
            )}
          </>
        )}
      >
        <Mailboxes item={item} server={server} manage={manage && !over} open={setOpen} />
      </Screen>

      {microsoft && !over && <MicrosoftCommands tenant={item.microsoft_tenant} customer={own ? undefined : item.customer} item={item.id} />}
      {counts.failed_messages > 0 && <Failures item={item} />}

      <Card title="About this import">
        <Facts items={[
          ["Server", `${item.host}, port ${item.port}, ${item.protocol === "imap" ? "IMAP" : "POP3"}`],
          ["Mail of the last 7 days", item.recent_mail === "now" ? "Comes at once" : "Comes when the MX record points here"],
          ["Junk folder", item.include_junk ? "Comes along" : "Stays there"],
          ["Trash", item.include_trash ? "Comes along" : "Stays there"],
          item.protocol === "pop3" && ["Old mail counts as", item.pop3_read ? "Read" : "Unread"],
          ["Created", dateTime(item.created_at)],
          Boolean(item.started_at) && ["Started", dateTime(item.started_at ?? "")],
          Boolean(item.switched_at) && ["New mail arrives here since", dateTime(item.switched_at ?? "")],
          !over && Boolean(item.ends_at) && ["Ends by itself", date(item.ends_at ?? "")],
          Boolean(item.ended_at) && ["Ended", dateTime(item.ended_at ?? "")],
        ]} />
      </Card>

      {open === "server" && provider && <ChangeServer item={item} provider={provider} close={close} done={reload} />}
      {open === "start" && (
        <FormDialog title="Start although there is not enough room?" submit="Start anyway" close={close} action={start}>
          <p>The old mail does not fit into {large.length === 1 ? "this new mailbox" : "these new mailboxes"}:</p>
          <ul className="list-disc space-y-1 pl-5">
            {large.map((box) => <li key={box.id}><Name>{box.address}</Name>{box.found_bytes ? `, ${bytes(box.found_bytes)} found` : ""}</li>)}
          </ul>
          <p>
            We copy until the mailbox is almost full, and then wait until you make it larger. It is better to make it larger first: new mail
            needs room as well.
          </p>
        </FormDialog>
      )}
      {open === "add" && <Add item={item} close={close} done={reload} />}
      {open === "finish" && (
        <FormDialog title="Finish this import now?" submit="Finish import" close={close} action={async () => {
          await api("post", "/api/v1/imports/{id}/finish", { path });
          await reload();
        }}>
          <p>
            We look into the old mailboxes one last time and also bring the mail of the last days. Then the import ends and the old passwords
            are deleted.
          </p>
          {!item.switched_at && <p>New mail still goes to your old provider. What arrives there after the last look does not come along any more.</p>}
        </FormDialog>
      )}
      {open === "stop" && (
        <FormDialog title="Stop this import?" submit="Stop import" danger close={close} action={async () => {
          await api("post", "/api/v1/imports/{id}/stop", { path });
          notify("The import was stopped.");
          await reload();
        }}>
          <p>It ends at once and cannot go on. What was copied stays, and the old mailboxes stay as they are. The old passwords are deleted.</p>
          <p>You can start a new import later. Within 30 days it knows what came already. After that, use the same address at the old provider and the same way (IMAP or POP3), or messages can come twice.</p>
        </FormDialog>
      )}
      {open !== null && typeof open === "object" && "correct" in open && <Correct item={item} box={open.correct} close={close} done={reload} />}
      {open !== null && typeof open === "object" && "remove" in open && (
        <FormDialog title={`Stop the import of ${open.remove.address}?`} submit="Stop this mailbox" danger close={close} action={async () => {
          await api("delete", "/api/v1/imports/{id}/mailboxes/{mailbox}", { path: { id: item.id, mailbox: open.remove.id } });
          await reload();
        }}>
          <p>What was copied stays. The old password is deleted. The other mailboxes go on.</p>
        </FormDialog>
      )}
    </>
  );
}

/** A button that does something at once, one at a time. */
function useAction(reload: () => Promise<void>) {
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const act = async (name: string, what: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(name);
    setError(null);
    try {
      await what();
      await reload();
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      setBusy(null);
    }
  };
  return { act, busy, error };
}

function Progressed({ item }: { item: MailImportDetail }) {
  const { counts } = item;
  const progress = progressOf(counts);
  return (
    <div className="space-y-4">
      {progress && (
        <div className="space-y-2 text-sm">
          <p className="flex flex-wrap items-baseline justify-between gap-x-4">
            <span><span className="text-xl font-semibold tracking-tight tabular-nums">{number(progress.here)}</span> of {number(progress.total)} messages are here</span>
            <span className="text-muted-foreground">{bytes(counts.copied_bytes)} copied, {bytes(counts.found_bytes)} found</span>
          </p>
          <Progress value={progress.here} max={Math.max(progress.total, 1)} aria-label="Messages that are here" />
        </div>
      )}
      <Figures>
        <Stat label="Copied" icon={Download} value={number(counts.copied_messages)} detail="messages" />
        <Stat label="Here already" icon={CopyCheck} value={number(counts.known_messages)} detail="not copied again" />
        <Stat label="Waiting" icon={Clock} value={number(counts.held_messages)} detail={item.ended_at ? "did not come any more" : item.switched_at ? "come with the next look" : "until the MX record points here"} />
        <Stat label="Not copied" icon={CircleAlert} value={number(counts.failed_messages)} detail={counts.failed_messages > 0 ? "listed below" : "messages"} />
      </Figures>
    </div>
  );
}

const steady = <T,>(rows: T[], reload: () => unknown = () => undefined) => ({ rows, error: null, loading: false, more: null, loadingMore: false, reload });

/** Its sign-in is being tried at the moment. */
const trying = (box: MailImportMailbox) => box.state === "checking" && !box.problem;

/** Somebody has to do something before this one can go on. */
const needsYou = (box: MailImportMailbox, server: OldServer) =>
  box.state !== "stopped" && box.state !== "ended" && problemOfBox(box, server)?.who === "person";

type OldServer = Parameters<typeof problemOfBox>[1];

function Mailboxes({ item, server, manage, open }: { item: MailImportDetail; server: OldServer; manage: boolean; open: (what: Open) => void }) {
  const microsoft = item.provider === "microsoft";
  return (
    <DataTable<MailImportMailbox>
      list={steady(item.mailboxes)}
      label="Mailboxes of the import"
      empty="There is no mailbox in this import."
      columns={[
        {
          header: "Mailbox",
          cell: (box) => (
            <>
              <span className="block"><LinkTo to="mailbox" id={box.problem === "mailbox_deleted" ? null : box.mailbox}><Name>{box.address}</Name></LinkTo></span>
              {box.source_user !== box.address && <span className="block font-normal text-muted-foreground">from <Name>{box.source_user}</Name></span>}
            </>
          ),
        },
        { header: "Progress", cell: (box) => <Situation box={box} server={server} switched={Boolean(item.switched_at)} /> },
        { header: "Status", cell: (box) => <MailboxState state={box.state} needs={needsYou(box, server)} waits={box.state === "checking" && Boolean(box.problem)} /> },
        manage && {
          header: "Actions",
          actions: true,
          cell: (box) => {
            const how = problemOfBox(box, server)?.how;
            return box.state !== "ended" && box.state !== "stopped" && (
              <span className="flex flex-wrap justify-end gap-1.5">
                {how === "server" && (
                  <Button size="sm" onClick={() => open("server")}>Change server<span className="sr-only"> of {box.address}</span></Button>
                )}
                {!microsoft && (
                  <Button size="sm" variant={how === "password" ? "default" : "ghost"} onClick={() => open({ correct: box })}>
                    {how === "password" ? "Enter again" : "Change"}
                    <span className="sr-only"> the old password of {box.address}</span>
                  </Button>
                )}
                <Button size="sm" variant="ghost" onClick={() => open({ remove: box })}>Stop<span className="sr-only"> {box.address}</span></Button>
              </span>
            );
          },
        },
      ]}
    />
  );
}

/** What is known about one mailbox, and what helps if something is in the way. */
function Situation({ box, server, switched }: { box: MailImportMailbox; server: OldServer; switched: boolean }) {
  const problem = problemOfBox(box, server);
  const progress = progressOf(box);
  const ends = passwordEnds(box);
  const lines: ReactNode[] = [];
  if (trying(box)) lines.push("We are signing in to the old mailbox.");
  else if (progress && box.state === "ready") lines.push(`${mailFound(progress.total, box.found_bytes ?? 0)} found`);
  else if (progress && (progress.here > 0 || !problem)) lines.push(<Copied here={progress.here} total={progress.total} label={`Copied messages of ${box.address}`} />);
  if (tooLarge(box)) lines.push(<span className="text-warning-foreground">This does not fit. Make the new mailbox larger.</span>);
  if (box.held_messages > 0 && box.state === "running") lines.push(`${number(box.held_messages)} ${switched ? "newer ones come with the next look" : "of the last days wait for the MX record"}`);
  return (
    <span className="block max-w-md space-y-1">
      {lines.map((line, index) => <span key={index} className="block">{line}</span>)}
      {problem && (
        <span className="block">
          <span className="font-medium">{problem.what}</span> {problem.help}
          {box.problem === "certificate" && box.certificate_names.length > 0 && <> It is made for {box.certificate_names.join(", ")}.</>}
        </span>
      )}
      {box.unread_folders.length > 0 && (
        <span className="block">
          Not read: {box.unread_folders.slice(0, 20).map((path) => path.join(" / ")).join(", ")}
          {box.unread_folders.length > 20 && ` and ${number(box.unread_folders.length - 20)} more`}.
        </span>
      )}
      {ends && (
        <span className="block">
          <span className="font-medium">We delete the old password on {date(ends)}.</span> Enter it again, so the import can go on after that day.
        </span>
      )}
      {lines.length === 0 && !problem && !ends && "–"}
    </span>
  );
}

function Correct({ item, box, close, done }: { item: MailImportDetail; box: MailImportMailbox; close: () => void; done: () => Promise<void> }) {
  const problem = problemOfBox(box, { host: item.host, corrects: false });
  return (
    <FormDialog title={`Old mailbox of ${box.address}`} submit="Save and check" close={close} action={async (data) => {
      const user = text(data, "source_user").trim();
      await api("patch", "/api/v1/imports/{id}/mailboxes/{mailbox}", {
        path: { id: item.id, mailbox: box.id },
        body: { source_user: user === box.source_user ? undefined : user, password: text(data, "password") || undefined },
      });
      await done();
    }}>
      {(fields) => (
        <>
          {problem && <p>{problem.what} {problem.help}</p>}
          <Field label="Address at the old provider" name="source_user" defaultValue={box.source_user} error={fields.source_user} autoCapitalize="none" autoComplete="off" spellCheck={false} maxLength={320} required />
          <Field
            label={box.has_password ? "Old password (optional)" : "Old password"}
            name="password"
            type="password"
            autoComplete="off"
            hint={box.has_password ? "Leave it empty to keep the one you entered." : undefined}
            error={fields.password}
            maxLength={500}
            required={!box.has_password}
          />
        </>
      )}
    </FormDialog>
  );
}

function Add({ item, close, done }: { item: MailImportDetail; close: () => void; done: () => Promise<void> }) {
  const microsoft = item.provider === "microsoft";
  const [sent, setSent] = useState<readonly string[]>([]);
  return (
    <FormDialog title="Add mailboxes" submit="Check the sign-ins" close={close} action={async (data) => {
      const { rows, body } = await readMailboxes(data, microsoft);
      setSent(rows);
      await api("post", "/api/v1/imports/{id}/mailboxes", { path: { id: item.id }, body });
      await done();
    }}>
      {(fields) => (
        <>
          <p>{item.started_at ? "They join as soon as their sign-in works." : "Nothing is copied before you start the import."}</p>
          <MailboxFields
            first
            domain={item.domain}
            domainName={item.domain_name}
            microsoft={microsoft}
            without={item.mailboxes.filter((box) => box.state !== "stopped").map((box) => box.mailbox)}
            sent={sent}
            fields={fields}
          />
        </>
      )}
    </FormDialog>
  );
}

const KINDS: Record<MailImportFailure["kind"], string> = {
  too_big: "Larger than our mail server accepts",
  refused: "One of the two servers refuses it",
  unreadable: "The old server does not hand it out",
};

/** Without subjects: only the owner of the mailbox should read those. */
function Failures({ item }: { item: MailImportDetail }) {
  const list = useList("/api/v1/imports/{id}/failures", {}, { path: { id: item.id } });
  return (
    <Screen title="Messages that did not come along" section>
      <p className="max-w-prose text-sm text-muted-foreground">
        They are still in the old mailbox. Folder and date help their owner to find them there, for example to save an attachment. We do not show
        subjects to anybody else.
      </p>
      <DataTable<MailImportFailure>
        list={list}
        label="Messages that did not come along"
        empty="There is none."
        columns={[
          { header: "Mailbox", cell: (row) => row.address },
          { header: "Folder", cell: (row) => <span className="break-words">{row.folder.join(" / ")}</span> },
          { header: "Date", cell: (row) => (row.date ? dateTime(row.date) : "Not known") },
          { header: "Size", right: true, cell: (row) => bytes(row.bytes) },
          { header: "Why", cell: (row) => `${KINDS[row.kind]}${row.kind === "unreadable" && !item.ended_at ? ". We try again in each round" : ""}` },
        ]}
      />
    </Screen>
  );
}
