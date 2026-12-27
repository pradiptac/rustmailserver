"use client";

import { Plus } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, TextArea, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SearchFilter, SelectFilter } from "../../components/table";
import { Badge, Loading, Screen, type Tone } from "../../components/ui";
import { api } from "../../lib/api";
import { number, words } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useAttempt, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button } from "../../ui/button";
import { CustomerSendingBlocked } from "../abuse/sending";
import type { Person } from "./choosing";
import { NoDomain } from "./mailbox-list";
import { AddressField, Choice, addressesIn, typedAddress, useActiveDomains, useDomainOf, useIsCustomer, type Within } from "./parts";
import { PeoplePicker } from "./people-picker";
import type { MailingList as List } from "../../lib/api-types";

export const MOST_ON_LIST = 500;

/** When a list is read again. */
export const listRefresh = (list: List) => (list.moving ? 15_000 : list.pending || list.status === "deleting" ? 3000 : null);

export function MailLists({ customer, reseller, domain, section }: Within) {
  const own = useIsCustomer();
  const manage = may(useMe(), "mailboxes:manage");
  const filters = useFilters();
  const [creating, setCreating] = useState(false);
  const domains = useActiveDomains(customer);
  const name = section ? "list-search" : "search";
  const chosenDomain = domain ?? (section ? undefined : filters.get("domain"));
  const list = useList(
    "/api/v1/lists",
    { customer, reseller, domain: chosenDomain, search: filters.get(name) },
    { refresh: (rows) => rows.map(listRefresh).filter((wait) => wait !== null).sort((a, b) => a - b)[0] ?? null },
  );
  const filtered = Boolean(filters.get(name) || (chosenDomain && !domain));

  return (
    <Screen
      title="Lists"
      hint="One address such as team@ for many people: everybody on the list gets each mail in their own mailbox. To let several people answer together from one mailbox, use a shared mailbox instead."
      section={section}
      actions={
        manage && (
          <Button onClick={() => setCreating(true)}>
            <Plus className="size-4" aria-hidden />
            Create list
          </Button>
        )
      }
    >
      {!section && own && <CustomerSendingBlocked since={list.rows.find((row) => row.customer_sending_blocked_at)?.customer_sending_blocked_at} />}
      <FilterBar>
        <SearchFilter filters={filters} name={name} label="Search addresses" />
        {!section && own && domains.all.length > 1 && (
          <SelectFilter filters={filters} name="domain" label="Domain" options={domains.all.map((row) => [row.id, row.name] as const)} />
        )}
      </FilterBar>
      <DataTable<List>
        list={list}
        label="Lists"
        columns={[
          { header: "Address", cell: (row) => <LinkTo to="list" id={row.id}>{row.address}</LinkTo> },
          { header: "Goes to", cell: (row) => <GoesTo list={row} /> },
          { header: "Who may write", cell: (row) => (row.internal_only ? "Only own people" : "Everybody") },
          !own && !customer && { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
          { header: "Status", cell: (row) => <ListBadge list={row} /> },
        ]}
        empty={
          filtered ? (
            <p>No list matches these filters.</p>
          ) : (
            <p>There is no list yet.{manage && " Create one to reach a team, or everybody in the company, with one address."}</p>
          )
        }
      />
      {creating && <CreateList customer={customer} domain={domain} close={() => setCreating(false)} created={list.reload} />}
    </Screen>
  );
}

function GoesTo({ list }: { list: List }) {
  const outside = list.destinations.length;
  return (
    <>
      {list.everyone ? `All mailboxes (${number(list.members)})` : `${number(list.members)} ${list.members === 1 ? "member" : "members"}`}
      {outside > 0 && <span className="block text-muted-foreground">and {outside} {outside === 1 ? "address" : "addresses"} outside</span>}
    </>
  );
}

function listState(list: List): readonly [Tone, string] {
  if (list.status === "deleting") return ["neutral", "Being deleted"];
  if (list.moving) return ["info", "Being moved"];
  if (list.last_error === "invalid_input") return ["error", "Not accepted"];
  if (list.last_error) return ["warning", `${words(list.last_error)}, tried again`];
  if (list.pending) return ["info", "Being set up"];
  return ["success", "Active"];
}
export function ListBadge({ list }: { list: List }) {
  const [tone, text] = listState(list);
  return <Badge tone={tone}>{text}</Badge>;
}

/** Everybody, or chosen people. Shows the picker only for the second. */
export function WhoGetsIt({ domain, everyone, setEveryone, chosen, choose, most, error }: {
  domain: { id: string; name: string };
  everyone: boolean;
  setEveryone: (everyone: boolean) => void;
  chosen: Person[];
  choose: (chosen: Person[]) => void;
  most: number;
  error?: string;
}) {
  // An error belongs to the choice it was given for.
  const [refused, setRefused] = useState({ error, everyone });
  if (refused.error !== error) setRefused({ error, everyone });
  const shown = refused.everyone === everyone ? error : undefined;
  return (
    <>
      <fieldset className="space-y-2">
        <legend className="mb-2 text-sm font-medium">Who gets the mail</legend>
        <Choice name="who" label="Chosen people" hint={`Up to ${most} mailboxes of ${domain.name}, also shared ones.`} checked={!everyone} onChange={() => setEveryone(false)} />
        <Choice name="who" label="Everybody" hint={`Every mailbox of ${domain.name}, also those that are created later.`} checked={everyone} onChange={() => setEveryone(true)} />
      </fieldset>
      {!everyone && <PeoplePicker key={domain.id} domain={domain} most={most} chosen={chosen} choose={choose} error={shown} />}
      {everyone && shown && <p className="text-destructive" role="alert">{shown}</p>}
    </>
  );
}

export function OutsideField({ value, error }: { value?: string[]; error?: string }) {
  return (
    <TextArea
      label="Addresses outside (optional)"
      name="destinations"
      defaultValue={value?.join("\n")}
      placeholder="partner@example.com"
      hint="Up to five, one in each line. Some receivers elsewhere refuse mail that is passed on, or treat it as spam."
      autoCapitalize="none"
      spellCheck={false}
      error={error}
      rows={2}
    />
  );
}

export const ONLY_OWN = {
  label: "Only our own people may write to it",
  hint: "Mail from anybody else is refused. Senders get an error.",
};

function CreateList({ customer, domain: fixed, close, created }: Pick<Within, "customer" | "domain"> & {
  close: () => void;
  created: () => Promise<void>;
}) {
  const own = useIsCustomer();
  const links = useLinks();
  const router = useRouter();
  const notify = useNotice();
  const attempt = useAttempt();
  const domains = useActiveDomains(customer);
  const { domain, onDomain } = useDomainOf(domains, fixed);
  const [everyone, setEveryone] = useState(false);
  // Until somebody decides: nobody outside should reach everybody.
  const [internal, setInternal] = useState<boolean | null>(null);
  const [chosen, setChosen] = useState<{ domain?: string; people: Person[] }>({ people: [] });
  const people = chosen.domain === domain?.id ? chosen.people : [];
  const inside = internal ?? everyone;
  return (
    <FormDialog
      title="Create list"
      submit="Create list"
      close={close}
      action={async (data) => {
        const body = {
          address: typedAddress(data),
          everyone,
          internal_only: inside,
          members: everyone ? [] : people.map(({ id }) => id),
          destinations: addressesIn(text(data, "destinations")),
        };
        const made = await api("post", "/api/v1/lists", { body, idempotencyKey: attempt.keyFor(body) });
        notify(`${made.address} was created. It works in a few seconds.`);
        if (links.list) router.push(links.list(made.id));
        else await created();
      }}
    >
      {(fields) =>
        domains.loading ? (
          <Loading />
        ) : domains.allowed && domains.rows.length === 0 ? (
          <NoDomain />
        ) : (
          <>
            <AddressField label="Address of the list" domains={domains} fixed={fixed} error={fields.address} onDomain={onDomain} />
            {domain ? (
              <WhoGetsIt
                domain={domain}
                everyone={everyone}
                setEveryone={setEveryone}
                chosen={people}
                choose={(all) => setChosen({ domain: domain.id, people: all })}
                most={MOST_ON_LIST}
                error={fields.members}
              />
            ) : domains.allowed ? (
              <p className="text-muted-foreground">{domains.tooMany ? "Type the address" : "Choose the domain"} first, then who gets the mail.</p>
            ) : (
              <>
                <Checkbox label="Everybody gets the mail" hint="Every mailbox of the domain, also those that are created later. You can choose people on the page of the list after it was created." checked={everyone} onChange={(event) => setEveryone(event.target.checked)} />
                {fields.members && <p className="text-destructive">{fields.members}</p>}
              </>
            )}
            <OutsideField error={fields.destinations} />
            <Checkbox label={own ? ONLY_OWN.label : "Only people of the customer may write to it"} hint={ONLY_OWN.hint} checked={inside} onChange={(event) => setInternal(event.target.checked)} />
          </>
        )
      }
    </FormDialog>
  );
}
