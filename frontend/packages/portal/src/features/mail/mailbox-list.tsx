"use client";

import { FileUp, Plus } from "lucide-react";
import Link from "next/link";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { ExportButton } from "../../components/export";
import { Field, optional, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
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
import {
  AddressField,
  PasswordChoice,
  addressesIn,
  chosenPassword,
  fromGigabytes,
  newPassword,
  typedAddress,
  useActiveDomains,
  useIsCustomer,
  type ActiveDomains,
  type Within,
} from "./parts";
import { PasswordShown, type Shown } from "./password-shown";
import { MailboxBadge } from "./states";
import { sent } from "./types-new";

export const MAILBOX_STATUS = [
  ["active", "Active"],
  ["provisioning", "Being created"],
  ["suspended", "Suspended"],
  ["deleting", "Deleted, can be restored"],
  ["purging", "Being destroyed"],
] as const;

export function MailboxList({ customer, reseller, domain, section }: Within) {
  const own = useIsCustomer();
  const manage = may(useMe(), "mailboxes:manage");
  const links = useLinks();
  const filters = useFilters();
  const domains = useActiveDomains(customer);
  const [creating, setCreating] = useState(false);
  const [shown, setShown] = useState<Shown | null>(null);
  const [name, state] = section ? ["mailbox-search", "mailbox-status"] : ["search", "status"];
  const importOf = section ? undefined : filters.get("import");
  const chosenDomain = domain ?? (section ? undefined : filters.get("domain"));
  const query = {
    customer,
    reseller,
    domain: chosenDomain,
    import: importOf,
    search: filters.get(name),
    status: filters.choice(state, MAILBOX_STATUS.map(([value]) => value)),
  };
  const list = useList(
    "/api/v1/mailboxes",
    // Shared mailboxes have a page of their own.
    sent({ ...query, kind: "person" }),
    { refresh: (rows) => (rows.some((row) => row.pending && !row.moving) ? 3000 : rows.some((row) => row.moving) ? 15_000 : null) },
  );
  const filtered = Boolean(filters.get(name) || filters.get(state) || importOf || (chosenDomain && !domain));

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
              Import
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
        columns={[
          { header: "Address", cell: (row) => <LinkTo to="mailbox" id={row.id}>{row.address}</LinkTo> },
          { header: "Name", cell: (row) => row.display_name || "–" },
          !own && !customer && { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
          { header: "Storage", cell: (row) => <Storage box={row} /> },
          { header: "Status", cell: (row) => <MailboxBadge box={row} /> },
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
              {manage && (own ? " Create one for each person who gets an address, or import many from a file." : " Create one, or import many from a file.")}
            </p>
          )
        }
      />
      {creating && (
        <CreateMailbox
          domains={domains}
          domain={domain}
          close={() => setCreating(false)}
          created={(result) => {
            setShown(result);
            void list.reload();
          }}
        />
      )}
      {shown && <PasswordShown {...shown} close={() => setShown(null)} />}
    </Screen>
  );
}

export function Storage({ box }: { box: Mailbox }) {
  if (typeof box.used_bytes !== "number") return <>{bytes(box.quota_bytes)}, not measured yet</>;
  const share = box.used_bytes / box.quota_bytes;
  return (
    <span className="block min-w-36 tabular-nums">
      {bytes(box.used_bytes)} of {bytes(box.quota_bytes)}
      <Progress className="mt-1.5 h-1.5" tone={share >= 0.9 ? "error" : "default"} value={share} max={1} aria-label="Used storage" />
    </span>
  );
}

function CreateMailbox({ domains, domain, close, created }: {
  domains: ActiveDomains;
  domain?: string;
  close: () => void;
  /** With the password if somebody has to be told. */
  created: (shown: Shown | null) => void;
}) {
  const notify = useNotice();
  const attempt = useAttempt();
  const [made] = useState(newPassword);
  return (
    <FormDialog
      title="Create mailbox"
      submit="Create mailbox"
      close={close}
      action={async (data) => {
        const { password, generated } = chosenPassword(data, made);
        const size = optional(data, "size");
        const address = typedAddress(data);
        const box = await api("post", "/api/v1/mailboxes", {
          body: {
            address,
            password,
            display_name: optional(data, "display_name"),
            quota_bytes: size ? fromGigabytes(size) : undefined,
            aliases: addressesIn(text(data, "aliases")),
            allowed: chosenUses(data),
          },
          idempotencyKey: attempt.keyFor({ address, password }),
        });
        notify(`${box.address} was created. It works in a few seconds.`);
        created(generated ? { address: box.address, password } : null);
      }}
    >
      {(fields) =>
        domains.loading ? (
          <Loading />
        ) : domains.allowed && domains.rows.length === 0 ? (
          <NoDomain />
        ) : (
          <>
            <AddressField label="Email address" domains={domains} fixed={domain} error={fields.address} />
            <Field label="Name" name="display_name" placeholder="Asha Sen" hint="Receivers see it next to the address." error={fields.display_name} maxLength={200} />
            <PasswordChoice error={fields.password} />
            <Field
              label="Size in GB"
              name="size"
              type="number"
              min="0.01"
              step="0.01"
              inputMode="decimal"
              hint="Leave it empty for 1 GB. The subscription limits the size."
              error={fields.quota_bytes}
            />
            <Disclosure title="More settings" className="rounded-lg bg-transparent">
              <div className="space-y-5">
                <Field label="Aliases" name="aliases" placeholder="info orders" hint="Further names in the same domain, separated by spaces. Their mail arrives in this mailbox." error={fields.aliases} />
                <AllowedFields allowed={{ imap: true, pop3: false, manage_sieve: true, sending: true }} />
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
