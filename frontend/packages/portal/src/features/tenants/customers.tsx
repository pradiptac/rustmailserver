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
import { Alert } from "../../ui/alert";
import { STATUS as SUBSCRIPTION_STATUS } from "../billing/parts";
import { AmountFields, amountsIn, leftOf } from "../selling/amounts";
import { PlanFields, planIn } from "../selling/customer-plan";
import { useTotal } from "../selling/total";
import { known, options, TENANT_STATUS } from "./labels";
import { ResellerSelect } from "./reseller-select";
import { ContactFields, named } from "./tenant-dialogs";
import { TenantState } from "./tenant-status";

/** The customer exists already if only its share was refused, so it is not created again. */
type Made = { id: string; name: string };

function CreateCustomer({ reseller, close, done }: { reseller?: string; close: () => void; done: () => unknown }) {
  const elsewhere = useMe().billing_elsewhere;
  const [chosen, setChosen] = useState<string | null>(null);
  const [made, setMade] = useState<Made | null>(null);
  const me = useMe();
  const notify = useNotice();
  const router = useRouter();
  const links = useLinks();
  const platform = me.tenant.kind === "platform";
  /** Out of whose total the share comes. Nobody's for a direct customer of the platform. */
  const seller = reseller ?? chosen ?? (platform ? null : me.tenant.id);
  // To the page of the customer that exists, also if its share has to wait.
  const leave = () => {
    close();
    if (made && links.customer) router.push(links.customer(made.id));
    else void done();
  };
  const { total, missing } = useTotal(elsewhere && !made ? seller : null);
  const [known, setKnown] = useState(total);
  if (total && total !== known) setKnown(total);
  return (
    <FormDialog title={made ? `Plan of ${made.name}` : "New customer"} submit={made ? "Try again" : "Create customer"} cancel={made ? "Later" : undefined} close={made ? leave : close} action={async (data) => {
      // What is wrong in these fields has to be known before anything is created.
      const share = elsewhere && seller && (text(data, "mailboxes") || text(data, "storage_gb")) ? amountsIn(data) : null;
      const plan = elsewhere && !seller ? planIn(data) : null;
      const created = made ?? await named("customer", api("post", "/api/v1/customers", {
        body: {
          name: text(data, "name"),
          contact_email: optional(data, "contact_email"),
          contact_phone: optional(data, "contact_phone"),
          reseller: reseller ?? optional(data, "reseller"),
          external_id: optional(data, "external_id"),
        },
      }));
      if (share || plan) {
        setMade({ id: created.id, name: created.name });
        const path = { id: created.id };
        if (share) await api("put", "/api/v1/customers/{id}/share", { path, body: share });
        if (plan) await api("put", "/api/v1/customers/{id}/plan", { path, body: plan });
      }
      notify(`${created.name} was created.`);
      if (links.customer) router.push(links.customer(created.id));
      else await done();
    }}>
      {(fields) => (
        <>
          {made && <Alert tone="info">{made.name} was created. Only what it gets was refused: correct it here, or do it later on its page.</Alert>}
          {!made && <ContactFields fields={fields} />}
          {!made && !reseller && (me.tenant.kind === "platform" || me.tenant.kind === "master") && (
            <ResellerSelect
              name="reseller"
              label="Belongs to this reseller"
              hint={me.tenant.kind === "platform" ? "Leave it empty for a direct customer of the platform." : "Leave it empty for a customer of your own."}
              required={false}
              error={fields.reseller}
              onChoose={(choice) => setChosen(choice?.id ?? null)}
            />
          )}
          {elsewhere && seller && (missing ? (
            <p className="text-muted-foreground">{seller === me.tenant.id ? "You have no total yet, so you cannot give the customer a share now." : "This reseller has no total yet, so the customer cannot get a share now."}</p>
          ) : known && (
            <fieldset className="space-y-3">
              <legend className="text-sm font-medium">Share of {seller === me.tenant.id ? "your total" : "the total of the reseller"}</legend>
              <p className="text-muted-foreground">Without one the customer cannot create mailboxes. You can also give it later.</p>
              <AmountFields key={seller} fields={fields} most={leftOf(known)} optional />
            </fieldset>
          ))}
          {elsewhere && !seller && may(me, "plans:assign") && <PlanFields fields={fields} none="No plan yet" />}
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
  const numbered = me.billing_elsewhere && me.tenant.kind === "platform" && !section;
  const list = useList("/api/v1/customers", { ...query, external_id: numbered ? filters.get("number") : undefined });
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
        {numbered && <SearchFilter filters={filters} name="number" label="Number in your portal" />}
        <SelectFilter filters={filters} name={`${prefix}status`} label="Status" options={options(TENANT_STATUS)} />
      </FilterBar>
      <DataTable
        list={list}
        label="Customers"
        empty="No customers found. A customer is a company or a person with domains and mailboxes."
        columns={[
          { header: "Customer", cell: (row) => <><LinkTo to="customer" id={row.id}>{row.name}</LinkTo>{row.external_id && <span className="block text-sm font-normal text-muted-foreground">{row.external_id}</span>}</> },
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
                <span className="text-muted-foreground">{me.billing_elsewhere ? "No plan" : "No subscription"}</span>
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
