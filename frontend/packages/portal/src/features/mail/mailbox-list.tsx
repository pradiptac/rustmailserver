"use client";

import { FileUp, Plus } from "lucide-react";
import Link from "next/link";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { ExportButton } from "../../components/export";
import { Field, optional, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { useSelection } from "../../components/selection";
import { DataTable, FilterBar, SearchFilter, SelectFilter } from "../../components/table";
import { Loading, Screen } from "../../components/ui";
import { api } from "../../lib/api";
import type { Mailbox } from "../../lib/api-types";
import { bytes } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useAttempt, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button, buttonLook } from "../../ui/button";
import { Disclosure } from "../../ui/disclosure";
import { Progress } from "../../ui/progress";
import { AllowedFields, chosenUses } from "./allowed";
import { BulkActions, BulkResults, MOST_AT_ONCE, type Outcome } from "./bulk";
import { InviteChoice, LinkShown, chosenInvite, type LinkToShow } from "./invite";
import {
  AddressField,
  NAME_OF_PERSON,
  addressesIn,
  chosenPassword,
  fromGigabytes,
  newPassword,
  typedAddress,
  useActiveDomains,
  useIsCustomer,
  usePlanWord,
  type Within,
} from "./parts";
import { useActiveSyncOffered } from "./phones";
import { PasswordShown, type Shown } from "./password-shown";
import { MailboxBadge, ReplyBadge, TwoStepBadge } from "./states";

export const MAILBOX_STATUS = [
  ["active", "Active"],
  ["provisioning", "Being created"],
  ["suspended", "Suspended"],
  ["deleting", "Deleted, can be restored"],
  ["purging", "Being destroyed"],
] as const;

/** Further filters, of which one is on. The names are those of the API. */
const ONLY = [
  ["awaiting_password", "Waiting for the owner"],
  ["absence", "With an automatic reply"],
  ["two-step-on", "With two-step sign-in"],
  ["two-step-missing", "Without two-step sign-in"],
  ["two-step-locked", "Waiting for two-step sign-in"],
  ["two-step-exempt", "Exempt from two-step sign-in"],
  ["inside_only", "Only inside the company"],
] as const;
export type TwoStepOnly = Extract<(typeof ONLY)[number][0], `two-step-${string}`>;
const TWO_STEP = { "two-step-on": "on", "two-step-missing": "missing", "two-step-locked": "locked", "two-step-exempt": "exempt" } as const satisfies Record<TwoStepOnly, string>;

export function MailboxList({ customer, reseller, domain, section }: Within) {
  const own = useIsCustomer();
  const manage = may(useMe(), "mailboxes:manage");
  const links = useLinks();
  const filters = useFilters();
  const domains = useActiveDomains(customer);
  const [creating, setCreating] = useState(false);
  const [name, state, special] = section ? ["mailbox-search", "mailbox-status", "mailbox-only"] : ["search", "status", "only"];
  const only = filters.choice(special, ONLY.map(([value]) => value));
  const importOf = section ? undefined : filters.get("import");
  const chosenDomain = domain ?? (section ? undefined : filters.get("domain"));
  const query = {
    // Shared mailboxes have a page of their own.
    kind: "person" as const,
    customer,
    reseller,
    domain: chosenDomain,
    import: importOf,
    search: filters.get(name),
    status: filters.choice(state, MAILBOX_STATUS.map(([value]) => value)),
    awaiting_password: only === "awaiting_password" || undefined,
    absence: only === "absence" || undefined,
    inside_only: only === "inside_only" || undefined,
    two_step: only && only in TWO_STEP ? TWO_STEP[only as TwoStepOnly] : undefined,
  };
  const list = useList(
    "/api/v1/mailboxes",
    query,
    { refresh: (rows) => (rows.some((row) => row.pending && !row.moving && row.status !== "purging") ? 3000 : rows.some((row) => row.moving || row.status === "purging") ? 15_000 : null) },
  );
  const { chosen, choose } = useSelection<Mailbox>(list.rows);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const filtered = Boolean(filters.get(name) || filters.get(state) || only || importOf || (chosenDomain && !domain));

  return (
    <Screen
      title="Mailboxes"
      hint={own ? "Each person with an address and mail of their own has a mailbox." : "All mailboxes of the customers in your area."}
      section={section}
      actions={
        <>
          <ExportButton path="/api/v1/mailboxes/export" query={query} section={section} />
          {manage && !section && links.importMailboxes && (
            <Link href={links.importMailboxes} className={buttonLook({ variant: "outline" })}>
              <FileUp className="size-4" aria-hidden />
              Create many
            </Link>
          )}
          {manage && (
            <Button onClick={() => setCreating(true)}>
              <Plus className="size-4" aria-hidden />
              Create mailbox
            </Button>
          )}
        </>
      }
    >
      <FilterBar>
        <SearchFilter filters={filters} name={name} label="Search addresses" />
        <SelectFilter filters={filters} name={state} label="Status" options={MAILBOX_STATUS} />
        <SelectFilter filters={filters} name={special} label="Only" options={ONLY} />
        {!section && own && domains.all.length > 1 && (
          <SelectFilter filters={filters} name="domain" label="Domain" options={domains.all.map((row) => [row.id, row.name] as const)} />
        )}
        {filtered && !section && links.mailboxes && (
          <Link href={links.mailboxes} className={buttonLook({ variant: "ghost", size: "sm" })}>Show all</Link>
        )}
      </FilterBar>
      <DataTable<Mailbox>
        list={list}
        label="Mailboxes"
        selection={manage && {
          chosen,
          choose,
          most: MOST_AT_ONCE,
          name: (row) => row.address,
          actions: <BulkActions chosen={chosen} choose={choose} changed={list.reload} show={setOutcome} />,
        }}
        columns={[
          {
            header: "Address",
            cell: (row) => (
              <span className="sm:max-lg:block sm:max-lg:min-w-36 sm:max-lg:wrap-anywhere">
                <LinkTo to="mailbox" id={row.id}>{row.address}</LinkTo>
                {/* On a tablet, so that the state of the mailbox stays in sight. */}
                {row.display_name && <span className="hidden font-normal text-muted-foreground sm:max-lg:block">{row.display_name}</span>}
              </span>
            ),
          },
          { header: "Name", spare: true, cell: (row) => row.display_name || "–" },
          !own && !customer && { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
          { header: "Storage", cell: (row) => <Storage box={row} /> },
          { header: "Two-step sign-in", cell: (row) => <TwoStepBadge box={row} /> },
          { header: "Status", cell: (row) => <span className="flex flex-wrap gap-1.5"><MailboxBadge box={row} /><ReplyBadge box={row} /></span> },
        ]}
        empty={
          filtered ? (
            <p>
              No mailbox matches these filters.
              {links.sharedMailboxes && <> Addresses for several people are under <Link href={links.sharedMailboxes} className="link">Shared mailboxes</Link>.</>}
            </p>
          ) : (
            <p>
              There is no mailbox yet.
              {manage && (own ? " Create one for each person who gets an address, or many at once from a file." : " Create one, or many at once from a file.")}
            </p>
          )
        }
      />
      {outcome && <BulkResults {...outcome} close={() => setOutcome(null)} />}
      <NewMailbox open={creating} customer={customer} domain={domain} close={() => setCreating(false)} created={list.reload} />
    </Screen>
  );
}

type New = {
  customer?: string;
  /** ID of the only possible domain. */
  domain?: string;
  /** What stands there at first. */
  address?: string;
  close: () => void;
};

/** The window for a new mailbox, and afterwards what somebody has to be told. It stays on the page, `open` or not. */
export function NewMailbox({ open, created, ...given }: New & { open: boolean; created: () => unknown }) {
  const [shown, setShown] = useState<Shown | null>(null);
  const [link, setLink] = useState<LinkToShow | null>(null);
  return (
    <>
      {open && (
        <CreateMailbox
          {...given}
          created={(secret) => {
            if (secret && "link" in secret) setLink(secret);
            else setShown(secret);
            void created();
          }}
        />
      )}
      {link && <LinkShown {...link} close={() => setLink(null)} />}
      {shown && <PasswordShown {...shown} close={() => setShown(null)} />}
    </>
  );
}

export function Storage({ box }: { box: Mailbox }) {
  if (typeof box.used_bytes !== "number") return <>{bytes(box.quota_bytes)}, not measured yet</>;
  const share = box.used_bytes / box.quota_bytes;
  return (
    <span className="block min-w-24 tabular-nums lg:min-w-36">
      {bytes(box.used_bytes)} of {bytes(box.quota_bytes)}
      <Progress className="mt-1.5 h-1.5" tone={share >= 0.9 ? "error" : "default"} value={share} max={1} aria-label="Used storage" />
    </span>
  );
}

function CreateMailbox({ customer, domain, address: start, close, created }: New & {
  /** With the password or the link if somebody has to be told. */
  created: (secret: Shown | LinkToShow | null) => void;
}) {
  const notify = useNotice();
  const domains = useActiveDomains(customer);
  const activeSync = useActiveSyncOffered(domains.rows[0]?.customer);
  const attempt = useAttempt();
  const [made] = useState(newPassword);
  const word = usePlanWord();
  return (
    <FormDialog
      title="Create mailbox"
      submit="Create mailbox"
      close={close}
      action={async (data) => {
        const invite = chosenInvite(data);
        const { password, generated } = invite ? { password: undefined, generated: false } : chosenPassword(data, made);
        const size = optional(data, "size");
        const address = typedAddress(data);
        const box = await api("post", "/api/v1/mailboxes", {
          body: {
            address,
            password,
            invite,
            display_name: optional(data, "display_name"),
            quota_bytes: size ? fromGigabytes(size) : undefined,
            aliases: addressesIn(text(data, "aliases")),
            allowed: chosenUses(data, activeSync),
          },
          idempotencyKey: attempt.keyFor({ address, password, invite }),
        });
        const { invitation_link: link } = box;
        notify(`${box.address} was created. ${invite?.email ? `The invitation is on its way to ${invite.email}.` : "It works in a few seconds."}`);
        created(link ? { address: box.address, link } : generated && password ? { address: box.address, password } : null);
      }}
    >
      {(fields) =>
        domains.loading ? (
          <Loading />
        ) : domains.allowed && domains.rows.length === 0 ? (
          <NoDomain />
        ) : (
          <>
            <AddressField label="Email address" domains={domains} fixed={domain} start={start} error={fields.address} />
            <Field label="Name" name="display_name" placeholder="Asha Sen" hint={NAME_OF_PERSON} error={fields.display_name} maxLength={200} />
            <InviteChoice password fields={fields} />
            <Field
              label="Size in GB"
              name="size"
              type="number"
              min="0.01"
              step="0.01"
              inputMode="decimal"
              hint={`Leave it empty for 1 GB. The ${word} limits the size.`}
              error={fields.quota_bytes ?? fields.storage}
            />
            <Disclosure title="More settings" className="rounded-lg bg-transparent">
              <div className="space-y-5">
                <Field label="Aliases" name="aliases" placeholder="info orders" hint="Further names in the same domain, separated by spaces. Their mail arrives in this mailbox." error={fields.aliases} />
                <AllowedFields allowed={{ imap: true, pop3: false, manage_sieve: true, dav: true, active_sync: true, sending: true }} activeSync={activeSync} />
              </div>
            </Disclosure>
          </>
        )
      }
    </FormDialog>
  );
}

/** Where addresses need a domain that is ready, and there is none. */
export function NoDomain() {
  const links = useLinks();
  return (
    <p>
      First a domain is needed whose ownership is proven.{" "}
      {links.domains && <Link href={links.domains} className="link">Go to the domains</Link>}
    </p>
  );
}
