import type { Me } from "../lib/api-types";
import { ROLES } from "../lib/roles";
import { PageHeader } from "./ui";

/** In place of a page that the person may not open. The API would refuse all of it. */
export function Forbidden({ page, me }: { page: { label: string; permission: boolean }; me: Me }) {
  const staff = me.role === "RESELLER_STAFF" || me.role === "CUSTOMER_STAFF";
  return (
    <>
      <PageHeader title={page.label} />
      <div className="alert alert-soft block max-w-prose">
        {staff ? (
          <p>
            You have no permission for this page. Ask an administrator of {me.tenant_name ?? "your company"}: they can open it, and they
            decide under “Staff” what you may do.
          </p>
        ) : page.permission ? (
          <p>This page is not a part of your role ({ROLES[me.role]}). Ask whoever invited you if you need another role.</p>
        ) : (
          <p>This page does not exist for {me.tenant_name ?? "your account"}. Your provider can tell you more, see “Support”.</p>
        )}
      </div>
    </>
  );
}
