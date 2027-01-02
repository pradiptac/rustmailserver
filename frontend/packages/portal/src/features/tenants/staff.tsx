"use client";

import { UserPlus } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Field, Select, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SearchFilter, SelectFilter } from "../../components/table";
import { Badge, Loaded, Screen, StatusBadge } from "../../components/ui";
import { api } from "../../lib/api";
import type { GrantableRole, Me, Role } from "../../lib/api-types";
import { date } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may, ROLES } from "../../lib/roles";
import { useApi, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button } from "../../ui/button";
import { known, options, scopeQuery, USER_STATUS, type Scope } from "./labels";

const ROLE_HINTS: Record<Exclude<Role, "CUSTOMER_ADMIN">, string> = {
  SUPER_ADMIN: "Can do everything on the platform.",
  SUPPORT_AGENT: "Sees names, and one customer for an hour after giving a reason. Changes nothing.",
  MASTER_RESELLER: "Manages the customers, resellers, staff, prices and brand.",
  RESELLER_ADMIN: "Manages the customers, staff, prices and brand.",
  RESELLER_STAFF: "Sees customers, domains and mailboxes. You choose what else.",
  CUSTOMER_STAFF: "Sees nothing at first. You choose what this person may do.",
};
/** If another portal sells, nobody has prices here. */
const WITHOUT_PRICES: Partial<typeof ROLE_HINTS> = {
  MASTER_RESELLER: "Manages the customers, resellers, staff and brand, and who gets how much of the total.",
  RESELLER_ADMIN: "Manages the customers, staff and brand, and who gets how much of the total.",
};
/** What a role is for, next to its name in a choice. */
export const roleHint = (role: Role, me: Me) =>
  // Below a reseller, that one orders and pays. The platform has both kinds of customers.
  role !== "CUSTOMER_ADMIN"
    ? (me.billing_elsewhere && WITHOUT_PRICES[role]) || ROLE_HINTS[role]
    : me.tenant.kind === "platform"
      ? me.billing_elsewhere ? "Manages domains, mailboxes and staff." : "Manages domains, mailboxes and staff, and the subscription if the customer buys from the platform."
      : me.tenant.kind === "customer" && me.direct && !me.billing_elsewhere
        ? "Manages domains, mailboxes, staff and the subscription."
        : "Manages domains, mailboxes and staff.";

function Invite({ scope, close, done }: { scope?: Scope; close: () => void; done: () => unknown }) {
  const me = useMe();
  const notify = useNotice();
  const router = useRouter();
  const links = useLinks();
  const roles = useApi("/api/v1/roles", { query: scopeQuery(scope) });
  const [role, setRole] = useState<Role | "">("");
  // The first would be the most powerful one. Whoever can give only one has nothing to choose.
  const chosen = role || (roles.data?.length === 1 ? roles.data[0]?.role : undefined);
  const more = (all: GrantableRole[]) => (all.find((entry) => entry.role === chosen)?.permissions.length ?? 0) > 0;
  return (
    <FormDialog title="Invite someone" submit="Send invitation" close={close} action={async (data) => {
      if (!chosen) return false;
      const user = await api("post", "/api/v1/users", {
        body: {
          display_name: text(data, "display_name"),
          email: text(data, "email").trim(),
          role: chosen,
          tenant: scope ? await tenantOf(scope) : { kind: me.tenant.kind, id: me.tenant.id },
        },
      });
      const next = more(roles.data ?? []) && links.user;
      notify(`${user.email} gets an email with a link to choose a password.${next ? " Now choose what this person may do." : ""}`);
      if (next) router.push(next(user.id));
      else await done();
    }}>
      {(fields) => (
        <Loaded from={roles}>
          {(all) =>
            all.length === 0 ? (
              <p>You cannot give any role here.</p>
            ) : (
              <>
                <Field label="Name" name="display_name" error={fields.display_name} maxLength={100} autoComplete="off" required />
                <Field label="Email" name="email" type="email" error={fields.email} maxLength={254} autoComplete="off" hint="The address to sign in with." required />
                <Select label="Role" value={chosen ?? ""} error={fields.role} required hint={chosen ? roleHint(chosen, me) : "Choose what this person is there for."} onChange={(event) => setRole(event.target.value as Role)}>
                  {!chosen && <option value="" disabled>Choose a role</option>}
                  {all.map((entry) => <option key={entry.role} value={entry.role}>{ROLES[entry.role]}</option>)}
                </Select>
              </>
            )
          }
        </Loaded>
      )}
    </FormDialog>
  );
}

/** The API wants to know whether a reseller is a master. */
async function tenantOf({ kind, id }: Scope) {
  if (kind === "customer") return { kind, id };
  return { kind: (await api("get", "/api/v1/resellers/{id}", { path: { id } })).kind, id };
}

const ROLE_NAMES = Object.entries(ROLES);

/**
 * People who can sign in: everybody in reach, or with `scope` those of one
 * reseller or customer.
 */
export function StaffList({ scope, section }: { scope?: Scope; section?: boolean }) {
  const me = useMe();
  const filters = useFilters();
  const [inviting, setInviting] = useState(false);
  const prefix = section ? "staff-" : "";
  const list = useList("/api/v1/users", {
    ...scopeQuery(scope),
    search: filters.get(`${prefix}search`),
    status: filters.choice(`${prefix}status`, known(USER_STATUS)),
    role: filters.choice(`${prefix}role`, known(ROLES)),
  });
  return (
    <Screen
      title="Staff"
      section={section}
      hint={scope ? undefined : "Everybody who can sign in to a portal. People of a customer or reseller are invited on its page."}
      actions={may(me, "users:manage") && (
        <Button variant={section ? "outline" : "default"} onClick={() => setInviting(true)}>
          <UserPlus aria-hidden />
          Invite someone
        </Button>
      )}
    >
      <FilterBar>
        <SearchFilter filters={filters} name={`${prefix}search`} label="Search name or address" />
        {!scope && <SelectFilter filters={filters} name="role" label="Role" options={ROLE_NAMES} />}
        <SelectFilter filters={filters} name={`${prefix}status`} label="Status" options={options(USER_STATUS)} />
      </FilterBar>
      <DataTable
        list={list}
        label="Staff"
        empty="Nobody found. Invite the first person: they get an email with a link to choose a password."
        columns={[
          { header: "Name", cell: (row) => <span className="wrap-anywhere sm:inline-block sm:min-w-28"><LinkTo to="user" id={row.id}>{row.display_name}</LinkTo></span> },
          { header: "Email", cell: (row) => <span className="break-all sm:inline-block sm:min-w-48">{row.email}</span> },
          !scope && {
            header: "Belongs to",
            cell: (row) => (
              <LinkTo to={row.tenant.kind === "customer" ? "customer" : "reseller"} id={row.tenant.id}>
                {row.tenant_name ?? "Platform"}
              </LinkTo>
            ),
          },
          { header: "Role", cell: (row) => ROLES[row.role] },
          { header: "Two-step sign-in", cell: (row) => (row.mfa_enabled ? <Badge tone="success">On</Badge> : <Badge>Off</Badge>) },
          { header: "Last sign-in", cell: (row) => <span className="whitespace-nowrap tabular-nums">{row.last_sign_in_at ? date(row.last_sign_in_at) : "Never"}</span> },
          { header: "Status", cell: (row) => <StatusBadge value={row.status} map={USER_STATUS} /> },
        ]}
      />
      {inviting && <Invite scope={scope} close={() => setInviting(false)} done={list.reload} />}
    </Screen>
  );
}
