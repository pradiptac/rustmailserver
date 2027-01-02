"use client";

import { FormDialog } from "../../components/dialog";
import { TextArea, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SearchFilter, SelectFilter } from "../../components/table";
import { Tabs } from "../../components/tabs";
import { Badge, PageHeader, StatusBadge } from "../../components/ui";
import { known, options, TENANT_STATUS } from "./labels";
import { api } from "../../lib/api";
import type { SupportGrant, SupportName } from "../../lib/api-types";
import { dateTime } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { closeCustomer, forgetEnd, isSupport, openCustomer, useSupport } from "../../lib/support";
import { useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Alert } from "../../ui/alert";
import { Button, buttonLook } from "../../ui/button";
import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { useEffect, useState } from "react";

/** Support staff open a customer here. Administrators see who opened what. */
export function SupportAccess() {
  return isSupport(useMe()) ? <Names /> : (
    <>
      <PageHeader title="Support access" hint="Who looked at which customer for support, and why. Customers and their resellers read the reason in their audit log." />
      <Grants />
    </>
  );
}

function Names() {
  const { ended } = useSupport();
  // The sentence belongs to this visit only.
  useEffect(() => () => void forgetEnd(), []);
  return (
    <>
      <PageHeader title="Support access" hint="Here are names only. To see more of a customer, open it and say why. It then stays open for an hour, and you can change nothing." />
      <div role="alert" className={ended ? "" : "sr-only"}>
        {ended && <Alert tone="warning">{ended} To go on, open the customer again and give a reason.</Alert>}
      </div>
      <Tabs label="Support access" tabs={[
        { id: "customers", label: "Customers", content: <Customers /> },
        { id: "resellers", label: "Resellers", content: <Resellers /> },
        { id: "opened", label: "What you opened", content: <Grants /> },
      ]} />
    </>
  );
}

function Customers() {
  const filters = useFilters();
  const reseller = filters.get("reseller");
  const [opening, setOpening] = useState<SupportName | null>(null);
  const { opened } = useSupport();
  const links = useLinks();
  const list = useList("/api/v1/support/customers", {
    reseller,
    search: filters.get("search"),
    status: filters.choice("status", known(TENANT_STATUS)),
  });
  return (
    <>
      <FilterBar>
        <SearchFilter filters={filters} label="Search customers" />
        <SelectFilter filters={filters} name="status" label="Status" options={options(TENANT_STATUS)} />
        {reseller && (
          <Button variant="outline" size="sm" className="whitespace-normal wrap-anywhere" onClick={() => filters.set("reseller", "")}>
            Only customers of {list.rows[0]?.reseller_name ?? "one reseller"}: show all
          </Button>
        )}
      </FilterBar>
      <DataTable
        list={list}
        label="Customers"
        empty="No customer has this name."
        columns={[
          { header: "Customer", cell: (row) => row.name },
          { header: "Reseller", cell: (row) => row.reseller_name ?? <span className="text-muted-foreground">Direct</span> },
          { header: "Status", cell: (row) => <StatusBadge value={row.status} map={TENANT_STATUS} /> },
          {
            header: "Open",
            actions: true,
            cell: (row) =>
              opened?.customer === row.id && links.customer ? (
                <Link href={links.customer(row.id)} className={buttonLook({ variant: "outline", size: "sm" })}>Go to customer<span className="sr-only"> {row.name}</span></Link>
              ) : row.status === "closed" ? "" : (
                <Button variant="outline" size="sm" onClick={() => setOpening(row)}>
                  Open customer<span className="sr-only"> {row.name}</span>
                </Button>
              ),
          },
        ]}
      />
      {opening && <Open customer={opening} close={() => setOpening(null)} />}
    </>
  );
}

function Open({ customer, close }: { customer: SupportName; close: () => void }) {
  const elsewhere = useMe().billing_elsewhere;
  const { opened } = useSupport();
  const enter = useEnter();
  return (
    <FormDialog title={`Open ${customer.name}?`} submit="Open customer" close={close} action={async (data) => {
      const grant = await api("post", "/api/v1/support-grants", { body: { customer_id: customer.id, reason: text(data, "reason") } });
      // It worked, so whatever this says changes nothing.
      if (opened) await api("delete", "/api/v1/support-grants/{id}", { path: { id: opened.id } }).catch(() => undefined);
      enter(grant, true);
    }}>
      {(fields) => (
        <>
          <p>
            For an hour you see domains, mailboxes, staff, {elsewhere ? "the plan" : "bills"} and the audit log of this customer. You can also look up who wrote to whom,
            and who signed in to a mailbox, when and from where. Each such look is recorded in its audit log.
          </p>
          <p>
            You see no subjects, no contents of mail and no passwords, and you can change nothing.
          </p>
          {opened && <p>Your access to {opened.name} ends with that.</p>}
          <TextArea
            label="Why do you open it?"
            name="reason"
            error={fields.reason}
            hint={`The customer${customer.reseller_name ? ` and ${customer.reseller_name}` : ""} can read this in the audit log, with the time. 10 to 500 characters.`}
            placeholder="For example: Ticket 4711, mail to info@example.com does not arrive"
            minLength={10}
            maxLength={500}
            required
          />
        </>
      )}
    </FormDialog>
  );
}

function useEnter() {
  const router = useRouter();
  const links = useLinks();
  return (grant: SupportGrant, fresh: boolean) => {
    openCustomer(grant, fresh);
    if (links.customer) router.push(links.customer(grant.customer));
  };
}

function Resellers() {
  const filters = useFilters();
  const page = usePathname();
  const list = useList("/api/v1/support/resellers", { search: filters.get("name") });
  return (
    <>
      <FilterBar>
        <SearchFilter filters={filters} name="name" label="Search resellers" />
      </FilterBar>
      <DataTable
        list={list}
        label="Resellers"
        empty="No reseller has this name."
        columns={[
          { header: "Reseller", cell: (row) => row.name },
          { header: "Above it", cell: (row) => row.reseller_name ?? <span className="text-muted-foreground">The platform</span> },
          { header: "Status", cell: (row) => <StatusBadge value={row.status} map={TENANT_STATUS} /> },
          {
            header: "Customers",
            actions: true,
            cell: (row) => (
              <Link href={`${page}?reseller=${row.id}`} className={buttonLook({ variant: "outline", size: "sm" })}>Show customers<span className="sr-only"> of {row.name}</span></Link>
            ),
          },
        ]}
      />
    </>
  );
}

function State({ grant }: { grant: SupportGrant }) {
  if (grant.open) return <Badge tone="info">Open until {dateTime(grant.expires_at).split(", ").pop()}</Badge>;
  return <>{grant.ended_at ? `Ended ${dateTime(grant.ended_at)}` : "Ended after an hour"}</>;
}

/** Own ones, or for administrators all. */
function Grants() {
  const mine = isSupport(useMe());
  const { opened } = useSupport();
  const enter = useEnter();
  const [ending, setEnding] = useState<SupportGrant | null>(null);
  const notify = useNotice();
  const list = useList("/api/v1/support-grants", {}, { refresh: (rows) => (rows.some((row) => row.open) ? 15_000 : 60_000) });
  return (
    <>
      <DataTable
        list={list}
        label="Customers opened for support"
        empty={mine ? "You have not opened a customer yet." : "No customer was opened for support yet."}
        columns={[
          { header: "Customer", cell: (row) => (mine ? row.customer_name : <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo>) },
          !mine && { header: "Opened by", cell: (row) => <LinkTo to="user" id={row.user}>{row.user_name ?? "Somebody"}</LinkTo> },
          { header: "Reason", cell: (row) => <span className="break-words whitespace-pre-line">{row.reason}</span> },
          { header: "Opened", cell: (row) => <span className="whitespace-nowrap tabular-nums">{dateTime(row.created_at)}</span> },
          { header: "State", cell: (row) => <State grant={row} /> },
          {
            header: "Actions",
            actions: true,
            cell: (row) => row.open && (
              <span className="inline-flex flex-wrap justify-end gap-2 sm:flex-nowrap">
                {mine && opened?.id !== row.id && (
                  <Button variant="outline" size="sm" onClick={() => enter(row, false)}>Go on<span className="sr-only"> with {row.customer_name}</span></Button>
                )}
                <Button variant="outline" size="sm" onClick={() => setEnding(row)}>End now<span className="sr-only">: {row.customer_name}</span></Button>
              </span>
            ),
          },
        ]}
      />
      {ending && (
        <FormDialog title={`End the access to ${ending.customer_name}?`} submit="End access" close={() => setEnding(null)} action={async () => {
          await api("delete", "/api/v1/support-grants/{id}", { path: { id: ending.id } });
          closeCustomer(ending.id);
          await list.reload();
          notify(`The access to ${ending.customer_name} has ended.`);
        }}>
          <p>{mine ? "You then see" : `${ending.user_name ?? "This person"} then sees`} only the name of the customer again. To go on, a new reason is needed.</p>
        </FormDialog>
      )}
    </>
  );
}
