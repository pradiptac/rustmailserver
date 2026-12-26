"use client";

import { Plus } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Field, optional, text } from "../../components/form";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SearchFilter, SelectFilter } from "../../components/table";
import { Screen } from "../../components/ui";
import { api } from "../../lib/api";
import { date } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button } from "../../ui/button";
import { CustomerSelect } from "../tenants/customer-select";
import { useIsCustomer, type Within } from "./parts";
import { DomainBadge } from "./states";
import type { Domain } from "../../lib/api-types";

const STATUS = [
  ["pending", "Not set up yet"],
  ["being_prepared", "Being prepared"],
  ["verified", "Being set up"],
  ["active", "In use"],
  ["suspended", "Suspended"],
  ["deleting", "Being deleted"],
] as const;

export function DomainList({ customer, reseller, section }: Omit<Within, "domain">) {
  const own = useIsCustomer();
  const manage = may(useMe(), "domains:manage");
  const filters = useFilters();
  const [adding, setAdding] = useState(false);
  const [name, state] = section ? ["domain-search", "domain-status"] : ["search", "status"];
  const status = filters.choice(state, STATUS.map(([value]) => value));
  const list = useList(
    "/api/v1/domains",
    {
      customer,
      reseller,
      search: filters.get(name),
      status: status === "being_prepared" ? undefined : status,
      being_prepared: status === "being_prepared" || undefined,
      problems: filters.get(state) === "problems" || undefined,
    },
    { refresh: (rows) => (rows.some((row) => row.status === "deleting" || row.status === "verified") ? 5000 : rows.some((row) => row.being_prepared || row.moving) ? 15_000 : null) },
  );
  const add = manage && (
    <Button onClick={() => setAdding(true)}>
      <Plus className="size-4" aria-hidden />
      Add domain
    </Button>
  );
  const filtered = filters.get(name) || filters.get(state);

  return (
    <Screen
      title="Domains"
      hint={own ? "The part after the @ of your email addresses. Open a domain to see what is left to do." : "The part after the @ of the customers' email addresses."}
      section={section}
      actions={add}
    >
      <FilterBar>
        <SearchFilter filters={filters} name={name} label="Search domains" />
        <SelectFilter filters={filters} name={state} label="Status" options={[...STATUS, ["problems", "DNS problems"]]} />
      </FilterBar>
      <DataTable<Domain>
        list={list}
        label="Domains"
        columns={[
          {
            header: "Domain",
            cell: (row) => (
              <>
                <LinkTo to="domain" id={row.id}>{row.name}</LinkTo>
                {row.main_domain && <span className="block text-sm font-normal text-muted-foreground">Second name of {row.main_domain.name}</span>}
              </>
            ),
          },
          !own && !customer && { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
          { header: "Status", cell: (row) => <DomainBadge domain={row} /> },
          { header: "Mailboxes", right: true, cell: (row) => row.mailboxes },
          { header: "Added", cell: (row) => date(row.created_at) },
        ]}
        empty={
          filtered ? (
            <p>No domain matches these filters.</p>
          ) : (
            <p>
              {own
                ? "To get addresses such as you@your-company.com, first add the domain your-company.com. We then show you, step by step, what to do."
                : "There is no domain yet. After you add one, its page shows what the owner has to do."}
            </p>
          )
        }
      />
      {adding && <AddDomain customer={customer} close={() => setAdding(false)} />}
    </Screen>
  );
}

function AddDomain({ customer, close }: { customer?: string; close: () => void }) {
  const own = useIsCustomer();
  const links = useLinks();
  const router = useRouter();
  return (
    <FormDialog
      title="Add domain"
      submit="Add domain"
      close={close}
      action={async (data) => {
        // Many people copy the address of their website.
        const name = text(data, "name").trim().replace(/^https?:\/\//i, "").replace(/^www\./i, "").replace(/\/.*$/, "");
        const domain = await api("post", "/api/v1/domains", {
          body: { name, customer: customer ?? optional(data, "customer") },
        });
        if (links.domain) router.push(links.domain(domain.id));
      }}
    >
      {(fields) => (
        <>
          {!own && !customer && <CustomerSelect name="customer" error={fields.customer} />}
          <Field
            label="Domain"
            name="name"
            placeholder="your-company.com"
            autoCapitalize="none"
            autoComplete="off"
            spellCheck={false}
            hint={own ? "A domain that you own already; it is not bought here." : "A domain that the customer owns already."}
            error={fields.name}
            required
          />
          <p className="text-sm text-muted-foreground">
            Adding it changes nothing yet: a website and existing email go on as before.
          </p>
        </>
      )}
    </FormDialog>
  );
}
