"use client";

import { useState } from "react";
import { useMe } from "../../components/shell";
import { Tabs } from "../../components/tabs";
import { DetailHeader, DetailPage, gone, Loaded } from "../../components/ui";
import { date } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi, useList } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { BillingProfile } from "../billing/billing-profile";
import { Invoices } from "../billing/invoices";
import { Payments } from "../billing/payments";
import { Prices } from "../billing/prices";
import { Subscriptions } from "../billing/subscriptions";
import { AliasList } from "../mail/alias-list";
import { DomainList } from "../mail/domain-list";
import { ForwarderList } from "../mail/forwarder-list";
import { MailRulesOf } from "../mail/mail-rules";
import { MailLists } from "../mail/lists";
import { MailboxList } from "../mail/mailbox-list";
import { PasswordHelp } from "../mail/password-help";
import { SharedMailboxes } from "../mail/shared-mailboxes";
import { AuditLog } from "../security/audit-log";
import { UsageOf } from "../usage/usage";
import { AllowCustomerSending, BlockCustomerSending } from "../abuse/block";
import { CustomerSendingBlocked } from "../abuse/sending";
import { SignInRules } from "../security/sign-in-rules";
import { CustomerPlan } from "../selling/customer-plan";
import { FirstAdministrator } from "../selling/first-administrator";
import { Stops } from "../selling/stops";
import { Overview } from "./overview";
import { StaffList } from "./staff";
import { CloseTenant, EditTenant, EraseCustomer, MoveCustomer, RestoreTenant, SuspendTenant } from "./tenant-dialogs";
import { TenantState } from "./tenant-status";

/** Everything about one customer, for whoever sells to it or stands above. */
export function CustomerDetails({ id }: { id: string }) {
  const me = useMe();
  const links = useLinks();
  const customer = useApi("/api/v1/customers/{id}", { path: { id } });
  const [open, setOpen] = useState<"edit" | "move" | "suspend" | "restore" | "close" | "block" | "allow" | "erase" | null>(null);
  // Only what the platform sold itself has its documents and payments.
  const papers = useList("/api/v1/invoices", me.billing_elsewhere && !me.opened && may(me, "billing:read") && customer.data && !customer.data.reseller ? { customer: id, limit: 1 } : null);
  const old = papers.rows.length > 0;
  const dialog = { close: () => setOpen(null), done: customer.reload };
  const back = links.customers ? { href: links.customers, label: "Customers" } : undefined;
  // After its data was erased, nothing about it can be changed.
  const manage = may(me, "customers:manage") && !customer.data?.erase_requested_at;
  // A reseller cannot give a customer away: there is nobody in its reach.
  const move = manage && (me.tenant.kind === "platform" || me.tenant.kind === "master");
  if (!customer.data || gone(customer.error)) return <DetailPage kind="Customer" back={back} from={customer}>{() => null}</DetailPage>;
  const data = customer.data;
  const of = { kind: "customer", data } as const;
  const seller = data.reseller ? data.reseller === me.tenant.id : me.tenant.kind === "platform" && !me.opened;
  const billing = may(me, "billing:read");
  const elsewhere = me.billing_elsewhere;
  return (
    <>
      <DetailHeader name={data.name} back={back}>
        {me.tenant.kind === "platform" && may(me, "abuse:manage") && data.status !== "closed" && (
          <Button variant="outline" onClick={() => setOpen(data.sending_blocked_at ? "allow" : "block")}>
            {data.sending_blocked_at ? "Allow sending" : "Block sending"}
          </Button>
        )}
        {manage && (
          <>
            <Button variant="outline" onClick={() => setOpen("edit")}>Change</Button>
            {move && data.status !== "closed" && <Button variant="outline" onClick={() => setOpen("move")}>Move</Button>}
            {data.status === "active" ? (
              <Button variant="outline" onClick={() => setOpen("suspend")}>Suspend</Button>
            ) : (
              <Button onClick={() => setOpen("restore")}>{data.status === "closed" ? "Reopen" : "Restore"}</Button>
            )}
            {data.status !== "closed" && <Button variant="destructive" onClick={() => setOpen("close")}>Close</Button>}
            {data.status === "closed" && me.tenant.kind === "platform" && (
              <Button variant="destructive" onClick={() => setOpen("erase")}>Erase data</Button>
            )}
          </>
        )}
      </DetailHeader>
      <Loaded from={customer}>{() => null}</Loaded>
      {data.erase_requested_at && (
        <Alert role="status">
          {data.erased_at
            ? `The personal data of this customer was erased on ${date(data.erased_at)}. Invoices and payments stay.`
            : "The personal data of this customer is being erased. This takes a few minutes."}
        </Alert>
      )}
      {data.status !== "closed" && <CustomerSendingBlocked since={data.sending_blocked_at} />}
      <Tabs label={data.name} tabs={[
        {
          id: "overview",
          label: "Overview",
          content: (
            <>
              {data.status !== "closed" && <FirstAdministrator of={{ kind: "customer", id }} name={data.name} />}
              <Overview items={[
                  ["Status", <TenantState key="status" of={data} />],
                  // The API does not tell support staff of an opened customer who its reseller is.
                  me.tenant.kind !== "reseller" && (!!data.reseller_name || !me.opened) && [
                    "Reseller",
                    data.reseller_name ? <LinkTo key="reseller" to="reseller" id={data.reseller}>{data.reseller_name}</LinkTo> : "Direct customer",
                  ],
                  data.external_id && ["Number in your portal", data.external_id],
                  ["Contact email", data.contact_email],
                  ["Contact phone", data.contact_phone],
                  ["Customer since", date(data.created_at)],
              ]} />
              {may(me, "mailboxes:manage") && data.status !== "closed" && <PasswordHelp customer={id} />}
              {elsewhere && <CustomerPlan customer={data} changed={customer.reload} />}
              {elsewhere && !me.opened && <Stops of={of} changed={customer.reload} />}
              {billing && !elsewhere && <Subscriptions customer={id} section closed={data.status === "closed"} />}
            </>
          ),
        },
        may(me, "domains:read") && { id: "domains", label: "Domains", content: <DomainList customer={id} section /> },
        may(me, "mailboxes:read") && {
          id: "mail",
          label: "Mailboxes",
          content: (
            <>
              <MailboxList customer={id} section />
              <SharedMailboxes customer={id} section />
              <MailLists customer={id} section />
              <AliasList customer={id} section />
              <ForwarderList customer={id} section />
            </>
          ),
        },
        (may(me, "mailboxes:read") || may(me, "users:read")) && data.status !== "closed" && { id: "sign-in-rules", label: "Sign-in rules", content: <SignInRules customer={id} /> },
        may(me, "mailboxes:read") && data.status !== "closed" && { id: "mail-rules", label: "Mail rules", content: <MailRulesOf customer={id} /> },
        may(me, "users:read") && { id: "staff", label: "Staff", content: <StaffList scope={{ kind: "customer", id }} section /> },
        // What was sold here before stays readable, if there is anything.
        billing && elsewhere && !me.opened && old && {
          id: "billing",
          label: "Old bills",
          content: (
            <>
              <Invoices customer={id} section />
              <Payments customer={id} section />
              <BillingProfile id={id} />
            </>
          ),
        },
        billing && !elsewhere && (seller || !data.reseller) && {
          id: "billing",
          label: "Billing",
          content: (
            <>
              {seller && <Prices customer={id} section />}
              {/* Only what the platform sells itself has its tax documents and payments. */}
              {!data.reseller && (
                <>
                  <BillingProfile id={id} />
                  <Invoices customer={id} section />
                  <Payments customer={id} section />
                </>
              )}
            </>
          ),
        },
        !me.opened && { id: "usage", label: "Usage", content: <UsageOf kind="customer" id={id} /> },
        may(me, "audit:read") && { id: "history", label: "History", content: <AuditLog customer={id} section /> },
      ]} />
      {open === "edit" && <EditTenant of={of} {...dialog} />}
      {open === "move" && <MoveCustomer customer={data} {...dialog} />}
      {open === "suspend" && <SuspendTenant of={of} {...dialog} />}
      {open === "restore" && <RestoreTenant of={of} {...dialog} />}
      {open === "block" && <BlockCustomerSending customer={data} {...dialog} />}
      {open === "allow" && <AllowCustomerSending customer={data} {...dialog} />}
      {open === "erase" && <EraseCustomer customer={data} {...dialog} />}
      {open === "close" && <CloseTenant of={of} {...dialog} />}
    </>
  );
}
