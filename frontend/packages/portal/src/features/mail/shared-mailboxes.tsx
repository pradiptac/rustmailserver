"use client";

import { Plus } from "lucide-react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, Field, optional, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { useSelection } from "../../components/selection";
import { DataTable, FilterBar, SearchFilter, SelectFilter } from "../../components/table";
import { Loading, Screen } from "../../components/ui";
import { api } from "../../lib/api";
import { number } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi, useAttempt, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Alert } from "../../ui/alert";
import { Button, buttonLook } from "../../ui/button";
import { Disclosure } from "../../ui/disclosure";
import { BulkActions, BulkResults, MOST_AT_ONCE, type Outcome } from "./bulk";
import { sharedPrice, type Person } from "./choosing";
import { MAILBOX_STATUS, NoDomain, Storage } from "./mailbox-list";
import { AddressField, addressesIn, fromGigabytes, typedAddress, useActiveDomains, useDomainOf, useIsCustomer, type Within } from "./parts";
import { PeoplePicker } from "./people-picker";
import { MailboxBadge } from "./states";
import { type CreateMailbox, type Mailbox, type Usage } from "../../lib/api-types";

export const MOST_MEMBERS = 20;

/** How many shared mailboxes the plan has, for the customer itself. */
export function useSharedUsage(): Usage | undefined {
  const own = useIsCustomer();
  return useApi("/api/v1/summary", own ? {} : null).data?.usage ?? undefined;
}

export function SharedMailboxes({ customer, reseller, domain, section }: Within) {
  const own = useIsCustomer();
  const manage = may(useMe(), "mailboxes:manage");
  const links = useLinks();
  const filters = useFilters();
  const usage = useSharedUsage();
  const [creating, setCreating] = useState(false);
  const [name, state] = section ? ["shared-search", "shared-status"] : ["search", "status"];
  const chosenDomain = domain ?? (section ? undefined : filters.get("domain"));
  const list = useList(
    "/api/v1/mailboxes",
    {
      kind: "shared",
      customer,
      reseller,
      domain: chosenDomain,
      search: filters.get(name),
      status: filters.choice(state, MAILBOX_STATUS.map(([value]) => value)),
    },
    { refresh: (rows) => (rows.some((row) => row.pending && !row.moving) ? 3000 : rows.some((row) => row.moving) ? 15_000 : null) },
  );
  const { chosen, choose } = useSelection<Mailbox>(list.rows);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const filtered = Boolean(filters.get(name) || filters.get(state) || (chosenDomain && !domain));

  return (
    <Screen
      title="Shared mailboxes"
      hint={
        <>
          An address such as support@ that several people read and answer together. Each of them opens it with their own sign-in, so there is no
          password to share. {sharedPrice(usage)}
        </>
      }
      section={section}
      actions={
        manage && (
          <Button onClick={() => setCreating(true)}>
            <Plus className="size-4" aria-hidden />
            Create shared mailbox
          </Button>
        )
      }
    >
      <FilterBar>
        <SearchFilter filters={filters} name={name} label="Search addresses" />
        <SelectFilter filters={filters} name={state} label="Status" options={MAILBOX_STATUS} />
        {filtered && !section && links.sharedMailboxes && (
          <Link href={links.sharedMailboxes} className={buttonLook({ variant: "ghost", size: "sm" })}>Show all</Link>
        )}
      </FilterBar>
      <DataTable<Mailbox>
        list={list}
        label="Shared mailboxes"
        selection={manage && {
          chosen,
          choose,
          most: MOST_AT_ONCE,
          name: (row) => row.address,
          actions: <BulkActions shared chosen={chosen} choose={choose} changed={list.reload} show={setOutcome} />,
        }}
        columns={[
          { header: "Address", cell: (row) => <LinkTo to="sharedMailbox" id={row.id}>{row.address}</LinkTo> },
          { header: "Name", cell: (row) => row.display_name || "–" },
          !own && !customer && { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
          { header: "Members", right: true, cell: (row) => (row.members ? number(row.members) : "Nobody") },
          { header: "Storage", cell: (row) => <Storage box={row} /> },
          { header: "Status", cell: (row) => <MailboxBadge box={row} /> },
        ]}
        empty={
          filtered ? (
            <p>No shared mailbox matches these filters.</p>
          ) : (
            <p>
              There is no shared mailbox yet.{manage && " Create one for an address that several people take care of, such as support@ or info@."}
            </p>
          )
        }
      />
      {outcome && <BulkResults {...outcome} close={() => setOutcome(null)} />}
      {creating && <CreateShared customer={customer} domain={domain} close={() => setCreating(false)} created={list.reload} />}
    </Screen>
  );
}

function CreateShared({ customer, domain: fixed, close, created }: Pick<Within, "customer" | "domain"> & {
  close: () => void;
  created: () => Promise<void>;
}) {
  const links = useLinks();
  const router = useRouter();
  const notify = useNotice();
  const attempt = useAttempt();
  const usage = useSharedUsage();
  const domains = useActiveDomains(customer);
  const { domain, onDomain } = useDomainOf(domains, fixed);
  const [chosen, setChosen] = useState<{ domain?: string; people: Person[] }>({ people: [] });
  // Only mailboxes of the same domain can be members.
  const people = chosen.domain === domain?.id ? chosen.people : [];
  const counts = usage?.shared_mailboxes_included !== undefined && (usage.shared_mailboxes ?? 0) >= usage.shared_mailboxes_included;
  return (
    <FormDialog
      title="Create shared mailbox"
      submit="Create shared mailbox"
      close={close}
      action={async (data) => {
        const size = optional(data, "size");
        const body: CreateMailbox = {
          kind: "shared",
          address: typedAddress(data),
          display_name: optional(data, "display_name"),
          quota_bytes: size ? fromGigabytes(size) : undefined,
          aliases: addressesIn(text(data, "aliases")),
          members: people.map(({ id }) => id),
          allowed: { sending: data.has("sending") },
        };
        const box = await api("post", "/api/v1/mailboxes", { body: body, idempotencyKey: attempt.keyFor(body) });
        notify(`${box.address} was created. It works in a few seconds.`);
        if (links.sharedMailbox) router.push(links.sharedMailbox(box.id));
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
            {counts ? (
              <Alert tone="info">The shared mailboxes included in your plan are used up. This one counts as a mailbox.</Alert>
            ) : (
              <p className="text-muted-foreground">{sharedPrice(usage)}</p>
            )}
            <AddressField label="Email address" domains={domains} fixed={fixed} error={fields.address} onDomain={onDomain} />
            <Field label="Name (optional)" name="display_name" placeholder="Support" hint={NAME_OF_SHARED} error={fields.display_name} maxLength={200} />
            {domain ? (
              <PeoplePicker key={domain.id} domain={domain} peopleOnly most={MOST_MEMBERS} chosen={people} choose={(all) => setChosen({ domain: domain.id, people: all })} error={fields.members} />
            ) : (
              <p className="text-muted-foreground">
                {domains.allowed ? `${domains.tooMany ? "Type the address" : "Choose the domain"} first, then the members here.` : "Choose the members on the page of the mailbox after it was created."}
              </p>
            )}
            <EverythingShared />
            <Checkbox name="sending" label="Members may write as this address" hint="When off, they can only read, sort and delete." defaultChecked />
            <Disclosure title="More settings" className="rounded-lg bg-transparent">
              <div className="space-y-5">
                <Field label="Size in GB (optional)" name="size" type="number" min="0.01" step="0.01" inputMode="decimal" hint="Leave it empty for 1 GB. The subscription limits the size." error={fields.quota_bytes} />
                <Field label="Aliases (optional)" name="aliases" placeholder="help service" hint="Further names in the same domain, separated by spaces. Their mail arrives here too." error={fields.aliases} />
              </div>
            </Disclosure>
          </>
        )
      }
    </FormDialog>
  );
}

/** The mail server writes the name of the member next to the address, and mail programs do too. */
export const NAME_OF_SHARED = "Only for you, in the portal. Receivers usually see the name of the member who writes, next to this address.";

/** What everybody should know before somebody is let in. */
export function EverythingShared() {
  return (
    <p className="text-muted-foreground">
      Every member can read, answer and delete all mail in it. An answer comes from this address, usually with the name of the member who wrote it.
    </p>
  );
}
