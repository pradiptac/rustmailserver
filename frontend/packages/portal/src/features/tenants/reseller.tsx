"use client";

import { useState } from "react";
import { useMe } from "../../components/shell";
import { Tabs } from "../../components/tabs";
import { DetailHeader, DetailPage, gone, Loaded } from "../../components/ui";
import { date, money, number } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { Button } from "../../ui/button";
import { BillingProfile } from "../billing/billing-profile";
import { Invoices } from "../billing/invoices";
import { Payments } from "../billing/payments";
import { Prices } from "../billing/prices";
import { Statement } from "../billing/statement";
import { DomainList } from "../mail/domain-list";
import { AuditLog } from "../security/audit-log";
import { UsageOf } from "../usage/usage";
import { CustomerList } from "./customers";
import { KINDS } from "./labels";
import { PortalRules } from "../security/portal-rules";
import { Overview } from "./overview";
import { ResellerBrand } from "./reseller-brand";
import { ResellerList } from "./resellers";
import { StaffList } from "./staff";
import { CloseTenant, EditTenant, RestoreTenant, SuspendTenant } from "./tenant-dialogs";
import { TenantState } from "./tenant-status";

/** Everything about one reseller, for the master above it and the platform. */
export function ResellerDetails({ id }: { id: string }) {
  const me = useMe();
  const links = useLinks();
  const reseller = useApi("/api/v1/resellers/{id}", { path: { id } });
  const [open, setOpen] = useState<"edit" | "suspend" | "restore" | "close" | null>(null);
  const dialog = { close: () => setOpen(null), done: reseller.reload };
  const back = links.resellers ? { href: links.resellers, label: "Resellers" } : undefined;
  if (!reseller.data || gone(reseller.error)) return <DetailPage kind="Reseller" back={back} from={reseller}>{() => null}</DetailPage>;
  const data = reseller.data;
  const of = { kind: "reseller", data } as const;
  const platform = me.tenant.kind === "platform";
  const seller = data.parent ? data.parent === me.tenant.id : platform;
  const billing = may(me, "billing:read");
  return (
    <>
      <DetailHeader name={data.name} back={back}>
        {may(me, "resellers:manage") && data.id !== me.tenant.id && (
          <>
            <Button variant="outline" onClick={() => setOpen("edit")}>Change</Button>
            {data.status === "active" ? (
              <Button variant="outline" onClick={() => setOpen("suspend")}>Suspend</Button>
            ) : (
              <Button onClick={() => setOpen("restore")}>{data.status === "closed" ? "Reopen" : "Restore"}</Button>
            )}
            {data.status !== "closed" && <Button variant="destructive" onClick={() => setOpen("close")}>Close</Button>}
          </>
        )}
      </DetailHeader>
      <Loaded from={reseller}>{() => null}</Loaded>
      <Tabs label={data.name} tabs={[
        {
          id: "overview",
          label: "Overview",
          content: (
            <>
              <Overview items={[
                  ["Status", <TenantState key="status" of={data} />],
                  platform && ["Level", KINDS[data.kind]],
                  data.parent_name && ["Below", <LinkTo key="parent" to="reseller" id={data.parent}>{data.parent_name}</LinkTo>],
                  ["Open customers", number(data.customers)],
                  data.balance_minor != null && ["Wallet", <LinkTo key="wallet" to="wallet" id={id}>{money(data.balance_minor)}</LinkTo>],
                  ["Contact email", data.contact_email],
                  ["Contact phone", data.contact_phone],
                  ["Reseller since", date(data.created_at)],
              ]} />
              {may(me, "branding:manage") && <ResellerBrand id={id} name={data.name} />}
            </>
          ),
        },
        may(me, "customers:read") && { id: "customers", label: "Customers", content: <CustomerList reseller={id} section /> },
        data.kind === "master" && { id: "resellers", label: "Resellers", content: <ResellerList parent={id} section /> },
        may(me, "users:read") && { id: "staff", label: "Staff", content: <StaffList scope={{ kind: "reseller", id }} section /> },
        may(me, "users:read") && data.status !== "closed" && { id: "sign-in-rules", label: "Sign-in rules", content: <PortalRules of={{ kind: "reseller", id }} /> },
        may(me, "domains:read") && { id: "domains", label: "Domains", content: <DomainList reseller={id} section /> },
        billing && (seller || platform) && {
          id: "billing",
          label: "Billing",
          content: (
            <>
              {seller && <Prices reseller={id} section />}
              {!data.parent && (
                <>
                  <BillingProfile id={id} />
                  <Invoices reseller={id} section />
                  <Payments reseller={id} section />
                </>
              )}
              <Statement reseller={id} section />
            </>
          ),
        },
        may(me, "customers:read") && { id: "usage", label: "Usage", content: <UsageOf kind="reseller" id={id} /> },
        may(me, "audit:read") && { id: "history", label: "History", content: <AuditLog reseller={id} section /> },
      ]} />
      {open === "edit" && <EditTenant of={of} {...dialog} />}
      {open === "suspend" && <SuspendTenant of={of} {...dialog} />}
      {open === "restore" && <RestoreTenant of={of} {...dialog} />}
      {open === "close" && <CloseTenant of={of} {...dialog} />}
    </>
  );
}
