"use client";

import { Pencil, Trash2, Users } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Card, DetailHeader, DetailPage, Facts, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import { date, number } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Spinner } from "../../ui/spinner";
import { CustomerSendingBlocked } from "../abuse/sending";
import { sameChoice, type Person } from "./choosing";
import { ListBadge, ONLY_OWN, OutsideField, WhoGetsIt, listRefresh } from "./lists";
import { Destination, addressesIn, useIsCustomer } from "./parts";
import { PeopleList } from "./people-list";
import type { MailingList as List, MailingListMembers as ListMembers } from "../../lib/api-types";

type Open = "members" | "outside" | "writing" | "delete" | null;

/** Everything about one list. */
export function ListDetails({ id }: { id: string }) {
  const list = useApi("/api/v1/lists/{id}", { path: { id } }, listRefresh);
  const links = useLinks();
  return (
    <DetailPage kind="List" back={links.lists ? { href: links.lists, label: "Lists" } : undefined} from={list}>
      {(data) => <Details list={data} changed={list.set} />}
    </DetailPage>
  );
}

function Details({ list, changed }: { list: List; changed: (list: List) => void }) {
  const own = useIsCustomer();
  const manage = may(useMe(), "mailboxes:manage");
  const links = useLinks();
  const members = useApi("/api/v1/lists/{id}/members", { path: { id: list.id } });
  const [open, setOpen] = useState<Open>(null);
  const close = () => setOpen(null);
  const deleting = list.status === "deleting";
  const change = manage && !deleting && !list.moving;
  const silent = !deleting && members.data && list.destinations.every((to) => list.left_out.includes(to)) && !members.data.members.some((person) => person.active);

  return (
    <>
      <DetailHeader name={list.address} hint="List" status={<ListBadge list={list} />} back={links.lists ? { href: links.lists, label: "Lists" } : undefined}>
        {manage && !deleting && (
          <Button variant="destructive" disabled={list.moving} onClick={() => setOpen("delete")}><Trash2 aria-hidden />Delete</Button>
        )}
      </DetailHeader>

      {deleting && <Alert>This list is being removed from the mail server. You can leave this page.</Alert>}
      {list.moving && !deleting && (
        <Alert tone="info">The domain of this list is being moved to another server, usually for less than an hour. No mail is lost. The list can be changed again afterwards.</Alert>
      )}
      {!deleting && own && <CustomerSendingBlocked since={list.customer_sending_blocked_at} />}
      {silent && (
        <Alert tone="warning">Nobody on this list can get mail at the moment, so mail to it is refused.{change && " Choose somebody else, or restore a member."}</Alert>
      )}
      {list.last_error === "invalid_input" && <Alert tone="error">The mail server refuses an address outside. Correct it below.</Alert>}
      {list.pending && !list.moving && !deleting && (
        <p role="status" className="flex items-center gap-2 text-sm text-muted-foreground">
          <Spinner />
          The mail server is taking over the latest change. This usually takes a few seconds.
        </p>
      )}

      <div className="grid items-start gap-6 xl:grid-cols-[minmax(0,1fr)_21rem]">
        <Card
          title="Members"
          hint={list.everyone ? "Everybody: all mailboxes of the domain, also those that are created later." : "Each of them gets every mail in their own mailbox."}
          action={change && members.data && <Button variant="outline" size="sm" onClick={() => setOpen("members")}><Users aria-hidden />Change members</Button>}
        >
          <Loaded from={members}>
            {({ members: people, everyone }) => (
              <div className="space-y-4 text-sm">
                {people.length === 0 ? <p>{everyone ? "The domain has no mailbox yet." : "There are no members yet."}</p> : <PeopleList people={people} label="Members" />}
                {everyone && list.members > people.length && people.length > 0 && <p className="text-muted-foreground">The first {number(people.length)} of {number(list.members)} mailboxes are shown.</p>}
              </div>
            )}
          </Loaded>
        </Card>
        <div className="min-w-0 space-y-6">
          <Card
            title="Who may write to it"
            action={change && <Button variant="outline" size="sm" aria-label="Change who may write" onClick={() => setOpen("writing")}><Pencil aria-hidden />Change</Button>}
          >
            <p className="text-sm">
              {list.internal_only
                ? own ? "Only our own people. Mail from anybody else is refused." : "Only people of the customer. Mail from anybody else is refused."
                : "Everybody, also people outside."}
            </p>
          </Card>
          <Card
            title="Addresses outside"
            action={change && <Button variant="outline" size="sm" aria-label="Change addresses outside" onClick={() => setOpen("outside")}><Pencil aria-hidden />Change</Button>}
          >
            {list.destinations.length === 0 ? (
              <p className="text-sm">None. Up to five addresses of other providers can get the mail too.</p>
            ) : (
              <ul className="divide-y rounded-lg border text-sm">
                {list.destinations.map((to) => <Destination key={to} to={to} leftOut={list.left_out} className="px-3 py-2 break-all" />)}
              </ul>
            )}
          </Card>
          <Card title="About this list">
            <div className="space-y-4">
              <Facts
                items={[
                  !own && ["Customer", <LinkTo key="customer" to="customer" id={list.customer}>{list.customer_name}</LinkTo>],
                  ["Created", date(list.created_at)],
                ]}
              />
              <p className="text-sm text-muted-foreground">
                At most 30 mails an hour go to a list, from all writers together. Further ones are refused for the moment: mail servers outside
                try again by themselves, people here have to send theirs again later. Replies go to whoever wrote, not to the list.
              </p>
            </div>
          </Card>
        </div>
      </div>

      {open === "members" && members.data && (
        <ChangeMembers
          list={list}
          now={members.data}
          close={close}
          done={(data) => {
            changed(data);
            void members.reload();
          }}
        />
      )}
      {open === "outside" && <ChangeOutside list={list} close={close} done={changed} />}
      {open === "writing" && <ChangeWriting list={list} close={close} done={changed} />}
      {open === "delete" && <DeleteList list={list} close={close} />}
    </>
  );
}

type Change = { list: List; close: () => void; done: (list: List) => void };
const patch = (list: List, body: { everyone?: boolean; internal_only?: boolean; members?: string[]; destinations?: string[] }) =>
  api("patch", "/api/v1/lists/{id}", { path: { id: list.id }, body });

function ChangeMembers({ list, now, close, done }: Change & { now: ListMembers }) {
  const notify = useNotice();
  const [everyone, setEveryone] = useState(list.everyone);
  // With "Everybody", the API tells all of them. Nobody wants to begin with all chosen.
  const before: Person[] = list.everyone ? [] : now.members;
  const [chosen, setChosen] = useState(before);
  const name = list.address.slice(list.address.indexOf("@") + 1);
  return (
    <FormDialog
      title={`Members of ${list.address}`}
      submit="Save members"
      close={close}
      action={async () => {
        if (everyone === list.everyone && (everyone || sameChoice(chosen, before))) return;
        // In one step, so that the list never reaches the wrong people in between.
        done(await patch(list, everyone ? { everyone } : { everyone, members: chosen.map(({ id }) => id) }));
        notify("The members were changed. This reaches the mail server in a few seconds.");
      }}
    >
      {(fields) => (
        <WhoGetsIt
          domain={{ id: list.domain, name }}
          everyone={everyone}
          setEveryone={setEveryone}
          chosen={chosen}
          choose={setChosen}
          most={now.most}
          error={fields.members}
        />
      )}
    </FormDialog>
  );
}

function ChangeOutside({ list, close, done }: Change) {
  const notify = useNotice();
  return (
    <FormDialog
      title={`Addresses outside for ${list.address}`}
      submit="Save"
      close={close}
      action={async (data) => {
        done(await patch(list, { destinations: addressesIn(text(data, "destinations")) }));
        notify("The addresses outside were changed.");
      }}
    >
      {(fields) => <OutsideField value={list.destinations} error={fields.destinations} />}
    </FormDialog>
  );
}

function ChangeWriting({ list, close, done }: Change) {
  const own = useIsCustomer();
  const notify = useNotice();
  return (
    <FormDialog
      title={`Who may write to ${list.address}?`}
      submit="Save"
      close={close}
      action={async (data) => {
        done(await patch(list, { internal_only: data.has("internal_only") }));
        notify("Saved. It counts in a few seconds.");
      }}
    >
      <Checkbox name="internal_only" label={own ? ONLY_OWN.label : "Only people of the customer may write to it"} hint={ONLY_OWN.hint} defaultChecked={list.internal_only} />
    </FormDialog>
  );
}

function DeleteList({ list, close }: { list: List; close: () => void }) {
  const links = useLinks();
  const router = useRouter();
  const notify = useNotice();
  return (
    <FormDialog
      title={`Delete ${list.address}?`}
      submit="Delete list"
      danger
      close={close}
      action={async () => {
        await api("delete", "/api/v1/lists/{id}", { path: { id: list.id } });
        notify(`${list.address} was deleted.`);
        if (links.lists) router.push(links.lists);
      }}
    >
      <p>
        Mail to {list.address} is then refused, and senders get an error. The mailboxes of its members and mail that has arrived there are not
        touched. This cannot be undone, but you can create the list again.
      </p>
    </FormDialog>
  );
}
