"use client";

import { Users } from "lucide-react";
import Link from "next/link";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, ErrorAlert, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Card, CopyButton, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import { date } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button, buttonLook } from "../../ui/button";
import type { Person } from "./choosing";
import { Webmail, useIsCustomer } from "./parts";
import { PeopleList } from "./people-list";
import { PeoplePicker } from "./people-picker";
import { EverythingShared } from "./shared-mailboxes";
import type { Mailbox, Memberships, SharedMailboxMembers } from "../../lib/api-types";

type Part = { box: Mailbox; readOnly: boolean };
const domainOf = (address: string) => address.slice(address.indexOf("@") + 1);

/** Who opens a shared mailbox. */
export function Members({ box, readOnly, changed }: Part & { changed: () => Promise<void> }) {
  const members = useApi("/api/v1/mailboxes/{id}/members", { path: { id: box.id } });
  const [choosing, setChoosing] = useState(false);
  return (
    <Card
      title="Members"
      action={!readOnly && members.data && <Button variant="outline" size="sm" onClick={() => setChoosing(true)}><Users aria-hidden />Choose members</Button>}
    >
      <Loaded from={members}>
        {({ members: people, most }) => (
          <div className="space-y-4 text-sm">
            {people.length === 0 ? <p>Nobody can open this mailbox yet. Mail arrives and is kept.</p> : <PeopleList people={people} label="Members" />}
            <EverythingShared />
            {people.length > 0 && <TellThem address={box.address} people={people} />}
            {choosing && (
              <ChooseMembers
                box={box}
                people={people}
                most={most}
                close={() => setChoosing(false)}
                done={(now) => {
                  members.set(now);
                  void changed();
                }}
              />
            )}
          </div>
        )}
      </Loaded>
    </Card>
  );
}

/** Nobody tells members that they are in. In the webmail "Shared" is closed at first. */
function TellThem({ address, people }: { address: string; people: { address: string; display_name?: string | null }[] }) {
  const sentence = `You can now open ${address} with your own sign-in: in the webmail, click “Shared” below your own folders, and then click the address there. In a mail program with IMAP, look in “Shared Folders”.`;
  const names = people.map(({ address: own, display_name: name }) => name || own);
  const who = names.length > 3 ? `the ${names.length} members` : [names.slice(0, -1).join(", "), names.at(-1)].filter(Boolean).join(" and ");
  return (
    <div>
      <p className="font-medium">Tell {who}: they get no message by themselves.</p>
      <div className="flex items-start gap-2">
        <p className="min-w-0 flex-1 break-words text-muted-foreground">{sentence}</p>
        <CopyButton value={sentence} label="the sentence for members" />
      </div>
    </div>
  );
}

/** The same on the page of a mailbox that was handed over. Nothing if the shared one is gone or has no members. */
export function TellMembers({ box, address }: { box: string; address: string }) {
  const { data } = useApi("/api/v1/mailboxes/{id}/members", { path: { id: box } });
  if (!data?.members.length) return null;
  return <div className="mt-3 border-t pt-3"><TellThem address={address} people={data.members} /></div>;
}

/** On the page of a shared mailbox that took over from somebody. The way back begins at the old mailbox. */
export function CameFrom({ from, manage }: { from: NonNullable<Mailbox["came_from"]>; manage: boolean }) {
  const links = useLinks();
  return (
    <Alert
      tone="info"
      action={links.mailbox && <Link href={links.mailbox(from.mailbox)} className={buttonLook({ variant: "outline", size: "sm" })}>Open the old mailbox</Link>}
    >
      <p>
        This shared mailbox took over the address {from.address}{from.display_name && ` of ${from.display_name}`} on {date(from.at)}. The old mailbox
        is closed and still has its mail.
        {manage && " To give the address back to the person, open the old mailbox and choose “Take back”."}
      </p>
    </Alert>
  );
}

function ChooseMembers({ box, people, most, close, done }: {
  box: Mailbox;
  people: Person[];
  most: number;
  close: () => void;
  done: (now: SharedMailboxMembers) => void;
}) {
  const notify = useNotice();
  const [chosen, setChosen] = useState<Person[]>(people);
  const out = people.filter(({ id }) => !chosen.some((one) => one.id === id));
  return (
    <FormDialog
      title={`Members of ${box.address}`}
      submit="Save members"
      close={close}
      action={async () => {
        done(await api("put", "/api/v1/mailboxes/{id}/members", { path: { id: box.id }, body: { members: chosen.map(({ id }) => id) } }));
        notify("The members were changed. This reaches the mail server in a few seconds.");
      }}
    >
      {(fields) => (
        <>
          <PeoplePicker domain={{ id: box.domain, name: domainOf(box.address) }} peopleOnly most={most} chosen={chosen} choose={setChosen} error={fields.members} />
          <EverythingShared />
          {out.length > 0 && (
            <Alert tone="warning">
              {out.length <= 3 ? out.map(({ address }) => address).join(", ") : `${out.length} people`} can no longer open {box.address}. Copies
              in their mail programs stay there.
            </Alert>
          )}
        </>
      )}
    </FormDialog>
  );
}

/** The only use of a shared mailbox that can be switched. */
export function MembersWrite({ box, readOnly, changed }: Part & { changed: (box: Mailbox) => void }) {
  const notify = useNotice();
  const { onSubmit, pending, message } = useSubmit(async (data) => {
    // Only this one: the API refuses the others for a shared mailbox.
    changed(await api("patch", "/api/v1/mailboxes/{id}", { path: { id: box.id }, body: { allowed: { sending: data.has("sending") } } }));
    notify("Saved. It counts in a few seconds.");
  });
  return (
    <Card title="Writing">
      <form method="post" onSubmit={onSubmit} className="space-y-5">
        <ErrorAlert>{message}</ErrorAlert>
        <fieldset disabled={readOnly}>
          <legend className="sr-only">Who may write</legend>
          <Checkbox
            name="sending"
            label={`Members may write as ${box.address}`}
            hint="From webmail and from their mail programs. When off, they can only read, sort and delete."
            defaultChecked={box.allowed.sending}
          />
        </fieldset>
        {!readOnly && <Button type="submit" variant="outline" aria-disabled={pending}>Save</Button>}
      </form>
    </Card>
  );
}

/** A shared mailbox has no sign-in of its own, so there is nothing to set up. */
export function WhereToFind({ box }: { box: Mailbox }) {
  return (
    <Card title="Where members find it">
      <div className="space-y-4 text-sm">
        <p>There is no password and nothing to set up: every member uses the sign-in of their own mailbox.</p>
        <dl className="space-y-3">
          <div>
            <dt className="font-medium">In <Webmail /></dt>
            <dd className="text-muted-foreground">Below their own folders. “Shared” is closed at first: click it, and then click {box.address}. If it is not there yet, reload the page.</dd>
          </div>
          <div>
            <dt className="font-medium">In Outlook, Thunderbird, Apple Mail or on a phone</dt>
            <dd className="text-muted-foreground">
              In the folder “Shared Folders”, below {box.address}. Some programs show it only after somebody subscribes to it in their list of
              folders. It needs IMAP; programs with POP3 do not show it.
            </dd>
          </div>
          {box.allowed.sending && (
            <div>
              <dt className="font-medium">To write as {box.address}</dt>
              <dd className="text-muted-foreground">
                They choose this address as the sender. In a mail program, first add it as a further address of their own account, with the same
                server and sign-in.
              </dd>
            </div>
          )}
        </dl>
      </div>
    </Card>
  );
}

const names = (all: { address: string }[]) => {
  const some = all.slice(0, 5).map(({ address }) => address).join(", ");
  return all.length > 5 ? `${some} and ${all.length - 5} more` : some;
};

/** On the page of a person: what else they open, and which lists reach them. Nothing if there is none. */
export function BelongsTo({ box }: { box: Mailbox }) {
  const { data } = useApi("/api/v1/mailboxes/{id}/memberships", { path: { id: box.id } });
  if (!data || (data.shared.length === 0 && data.lists.length === 0 && !data.catch_all)) return null;
  const row = (to: "sharedMailbox" | "list", { id, address }: { id: string; address: string }) => (
    <li key={id} className="px-3 py-2 break-all"><LinkTo to={to} id={id}>{address}</LinkTo></li>
  );
  return (
    <Card title="Also gets mail from">
      <div className="space-y-4 text-sm">
        {data.shared.length > 0 && (
          <div className="space-y-1.5">
            <h3 className="font-medium">Shared mailboxes</h3>
            <ul className="divide-y rounded-lg border">{data.shared.map((one) => row("sharedMailbox", one))}</ul>
          </div>
        )}
        {data.lists.length > 0 && (
          <div className="space-y-1.5">
            <h3 className="font-medium">Lists</h3>
            <ul className="divide-y rounded-lg border">{data.lists.map((one) => row("list", one))}</ul>
          </div>
        )}
        {data.catch_all && (
          <p>Mail to unknown names of <LinkTo to="domain" id={box.domain}>{data.catch_all}</LinkTo> arrives here.</p>
        )}
      </div>
    </Card>
  );
}

/** In the window that deletes a mailbox: what stops working elsewhere. */
export function WhatEnds({ box, forGood }: { box: Mailbox; forGood: boolean }) {
  const own = useIsCustomer();
  const manages = may(useMe(), "domains:manage");
  const { data } = useApi("/api/v1/mailboxes/{id}/memberships", { path: { id: box.id } });
  if (!data) return null;
  return <EndsHere data={data} box={box} forGood={forGood} ask={own && !manages} />;
}

function EndsHere({ data: { shared, lists, catch_all }, box, forGood, ask }: { data: Memberships; box: Mailbox; forGood: boolean; ask: boolean }) {
  if (!catch_all && shared.length === 0 && lists.length === 0) return null;
  return (
    <Alert tone="warning">
      {catch_all && (
        <p>
          It gets the mail to unknown names of {catch_all}. That mail is then refused.{" "}
          {ask ? "An administrator can choose another mailbox before." : <>You can choose another mailbox before on the page of <LinkTo to="domain" id={box.domain}>{catch_all}</LinkTo>.</>}
        </p>
      )}
      {shared.length > 0 && <p>It is a member of {shared.length === 1 ? "the shared mailbox" : "shared mailboxes:"} {names(shared)}. The mail there stays for the others.</p>}
      {lists.length > 0 && <p>It gets the mail of {lists.length === 1 ? "the list" : "lists:"} {names(lists)}. The others go on getting it.</p>}
      {!forGood && <p>If you restore the mailbox, all this is back.</p>}
    </Alert>
  );
}
