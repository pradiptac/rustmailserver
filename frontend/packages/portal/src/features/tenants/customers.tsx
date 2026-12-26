"use client";

import { Plus } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { ExportButton } from "../../components/export";
import { optional, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SearchFilter, SelectFilter } from "../../components/table";
import { Screen, StatusBadge } from "../../components/ui";
import { api } from "../../lib/api";
import { date } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button } from "../../ui/button";
import { STATUS as SUBSCRIPTION_STATUS } from "../billing/parts";
import { known, options, TENANT_STATUS } from "./labels";
import { ResellerSelect } from "./reseller-select";
import { ContactFields } from "./tenant-dialogs";
import { TenantState } from "./tenant-status";

function CreateCustomer({ reseller, close, done }: { reseller?: string; close: () => void; done: () => unknown }) {
  const me = useMe();
  const notify = useNotice();
  const router = useRouter();
  const links = useLinks();
  return (
    <FormDialog title="New customer" submit="Create customer" close={close} action={async (data) => {
      const created = await api("post", "/api/v1/customers", {
        body: {
          name: text(data, "name"),
          contact_email: optional(data, "contact_email"),
          contact_phone: optional(data, "contact_phone"),
          reseller: reseller ?? optional(data, "reseller"),
        },
      });
      notify(`${created.name} was created.`);
      if (links.customer) router.push(links.customer(created.id));
      else await done();
    }}>
      {(fields) => (
        <>
          <ContactFields fields={fields} />
          {!reseller && (me.tenant.kind === "platform" || me.tenant.kind === "master") && (
            <ResellerSelect
              name="reseller"
              label="Belongs to this reseller"
              hint={me.tenant.kind === "platform" ? "Leave it empty for a direct customer of the platform." : "Leave it empty for a customer of your own."}
              required={false}
              error={fields.reseller}
            />
          )}
        </>
      )}
    </FormDialog>
  );
}

/** With `reseller` only its direct customers, with `section` as a part of a page. */
export function CustomerList({ reseller, section }: { reseller?: string; section?: boolean }) {
  const me = useMe();
  const filters = useFilters();
  const [creating, setCreating] = useState(false);
  const prefix = section ? "customers-" : "";
  const query = {
    reseller,
    search: filters.get(`${prefix}search`),
    status: filters.choice(`${prefix}status`, known(TENANT_STATUS)),
  };
  const list = useList("/api/v1/customers", query);
  return (
    <Screen title="Customers" section={section} actions={
      <>
        {!section && <ExportButton path="/api/v1/customers/export" query={query} />}
        {may(me, "customers:manage") && (
          <Button variant={section ? "outline" : "default"} onClick={() => setCreating(true)}>
            <Plus aria-hidden />
            New customer
          </Button>
        )}
      </>
    }>
      <FilterBar>
        <SearchFilter filters={filters} name={`${prefix}search`} label="Search customers" />
        <SelectFilter filters={filters} name={`${prefix}status`} label="Status" options={options(TENANT_STATUS)} />
      </FilterBar>
      <DataTable
        list={list}
        label="Customers"
        empty="No customers found. A customer is a company or a person with domains and mailboxes."
        columns={[
          { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.id}>{row.name}</LinkTo> },
          !reseller && me.tenant.kind !== "reseller" && {
            header: "Reseller",
            cell: (row) =>
              row.reseller_name ? <LinkTo to="reseller" id={row.reseller}>{row.reseller_name}</LinkTo> : me.tenant.kind === "platform" ? <span className="text-muted-foreground">Direct</span> : "–",
          },
          may(me, "billing:read") && {
            header: "Plan",
            cell: (row) =>
              row.subscription_state ? (
                <span className="inline-flex flex-wrap items-center gap-2 max-sm:justify-end">
                  {row.plan_name}
                  {row.subscription_state !== "active" && <StatusBadge value={row.subscription_state} map={SUBSCRIPTION_STATUS} />}
                </span>
              ) : (
                <span className="text-muted-foreground">No subscription</span>
              ),
          },
          { header: "Since", cell: (row) => <span className="whitespace-nowrap tabular-nums">{date(row.created_at)}</span> },
          { header: "Status", cell: (row) => <TenantState of={row} /> },
        ]}
      />
      {creating && <CreateCustomer reseller={reseller} close={() => setCreating(false)} done={list.reload} />}
    </Screen>
  );
}
