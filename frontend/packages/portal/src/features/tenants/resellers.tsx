"use client";

import { Plus } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { optional, Select, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SearchFilter, SelectFilter } from "../../components/table";
import { Screen } from "../../components/ui";
import { api } from "../../lib/api";
import type { ResellerKind } from "../../lib/api-types";
import { money, number } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button } from "../../ui/button";
import { KINDS, known, options, TENANT_STATUS } from "./labels";
import { ResellerSelect } from "./reseller-select";
import { ContactFields } from "./tenant-dialogs";
import { TenantState } from "./tenant-status";

/** `parent`: a master above it, already known. */
function CreateReseller({ parent, close, done }: { parent?: string; close: () => void; done: () => unknown }) {
  const me = useMe();
  const notify = useNotice();
  const router = useRouter();
  const links = useLinks();
  const platform = me.tenant.kind === "platform";
  const [kind, setKind] = useState<ResellerKind>("reseller");
  return (
    <FormDialog title="New reseller" submit="Create reseller" close={close} action={async (data) => {
      const created = await api("post", "/api/v1/resellers", {
        body: {
          kind,
          name: text(data, "name"),
          contact_email: optional(data, "contact_email"),
          contact_phone: optional(data, "contact_phone"),
          parent: parent ?? optional(data, "parent"),
        },
      });
      notify(`${created.name} was created. Invite its first administrator next.`);
      if (links.reseller) router.push(links.reseller(created.id));
      else await done();
    }}>
      {(fields) => (
        <>
          <ContactFields fields={fields} />
          {platform && !parent && (
            <>
              <Select label="Level" value={kind} hint={kind === "master" ? "Has customers, and resellers of its own below it." : "Has customers."} error={fields.kind} onChange={(event) => setKind(event.target.value as ResellerKind)}>
                <option value="reseller">{KINDS.reseller}</option>
                <option value="master">{KINDS.master}</option>
              </Select>
              {kind === "reseller" && (
                <ResellerSelect name="parent" label="Below this master reseller" hint="Leave it empty for a reseller that buys from the platform." mastersOnly required={false} error={fields.parent} />
              )}
            </>
          )}
        </>
      )}
    </FormDialog>
  );
}

/** With `section` a part of a page instead of a page of its own. */
export function ResellerList({ parent, section }: { parent?: string; section?: boolean }) {
  const me = useMe();
  const filters = useFilters();
  const [creating, setCreating] = useState(false);
  const prefix = section ? "resellers-" : "";
  const list = useList("/api/v1/resellers", {
    parent,
    search: filters.get(`${prefix}search`),
    status: filters.choice(`${prefix}status`, known(TENANT_STATUS)),
  });
  const button = may(me, "resellers:manage") && (parent || me.tenant.kind !== "reseller") && (
    <Button variant={section ? "outline" : "default"} onClick={() => setCreating(true)}>
      <Plus aria-hidden />
      New reseller
    </Button>
  );
  return (
    <Screen title="Resellers" section={section} actions={button}>
      <FilterBar>
        <SearchFilter filters={filters} name={`${prefix}search`} label="Search resellers" />
        <SelectFilter filters={filters} name={`${prefix}status`} label="Status" options={options(TENANT_STATUS)} />
      </FilterBar>
      <DataTable
        list={list}
        label="Resellers"
        empty="No resellers found. A reseller sells mail to its own customers, at its own prices and under its own brand."
        columns={[
          { header: "Reseller", cell: (row) => <LinkTo to="reseller" id={row.id}>{row.name}</LinkTo> },
          me.tenant.kind === "platform" && !parent && {
            header: "Level",
            cell: (row) => (row.parent_name ? `Below ${row.parent_name}` : KINDS[row.kind]),
          },
          { header: "Customers", right: true, cell: (row) => number(row.customers) },
          may(me, "billing:read") && {
            header: "Wallet",
            right: true,
            cell: (row) => (row.balance_minor == null ? "–" : money(row.balance_minor)),
          },
          { header: "Status", cell: (row) => <TenantState of={row} /> },
        ]}
      />
      {creating && <CreateReseller parent={parent} close={() => setCreating(false)} done={list.reload} />}
    </Screen>
  );
}
