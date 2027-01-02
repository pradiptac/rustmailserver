"use client";

import { Ban, CirclePause, CirclePlay, KeyRound, Pencil, Trash2, Undo2, UserRoundX, X, type LucideIcon } from "lucide-react";
import { useState, type ReactNode } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, ErrorAlert, Field, optional, text, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Tabs } from "../../components/tabs";
import { Card, DetailHeader, DetailPage, Facts, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import { bytes, date, dateTime, words } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { ApiFailure } from "../../lib/session";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Disclosure } from "../../ui/disclosure";
import { Progress } from "../../ui/progress";
import { Spinner } from "../../ui/spinner";
import { BlockSending } from "../abuse/block";
import { CustomerSendingBlocked, SendingBlocked, Sent } from "../abuse/sending";
import { useMailboxReports } from "../reports/mailbox-tabs";
import { AutomaticReply, REPLY } from "./absence";
import { AddressNow, ChangeAddress, FreeAddress, ReleaseChoice, RestoreMailbox } from "./addresses";
import { AllowedFields, chosenUses } from "./allowed";
import { AppPasswords } from "./app-passwords";
import { HandedOverNote, HandOver, TakeBack } from "./handover";
import { OwnerAccess } from "./invite";
import { NewMailbox } from "./mailbox-list";
import { Choice, CopyValue, NAME_OF_PERSON, NAME_OF_SHARED, PasswordChoice, OwnerPage, Webmail, chosenPassword, fromGigabytes, inGigabytes, newPassword, useIsCustomer, usePlanWord } from "./parts";
import { AndroidByHand, IphoneByHand, phonesCan } from "./phone-help";
import { PhonesOf, useActiveSyncOffered } from "./phones";
import { PasswordShown } from "./password-shown";
import { LinkForOwner, SecurityLinkShown, TwoStepOf } from "./two-step";
import { BelongsTo, CameFrom, Members, MembersWrite, WhatEnds, WhereToFind } from "./shared-details";
import { MailboxBadge, MovingNote, REASONS } from "./states";
import { Copies, InsideOnly } from "./supervision";
import { STOP, SuspendDialog } from "./suspend-dialog";
import type { Mailbox } from "../../lib/api-types";

type Open = "edit" | "password" | "suspend" | "restore" | "block" | "delete" | "address" | "handover" | "back" | "free" | "create" | "link" | null;

/** Where the page leads back to: shared mailboxes have a list of their own. */
function useBack(shared: boolean) {
  const links = useLinks();
  if (shared && links.sharedMailboxes) return { href: links.sharedMailboxes, label: "Shared mailboxes" };
  return links.mailboxes ? { href: links.mailboxes, label: "Mailboxes" } : undefined;
}

const copying = ({ handed_over: over }: Mailbox) => over?.old_mail === "waiting" || over?.old_mail === "copying";

/** Everything about one mailbox, of a person or shared. */
export function MailboxDetails({ id }: { id: string }) {
  const box = useApi("/api/v1/mailboxes/{id}", { path: { id } }, (data) =>
    data.moving || data.address_releasing || data.status === "purging" ? 15_000 : data.pending || copying(data) ? 2000 : null);
  const back = useBack((box.data as Mailbox | undefined)?.kind === "shared");
  return (
    <DetailPage kind="Mailbox" back={back} from={box}>
      {(data) => <Details box={data} changed={box.set} reload={box.reload} />}
    </DetailPage>
  );
}

function Details({ box, changed, reload }: { box: Mailbox; changed: (box: Mailbox) => void; reload: () => Promise<void> }) {
  const own = useIsCustomer();
  const me = useMe();
  const manage = may(me, "mailboxes:manage");
  const shared = box.kind === "shared";
  const back = useBack(shared);
  const [open, setOpen] = useState<Open>(null);
  const [password, setPassword] = useState<string | null>(null);
  const [link, setLink] = useState<string | null>(null);
  const close = () => setOpen(null);
  const activeSync = useActiveSyncOffered(shared ? undefined : box.customer);
  const reports = useMailboxReports(box);
  const deleted = box.status === "deleting" || box.status === "purging";
  const { handed_over: over } = box;
  /** Nobody opens it now, so there is nothing to set up. */
  const closed = deleted || Boolean(over);
  const fixed = !manage || box.moving;
  const button = (what: Exclude<Open, null>, label: string, Icon: LucideIcon, danger = false) => (
    <Button variant={danger ? "destructive" : "outline"} disabled={box.moving && what !== "suspend"} onClick={() => setOpen(what)}>
      <Icon aria-hidden />
      {label}
    </Button>
  );

  const overview = (
    <div className={closed ? "" : "grid items-start gap-6 xl:grid-cols-[minmax(0,1fr)_21rem]"}>
      <div className="min-w-0 space-y-6">
        <Card title="Mailbox">
          <div className="space-y-5">
            <Usage box={box} />
            <Facts
              items={[
                ["Name", box.display_name],
                !own && ["Customer", <LinkTo key="customer" to="customer" id={box.customer}>{box.customer_name}</LinkTo>],
                // Whoever may change it has a part of the page for it.
                !shared && !manage && box.absence?.enabled && ["Automatic reply", box.absence.paused ? "Paused" : REPLY[box.absence.state][1]],
                ["Created", date(box.created_at)],
                Boolean(box.last_error) && ["Last error on the mail server", `${words(box.last_error ?? "")}. It is tried again.`],
                Boolean(box.missing_since) && [
                  "Missing on the mail server",
                  `Since ${dateTime(box.missing_since ?? "")}. It is not created again, because its mail may be lost.`,
                ],
              ]}
            />
          </div>
        </Card>

        {!closed && shared && (
          <>
            <Members box={box} changed={reload} readOnly={fixed} />
            <MembersWrite key={String(box.allowed.sending)} box={box} changed={changed} readOnly={fixed} />
          </>
        )}
        {!closed && !shared && (
          <>
            {/* Read again with a new address, which is the user name, and when something else is allowed. */}
            <Connection key={`${box.address} ${JSON.stringify(box.allowed)}`} box={box} />
            <Allowed key={JSON.stringify(box.allowed)} box={box} changed={changed} readOnly={fixed} activeSync={activeSync} />
          </>
        )}
        {!closed && <Sent box={box} />}
      </div>
      {!closed && (
        <div className="min-w-0 space-y-6">
          {shared && <WhereToFind box={box} />}
          {!shared && <TwoStepOf key={`${box.two_step_exempt} ${box.networks_exempt}`} box={box} changed={changed} manage={!fixed} open={() => setOpen("link")} />}
          {!shared && <OwnerAccess box={box} changed={changed} readOnly={fixed} />}
          <Aliases box={box} changed={changed} readOnly={fixed} rename={() => setOpen("address")} />
          {manage && !shared && <AutomaticReply box={box} changed={reload} readOnly={fixed} />}
          <InsideOnly box={box} changed={changed} readOnly={fixed} />
          {manage && <Copies box={box} readOnly={fixed} />}
          <BelongsTo box={box} />
          {/* Read again once a new password or a revocation has reached the mail server. */}
          {manage && !shared && <AppPasswords key={String(box.pending)} box={box} changed={changed} />}
          {manage && !shared && activeSync && <PhonesOf key={`phones ${box.allowed.active_sync}`} box={box} changed={changed} />}
          {!shared && <OwnerSets />}
        </div>
      )}
    </div>
  );

  return (
    <>
      <DetailHeader
        name={box.address}
        hint={shared ? `Shared mailbox${box.display_name ? `, ${box.display_name}` : ""}` : box.display_name}
        status={<MailboxBadge box={box} />}
        back={back}
      >
        {may(me, "abuse:manage") && !deleted && !box.sending_block && (
          <Button variant="outline" onClick={() => setOpen("block")}><Ban aria-hidden />Block sending</Button>
        )}
        {manage && box.status !== "purging" && (
          <>
            {!closed && button("edit", "Edit", Pencil)}
            {!closed && !shared && button("password", "Set new password", KeyRound)}
            {!closed && !shared && button("handover", "Hand over", UserRoundX)}
            {!deleted && over && button("back", "Take back", Undo2)}
            {!deleted && over ? null : deleted || box.suspension_reason ? button("restore", "Restore", CirclePlay) : button("suspend", "Suspend", CirclePause)}
            {button("delete", deleted ? "Destroy now" : "Delete", Trash2, true)}
          </>
        )}
      </DetailHeader>

      {box.moving && <MovingNote mailbox suspend={manage} />}
      {!deleted && <CustomerSendingBlocked since={box.customer_sending_blocked_at} />}
      {!closed && <SendingBlocked key={String(box.sending_block?.since)} box={box} />}
      {!deleted && over && <HandedOverNote box={box} to={over} />}
      {box.came_from && box.status !== "purging" && <CameFrom from={box.came_from} manage={manage} />}
      <Situation box={box} act={manage && !box.moving ? setOpen : undefined} />
      {!closed && !shared && box.password_lost_at && (
        <Alert tone="error">
          <p className="font-medium">Nobody can sign in until this mailbox has a new password.</p>
          <p>
            Its mail server was restored from a backup on {dateTime(box.password_lost_at)}. The backup had an older password, which
            somebody else may know, so it does not work again. Mail still arrives and is kept. App passwords have to be created again.
          </p>
          {!manage && <p>Ask an administrator to set a new password.</p>}
        </Alert>
      )}
      {box.pending && !box.moving && box.status !== "purging" && (
        <p role="status" className="flex items-center gap-2 text-sm text-muted-foreground">
          <Spinner />
          The mail server is taking over the latest change. This usually takes a few seconds.
        </p>
      )}

      {reports.some(Boolean) ? (
        <Tabs label={box.address} tabs={[{ id: "overview", label: "Overview", content: overview }, ...reports]} />
      ) : (
        overview
      )}

      {open === "edit" && <EditMailbox box={box} changed={changed} close={close} />}
      {open === "password" && <NewPassword box={box} changed={changed} close={close} show={setPassword} />}
      {open === "suspend" && <Suspend box={box} changed={changed} close={close} />}
      {open === "address" && <ChangeAddress box={box} changed={changed} close={close} />}
      {open === "handover" && <HandOver box={box} changed={changed} close={close} />}
      {open === "back" && over && <TakeBack box={box} to={over} changed={changed} close={close} />}
      <NewMailbox open={open === "create"} customer={own ? undefined : box.customer} domain={box.domain} address={box.address} close={close} created={reload} />
      {open === "free" && <FreeAddress box={box} changed={changed} close={close} />}
      {open === "restore" && <RestoreMailbox box={box} deleted={deleted} changed={changed} close={close} />}
      {open === "block" && <BlockSending box={box} close={close} done={reload} />}
      {open === "delete" && <Delete box={box} deleted={deleted} changed={changed} close={close} />}
      {open === "link" && <LinkForOwner box={box} changed={changed} close={close} show={setLink} />}
      {link && <SecurityLinkShown address={box.address} link={link} close={() => setLink(null)} />}
      {password && <PasswordShown address={box.address} password={password} close={() => setPassword(null)} />}
    </>
  );
}

/** Why the mailbox cannot do something at the moment, and what helps. */
function Situation({ box, act }: { box: Mailbox; /** Opens a window about its address, if this person may. */ act?: (open: "free" | "create" | "link") => void }) {
  const own = useIsCustomer();
  const word = usePlanWord();
  const shared = box.kind === "shared";
  const closed = shared ? "its members cannot open it or write as this address" : "nobody can sign in or send";
  const note = (tone: "error" | "warning", text: ReactNode, action?: ReactNode) => <Alert tone={tone} action={action}>{text}</Alert>;
  /** Somebody else has the address, or gets it now. */
  const elsewhere = Boolean(box.address_with || box.address_taken || box.handed_over);
  if (box.status === "purging") {
    return note(
      "error",
      <>
        <p>
          This mailbox is being destroyed with all its mail. This cannot be undone. This usually takes 15 to 30 minutes
          {!elsewhere && !box.address_released && ", and then its address is free"}. Until then it counts in the {word}.
        </p>
        {elsewhere && <AddressNow box={box} />}
      </>,
    );
  }
  if (box.status === "deleting") {
    return note(
      "error",
      <>
        <p>
          This mailbox is deleted: {shared ? "its members cannot open it" : "nobody can sign in"}{!elsewhere && ", and mail to it is refused"}. It can be
          restored with all its mail{box.purge_at && ` until ${date(box.purge_at)}`}; then it is destroyed for good. Until then it counts as one of
          the {shared && "shared "}mailboxes of the {word}.
        </p>
        <AddressNow box={box} />
      </>,
      act && !elsewhere && !box.address_releasing && (
        <Button variant="outline" size="sm" onClick={() => act(box.address_released ? "create" : "free")}>
          {box.address_released ? "Create a mailbox with it" : "Use the address again"}
        </Button>
      ),
    );
  }
  if (box.handed_over) return null;
  if (box.status === "suspended") {
    return note(
      "error",
      <>
        This mailbox is suspended{box.suspension_reason && ` (${REASONS[box.suspension_reason].toLowerCase()})`}: {closed}.{" "}
        {box.access === "refused" ? "New mail is refused." : "New mail still arrives and is kept."}
      </>,
    );
  }
  if (box.domain_suspended) {
    return note(
      "error",
      <>
        The whole domain is suspended: nobody can sign in or send, and new mail is refused. Mail that is there is kept.
        {own && " Your support can tell you more."}
      </>,
    );
  }
  if (box.access === "refused") {
    return note("error", <>This account is suspended for abuse. Nobody can sign in, and new mail is refused.{own && " Please contact your support."}</>);
  }
  if (box.access === "blocked") {
    return note(
      "error",
      <>
        Nobody can sign in or send, because the {word} is not paid or the {own ? "account" : "customer"} is suspended. New mail still
        arrives and is kept, and everything works again as soon as this is settled.
      </>,
    );
  }
  if (box.two_step_locked && !box.password_lost_at) {
    return note(
      "error",
      <>
        <p className="font-medium">This mailbox waits for two-step sign-in.</p>
        <p>
          The time to set it up is over, so the password alone opens nothing. Mail arrives and is kept, and app passwords from before work. As
          soon as the owner has set it up, everything works again.
        </p>
      </>,
      act && <Button variant="outline" size="sm" onClick={() => act("link")}>Send the owner a link</Button>,
    );
  }
  if (box.access === "no_sending" && box.allowed.sending && !box.sending_block && !box.customer_sending_blocked_at) {
    return note(
      "warning",
      <>
        This mailbox receives mail but cannot send yet. It can as soon as the DNS records of its domain are right.{" "}
        <LinkTo to="domain" id={box.domain}>Show what is missing</LinkTo>
      </>,
    );
  }
  return null;
}

function Usage({ box }: { box: Mailbox }) {
  if (typeof box.used_bytes !== "number") {
    return <p className="text-sm">Size {bytes(box.quota_bytes)}. Storage is measured at least once a day, and every hour once the mailbox is nearly full.</p>;
  }
  const share = box.used_bytes / box.quota_bytes;
  const closed = box.status === "deleting" || box.status === "purging" || Boolean(box.handed_over);
  return (
    <div className="space-y-2.5 text-sm">
      <p className="flex flex-wrap items-baseline justify-between gap-x-4">
        <span><span className="text-xl font-semibold tracking-tight tabular-nums">{bytes(box.used_bytes)}</span> of {bytes(box.quota_bytes)} used</span>
        {box.checked_at && <span className="text-muted-foreground">as of {dateTime(box.checked_at)}</span>}
      </p>
      <Progress tone={share >= 0.9 ? "error" : "default"} value={share} max={1} aria-label="Used storage" />
      {share >= 0.9 && !closed && <p>Almost full. A full mailbox receives nothing: delete mail in <Webmail />, or make the mailbox larger.</p>}
      {!closed && <p className="text-muted-foreground">{box.kind === "shared" ? "The members get" : "The owner gets"} an email when 80% is used, and again at 95%.</p>}
    </div>
  );
}

/** Sends a form that is only one of several on the page, so it is not the main button. */
function Quiet({ pending, children }: { pending: boolean; children: ReactNode }) {
  return (
    <Button type="submit" variant="outline" aria-disabled={pending}>
      {pending && <Spinner />}
      {children}
    </Button>
  );
}

type Part = { box: Mailbox; changed: (box: Mailbox) => void };

function Allowed({ box, changed, readOnly, activeSync }: Part & { readOnly: boolean; activeSync: boolean }) {
  const notify = useNotice();
  const { onSubmit, pending, message } = useSubmit(async (data) => {
    changed(await api("patch", "/api/v1/mailboxes/{id}", { path: { id: box.id }, body: { allowed: chosenUses(data, activeSync) } }));
    notify("Saved. Mail programs connect again by themselves.");
  });
  return (
    <Card title="What the mailbox may be used for">
      <form method="post" onSubmit={onSubmit} className="space-y-5">
        <ErrorAlert>{message}</ErrorAlert>
        <fieldset disabled={readOnly}>
          <legend className="sr-only">Allowed uses</legend>
          <AllowedFields allowed={box.allowed} activeSync={activeSync} />
        </fieldset>
        <div className="max-w-prose space-y-2 text-sm text-muted-foreground">
          <p>
            A mail program does not say that a use is switched off: with IMAP or POP3 off, it reports a wrong password or a fault of the
            network. Webmail needs none of the first three.
          </p>
          <p>
            Every change signs all mail programs of this mailbox out for a moment. If the mailbox is suspended, that applies on top, and
            your choice is back afterwards.
          </p>
        </div>
        {!readOnly && <Quiet pending={pending}>Save</Quiet>}
      </form>
    </Card>
  );
}

const ENCRYPTION = { tls: "SSL/TLS", starttls: "STARTTLS" } as const;
const PROTOCOLS = {
  imap: { name: "Incoming mail (IMAP)", use: "imap" },
  pop3: { name: "Incoming mail (POP3)", use: "pop3" },
  smtp: { name: "Outgoing mail (SMTP)", use: "sending" },
} as const;

/** What to enter in Outlook, Thunderbird or a phone. Shows only what is allowed. */
function Connection({ box }: { box: Mailbox }) {
  const settings = useApi("/api/v1/mailboxes/{id}/connection", { path: { id: box.id } });
  return (
    <Card title="Set up a mail program">
      <Loaded from={settings}>
        {({ username, servers, webmail_url, phones }) => {
          const usable = servers.filter(({ protocol }) => box.allowed[PROTOCOLS[protocol].use]);
          const ways = (["imap", "pop3", "smtp"] as const).map((protocol) => usable.filter((server) => server.protocol === protocol));
          return (
            <div className="space-y-5 text-sm">
              <p>
                Mail can be read without any setup in{" "}
                <a href={webmail_url} target="_blank" rel="noopener" className="link">
                  webmail<span className="sr-only"> (opens in a new tab)</span>
                </a>
                .
              </p>
              {servers.length > 0 && usable.length === 0 && <p>Mail programs are switched off for this mailbox.</p>}
              {usable.length > 0 && (
                <>
                  <CopyValue label="User name" value={username} hint="The password is that of the mailbox, or an app password." />
                  <div className="grid gap-5 md:grid-cols-2">
                    {ways.map(
                      ([first, ...others]) =>
                        first && (
                          <div key={first.protocol}>
                            <CopyValue
                              label={PROTOCOLS[first.protocol].name}
                              value={first.host}
                              hint={[first, ...others].map(({ port, encryption }) => `Port ${port}, encryption ${ENCRYPTION[encryption]}`).join(". Or: ")}
                            />
                          </div>
                        ),
                    )}
                  </div>
                </>
              )}
              {phonesCan(phones) && (
                <div className="space-y-3 border-t pt-5">
                  <h3 className="font-medium">Phones</h3>
                  <p>
                    The easiest way for the owner is “Set up a phone” on the page <OwnerPage />. It makes the app password and explains each step, and an iPhone
                    gets its settings from a QR code.
                  </p>
                  <Disclosure name="phone" title="iPhone or iPad by hand"><IphoneByHand phones={phones} named={usable.length > 0} /></Disclosure>
                  <Disclosure name="phone" title="Android phone by hand"><AndroidByHand phones={phones} named={usable.length > 0} /></Disclosure>
                </div>
              )}
            </div>
          );
        }}
      </Loaded>
    </Card>
  );
}

function Aliases({ box, changed, readOnly, rename }: Part & { readOnly: boolean; rename: () => void }) {
  const [removing, setRemoving] = useState<string | null>(null);
  const domain = box.address.slice(box.address.indexOf("@"));
  const put = async (aliases: string[]) =>
    changed(await api("put", "/api/v1/mailboxes/{id}/aliases", { path: { id: box.id }, body: { aliases } }));
  return (
    <Card title="Addresses">
      <div className="space-y-4 text-sm">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="min-w-0">
            <span className="block text-muted-foreground">Main address</span>
            <span className="block font-medium wrap-anywhere">{box.address}</span>
          </p>
          {!readOnly && <Button variant="outline" size="sm" onClick={rename}>Change address</Button>}
        </div>
        <div className="border-t pt-4">
          <h3 className="font-medium">Aliases</h3>
          <p className="text-muted-foreground">
            Further addresses of this mailbox. Mail to them arrives here, and {box.kind === "shared" ? "members" : "the owner"} can send from them.
          </p>
        </div>
        {box.aliases.length === 0 ? (
          <p>There is no alias yet.</p>
        ) : (
          <ul className="divide-y rounded-lg border">
            {box.aliases.map((alias) => (
              <li key={alias} className="flex items-center justify-between gap-2 py-1 pr-1 pl-3">
                <span className="min-w-0 wrap-anywhere">{alias}</span>
                {!readOnly && (
                  <Button variant="ghost" size="icon" aria-label={`Remove ${alias}`} onClick={() => setRemoving(alias)}>
                    <X className="size-4" aria-hidden />
                  </Button>
                )}
              </li>
            ))}
          </ul>
        )}
        {!readOnly && <AddAlias key={box.aliases.length} domain={domain} add={(name) => put([...box.aliases, name])} />}
      </div>
      {removing && (
        <FormDialog title={`Remove ${removing}?`} submit="Remove alias" danger close={() => setRemoving(null)} action={() => put(box.aliases.filter((alias) => alias !== removing))}>
          <p>Mail to {removing} is then refused, and senders get an error. Mail that has arrived stays in the mailbox.</p>
          {box.kind === "shared" ? (
            <p>Members cannot write as {removing} any more.</p>
          ) : (
            <p>
              Nobody can sign in as {removing} any more. Webmail, phones and mail programs that still use it as user name stop working until{" "}
              {box.address} is entered there. The password stays the same.
            </p>
          )}
        </FormDialog>
      )}
    </Card>
  );
}

function AddAlias({ domain, add }: { domain: string; add: (name: string) => Promise<void> }) {
  const { onSubmit, pending, fields, message } = useSubmit((data) => add(text(data, "alias").trim()));
  return (
    <form method="post" onSubmit={onSubmit} className="space-y-3">
      <ErrorAlert>{message}</ErrorAlert>
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <Field label="New alias" name="alias" placeholder="info" hint={`Only the part before ${domain}`} error={fields.aliases} autoCapitalize="none" autoComplete="off" spellCheck={false} required />
        </div>
        {/* Next to the field, below its label. */}
        <div className="pt-6.5"><Quiet pending={pending}>Add alias</Quiet></div>
      </div>
    </form>
  );
}

/** People look here for things that only the owner of a mailbox can set. */
function OwnerSets() {
  const own = useIsCustomer();
  return (
    <Card title="Set by the owner in webmail">
      <div className="space-y-3 text-sm">
        <p className="text-muted-foreground">
          Some things are private to the person who uses the mailbox. They sign in at the webmail with this address and set them there:
        </p>
        <ul className="list-disc space-y-1 pl-5">
          <li>Automatic replies, which you can set here as well</li>
          <li>Filters that sort mail into folders</li>
          <li>Forwarding, with or without a copy that stays</li>
        </ul>
        {own && (
          <p><Webmail>Open webmail</Webmail></p>
        )}
      </div>
    </Card>
  );
}

function EditMailbox({ box, changed, close }: Part & { close: () => void }) {
  const word = usePlanWord();
  const notify = useNotice();
  const before = inGigabytes(box.quota_bytes);
  return (
    <FormDialog
      title={`Edit ${box.address}`}
      submit="Save"
      close={close}
      action={async (data) => {
        const size = text(data, "size");
        changed(
          await api("patch", "/api/v1/mailboxes/{id}", {
            path: { id: box.id },
            body: {
              display_name: optional(data, "display_name") ?? "",
              // The shown size is rounded, so it is only sent if somebody changed it.
              quota_bytes: size === before ? undefined : fromGigabytes(size),
            },
          }),
        );
        notify("The mailbox was changed.");
      }}
    >
      {(fields) => (
        <>
          <Field label="Name" name="display_name" defaultValue={box.display_name ?? ""} hint={box.kind === "shared" ? NAME_OF_SHARED : NAME_OF_PERSON} error={fields.display_name} maxLength={200} />
          <Field label="Size in GB" name="size" type="number" min="0.01" step="0.01" inputMode="decimal" defaultValue={before} hint={`Not less than what the mailbox holds already. The ${word} limits the size.`} error={fields.quota_bytes ?? fields.storage} required />
          <p className="text-muted-foreground">Another address: “Change address” on the page of the mailbox.</p>
        </>
      )}
    </FormDialog>
  );
}

function NewPassword({ box, changed, close, show }: Part & { close: () => void; show: (password: string) => void }) {
  const notify = useNotice();
  const [made] = useState(newPassword);
  return (
    <FormDialog
      title={`Set a new password for ${box.address}`}
      submit="Set new password"
      close={close}
      action={async (data) => {
        const { password, generated } = chosenPassword(data, made);
        changed(
          await api("post", "/api/v1/mailboxes/{id}/password", {
            path: { id: box.id },
            body: { password, remove_two_step: data.has("remove_two_step"), keep_recovery: data.has("keep_recovery") },
          }),
        );
        if (generated) show(password);
        else notify("The new password is set. It works in a few seconds.");
      }}
    >
      {(fields) => (
        <>
          <PasswordChoice error={fields.password} />
          {box.two_step !== "off" && (
            <Checkbox
              name="remove_two_step"
              label="Also turn off two-step sign-in"
              hint="For somebody who has lost the phone. Otherwise webmail still asks for the code from the app."
            />
          )}
          {box.recovery && (
            <Checkbox
              name="keep_recovery"
              label={`Keep the private address ${box.recovery.email_hint} for a forgotten password`}
              hint="Only if the same person goes on using the mailbox. Otherwise the private address is removed, because a code sent there opens the mailbox. One that was added in the last 30 days is always removed: a thief may have added it."
            />
          )}
          <Alert tone="warning">
            <p>
              Webmail and all mail programs are signed out within seconds, and app passwords and API keys of this mailbox stop working. The
              new password has to be entered on every device.
            </p>
            {box.invitation && <p>The link that was sent to the owner stops working.</p>}
            <p>The change appears in the audit log with your name. To let the owner choose the password, send a link instead.</p>
          </Alert>
        </>
      )}
    </FormDialog>
  );
}

function Suspend({ box, changed, close }: Part & { close: () => void }) {
  const own = useIsCustomer();
  const closed = box.kind === "shared" ? "Its members cannot open it or write as this address" : "Nobody can sign in or send";
  const kept = `${closed}. New mail still arrives and is kept.`;
  const refused = `${closed}, and new mail is refused: senders get an error.`;
  return (
    <SuspendDialog
      title={`Suspend ${box.address}?`}
      submit="Suspend mailbox"
      question={own ? STOP : undefined}
      choices={
        own
          ? [["admin", "Pause the mailbox", kept], ["abuse", "Stop everything", `${refused} For a mailbox that somebody else has taken over.`]]
          : [["admin", REASONS.admin, kept], ["billing", REASONS.billing, kept], ["abuse", REASONS.abuse, refused]]
      }
      close={close}
      action={async (reason) => changed(await api("post", "/api/v1/mailboxes/{id}/suspend", { path: { id: box.id }, body: { reason } }))}
    >
      <p>Mail that is there is kept, and you can restore the mailbox at any time.</p>
    </SuspendDialog>
  );
}

function Delete({ box, deleted, changed, close }: Part & { deleted: boolean; close: () => void }) {
  const [permanent, setPermanent] = useState(deleted);
  const word = usePlanWord();
  const over = box.handed_over;
  return (
    <FormDialog
      title={permanent ? `Destroy ${box.address} now?` : `Delete ${box.address}?`}
      submit={permanent ? "Destroy mailbox and mail" : "Delete mailbox"}
      danger
      close={close}
      action={async (data) => {
        if (permanent && text(data, "confirm").trim().toLowerCase() !== box.address) {
          throw new ApiFailure(0, "MISMATCH", "", { confirm: "This is not the address of the mailbox." });
        }
        changed(await api("delete", "/api/v1/mailboxes/{id}", { path: { id: box.id }, query: permanent ? { permanent } : { release_address: data.has("release_address") || undefined } }));
      }}
    >
      {(fields) => (
        <>
          {!deleted && (
            <fieldset className="space-y-2">
              <legend className="sr-only">How to delete</legend>
              <Choice
                name="how"
                label="Delete, with 30 days to take it back"
                hint={over ? `The mailbox counts in the ${word} until then.` : `${box.kind === "shared" ? "No member can open it" : "Nobody can sign in"}, and new mail is refused at once. The mail is kept for 30 days. The mailbox counts in the ${word} until then.`}
                checked={!permanent}
                onChange={() => setPermanent(false)}
              />
              <Choice
                name="how"
                label="Destroy now"
                hint={`All mail is gone at once. Nobody can bring it back, not even your support. The mailbox counts in the ${word} for 15 to 30 minutes more.`}
                checked={permanent}
                onChange={() => setPermanent(true)}
              />
            </fieldset>
          )}
          {deleted && <p>All its mail is gone at once. Nobody can bring it back.</p>}
          {over && (
            <p>
              Mail to {box.address} still arrives in the shared mailbox. Only the old mailbox and its old mail are{" "}
              {permanent ? "destroyed. The hand-over can then not be taken back any more." : "deleted. You can restore it for 30 days."}
            </p>
          )}
          {over && copying(box) && (
            <Alert tone="warning">
              The old mail is still being copied to the shared mailbox. {permanent ? "What is not there yet is lost." : "That stops, unless you restore this mailbox."}
            </Alert>
          )}
          {permanent && <Field label={`Type ${box.address} to confirm`} name="confirm" autoComplete="off" autoCapitalize="none" spellCheck={false} error={fields.confirm} required />}
          {!permanent && !over && <ReleaseChoice box={box} />}
          <WhatEnds box={box} forGood={permanent} />
          {!over && box.aliases.length > 0 && <p className="text-muted-foreground">This also concerns its aliases: {box.aliases.join(", ")}.</p>}
        </>
      )}
    </FormDialog>
  );
}
