"use client";

import { Pencil, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { TextArea, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SearchFilter } from "../../components/table";
import { Badge, Loading, Screen } from "../../components/ui";
import { api } from "../../lib/api";
import type { Forwarder } from "../../lib/api-types";
import { words } from "../../lib/format";
import { LinkTo } from "../../lib/links";
import { may } from "../../lib/roles";
import { useAttempt, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button } from "../../ui/button";
import { CustomerSendingBlocked } from "../abuse/sending";
import { NoDomain } from "./mailbox-list";
import { AddressField, Destination, Webmail, addressesIn, typedAddress, useActiveDomains, useIsCustomer, type Within } from "./parts";

type Open = "create" | { edit: Forwarder } | { remove: Forwarder } | null;

export function ForwarderList({ customer, reseller, domain, section }: Within) {
  const own = useIsCustomer();
  const manage = may(useMe(), "mailboxes:manage");
  const filters = useFilters();
  const notify = useNotice();
  const [open, setOpen] = useState<Open>(null);
  const name = section ? "forwarding-search" : "search";
  const list = useList(
    "/api/v1/forwarders",
    // Lists have a page of their own.
    { kind: "forwarder", customer, reseller, domain, search: filters.get(name) },
    { refresh: (rows) => (rows.some((row) => row.moving) ? 15_000 : rows.some((row) => row.pending || row.status === "deleting") ? 3000 : null) },
  );
  const close = () => setOpen(null);

  return (
    <Screen
      title="Forwarding"
      hint={
        <>
          An address without a mailbox that passes its mail on to others, here or elsewhere. To forward the mail of a mailbox, with a copy
          that stays, its owner sets that up in <Webmail />. Mail to postmaster@ and abuse@, where others report problems with your mail,
          goes to the oldest mailbox of the domain until you choose another destination here.
        </>
      }
      section={section}
      actions={
        manage && (
          <Button onClick={() => setOpen("create")}>
            <Plus className="size-4" aria-hidden />
            Create forwarding
          </Button>
        )
      }
    >
      {!section && own && <CustomerSendingBlocked since={list.rows.find((row) => row.customer_sending_blocked_at)?.customer_sending_blocked_at} />}
      <FilterBar>
        <SearchFilter filters={filters} name={name} label="Search addresses" />
      </FilterBar>
      <DataTable<Forwarder>
        list={list}
        label="Forwarding"
        columns={[
          { header: "Address", cell: (row) => row.address },
          {
            header: "Goes to",
            cell: (row) => (
              <ul className="space-y-0.5">{row.destinations.map((to) => <Destination key={to} to={to} leftOut={row.left_out} className="break-all" />)}</ul>
            ),
          },
          !own && !customer && { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
          { header: "Status", cell: (row) => <State forwarder={row} /> },
          manage && {
                header: "Actions",
                actions: true,
                cell: (row) =>
                  row.status === "active" && !row.moving && (
                    <span className="flex justify-end gap-1">
                      <Button variant="ghost" size="icon" aria-label={`Change ${row.address}`} onClick={() => setOpen({ edit: row })}>
                        <Pencil className="size-4" aria-hidden />
                      </Button>
                      {!row.automatic && (
                        <Button variant="ghost" size="icon" aria-label={`Delete ${row.address}`} onClick={() => setOpen({ remove: row })}>
                          <Trash2 className="size-4" aria-hidden />
                        </Button>
                      )}
                    </span>
                  ),
              },
        ]}
        empty={
          filters.get(name) ? (
            <p>No forwarding address matches this search.</p>
          ) : (
            <p>There is no forwarding address yet. Create one to pass the mail of an address on, for example to a partner. To reach a team, create a list.</p>
          )
        }
      />
      {open === "create" && <CreateForwarder customer={customer} domain={domain} close={close} created={list.reload} />}
      {open && typeof open === "object" && "edit" in open && (
        <FormDialog
          title={`Change ${open.edit.address}`}
          submit="Save"
          close={close}
          action={async (data) => {
            await api("patch", "/api/v1/forwarders/{id}", {
              path: { id: open.edit.id },
              body: { destinations: addressesIn(text(data, "destinations")) },
            });
            notify(`${open.edit.address} was changed.`);
            await list.reload();
          }}
        >
          {(fields) => <Destinations value={open.edit.destinations} error={fields.destinations} />}
        </FormDialog>
      )}
      {open && typeof open === "object" && "remove" in open && (
        <FormDialog
          title={`Delete ${open.remove.address}?`}
          submit="Delete forwarding"
          danger
          close={close}
          action={async () => {
            await api("delete", "/api/v1/forwarders/{id}", { path: { id: open.remove.id } });
            await list.reload();
          }}
        >
          {/^(postmaster|abuse)@/.test(open.remove.address) ? (
            <p>Mail to {open.remove.address} then goes to the oldest mailbox of the domain again. Every domain needs this address.</p>
          ) : (
            <p>
              Mail to {open.remove.address} is then refused, and senders get an error. Mail that was passed on is not touched. This cannot be
              undone, but you can create the address again.
            </p>
          )}
        </FormDialog>
      )}
    </Screen>
  );
}

function State({ forwarder }: { forwarder: Forwarder }) {
  if (forwarder.status === "deleting") return <Badge>Being deleted</Badge>;
  if (forwarder.moving) {
    return (
      <span className="block space-y-1">
        <Badge tone="info">Being moved</Badge>
        <span className="block text-muted-foreground">Its domain is being moved. It can be changed again afterwards.</span>
      </span>
    );
  }
  // The only fault that whoever set it up can correct.
  if (forwarder.last_error === "invalid_input") {
    return (
      <span className="block space-y-1">
        <Badge tone="error">Not accepted</Badge>
        <span className="block text-muted-foreground">The mail server refuses a destination. Correct it.</span>
      </span>
    );
  }
  if (forwarder.last_error) return <Badge tone="warning">{words(forwarder.last_error)}, tried again</Badge>;
  if (forwarder.pending) return <Badge tone="info">Being set up</Badge>;
  if (forwarder.automatic) return <Badge tone="success">Active, made automatically</Badge>;
  return <Badge tone="success">Active</Badge>;
}

function Destinations({ value, error }: { value?: string[]; error?: string }) {
  return (
    <TextArea
      label="Send mail on to"
      name="destinations"
      defaultValue={value?.join("\n")}
      placeholder={"asha@example.com\nravi@example.com"}
      hint="One to five addresses, one in each line. Some receivers elsewhere refuse mail that is passed on, or treat it as spam."
      error={error}
      rows={4}
      required
    />
  );
}

function CreateForwarder({ customer, domain, close, created }: {
  customer?: string;
  domain?: string;
  close: () => void;
  created: () => Promise<void>;
}) {
  const domains = useActiveDomains(customer);
  const attempt = useAttempt();
  const notify = useNotice();
  return (
    <FormDialog
      title="Create forwarding"
      submit="Create forwarding"
      close={close}
      action={async (data) => {
        const body = { address: typedAddress(data), destinations: addressesIn(text(data, "destinations")) };
        const made = await api("post", "/api/v1/forwarders", { body, idempotencyKey: attempt.keyFor(body) });
        notify(`${made.address} was created.`);
        await created();
      }}
    >
      {(fields) =>
        domains.loading ? (
          <Loading />
        ) : domains.allowed && domains.rows.length === 0 ? (
          <NoDomain />
        ) : (
          <>
            <AddressField label="New address" domains={domains} fixed={domain} error={fields.address} />
            <Destinations error={fields.destinations} />
          </>
        )
      }
    </FormDialog>
  );
}
