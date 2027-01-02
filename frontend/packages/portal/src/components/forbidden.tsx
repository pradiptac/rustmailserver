import Link from "next/link";
import { ROLES } from "../lib/roles";
import { isSupport, type Viewer } from "../lib/support";
import { Alert } from "../ui/alert";
import { buttonLook } from "../ui/button";
import { BillingMoved } from "./billing-elsewhere";
import { PageHeader } from "./ui";

/** In place of a page that the person may not open. The API would refuse all of it. */
export function Forbidden({ page, me, support }: {
  page: { label: string; permission: boolean; opens: boolean; moved: boolean };
  me: Viewer;
  /** Where support staff open a customer. */
  support?: string;
}) {
  if (page.moved) return <BillingMoved label={page.label} me={me} />;
  const staff = me.role === "RESELLER_STAFF" || me.role === "CUSTOMER_STAFF";
  return (
    <>
      <PageHeader title={page.label} />
      <Alert className="max-w-prose">
        {me.opened ? (
          <p>Support staff cannot see this page. You see only what belongs to {me.opened.name}, the customer that you opened.</p>
        ) : page.opens && support ? (
          <>
            <p>
              Support staff see data of a customer only after they opened it and gave a reason. If you just reloaded the page, or opened it
              in a new tab, open the customer once more.
            </p>
            <p><Link href={support} className={buttonLook({ variant: "outline", size: "sm" })}>Open a customer</Link></p>
          </>
        ) : staff ? (
          <p>
            You have no permission for this page. Ask an administrator of {me.tenant_name ?? "your company"}: they can open it, and they
            decide under “Staff” what you may do.
          </p>
        ) : page.permission || isSupport(me) ? (
          <p>This page is not a part of your role ({ROLES[me.role]}). Ask whoever invited you if you need another role.</p>
        ) : (
          <p>This page does not exist for {me.tenant_name ?? "your account"}. Your provider can tell you more, see “Support”.</p>
        )}
      </Alert>
    </>
  );
}
