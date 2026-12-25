"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { api } from "../../lib/api";
import type { Customer, Reseller } from "../../lib/api-types";
import { REASONS } from "../mail/states";
import { SuspendDialog, type SuspendChoice } from "../mail/suspend-dialog";
import { ResellerSelect } from "./reseller-select";

/** A customer or a reseller, as the shared dialogs need it. */
export type Tenant = { kind: "customer"; data: Customer } | { kind: "reseller"; data: Reseller };
type DialogProps = { of: Tenant; close: () => void; done: () => unknown };

const where = (of: Tenant) => ({ path: { id: of.data.id } });

export function ContactFields({ of, fields }: {
  of?: { name: string; contact_email?: string | null; contact_phone?: string | null };
  fields: Record<string, string>;
}) {
  return (
    <>
      <Field label="Name" name="name" defaultValue={of?.name} error={fields.name} maxLength={200} autoComplete="off" required />
      <Field label="Contact email (optional)" name="contact_email" type="email" defaultValue={of?.contact_email ?? ""} error={fields.contact_email} maxLength={254} autoComplete="off" />
      <Field label="Contact phone (optional)" name="contact_phone" type="tel" defaultValue={of?.contact_phone ?? ""} error={fields.contact_phone} maxLength={50} autoComplete="off" />
    </>
  );
}

export function EditTenant({ of, close, done }: DialogProps) {
  const notify = useNotice();
  return (
    <FormDialog title={`Change ${of.data.name}`} submit="Save changes" close={close} action={async (data) => {
      const body = {
        name: text(data, "name"),
        contact_email: text(data, "contact_email").trim(),
        contact_phone: text(data, "contact_phone").trim(),
      };
      await (of.kind === "customer"
        ? api("patch", "/api/v1/customers/{id}", { ...where(of), body })
        : api("patch", "/api/v1/resellers/{id}", { ...where(of), body }));
      await done();
      notify("Your changes were saved.");
    }}>
      {(fields) => <ContactFields of={of.data} fields={fields} />}
    </FormDialog>
  );
}

const STORED = "Nobody can read or send mail. Incoming mail is still stored.";
const PORTAL_ONLY = "Its people, customers and resellers cannot sign in to the portal.";
const CHOICES: Record<Tenant["kind"], readonly [SuspendChoice, ...SuspendChoice[]]> = {
  customer: [
    ["billing", REASONS.billing, STORED],
    ["abuse", REASONS.abuse, "Nobody can read or send mail. Incoming mail is refused, and forwarding stops."],
    ["admin", REASONS.admin, STORED],
  ],
  reseller: [
    ["billing", REASONS.billing, PORTAL_ONLY],
    ["abuse", REASONS.abuse, PORTAL_ONLY],
    ["admin", REASONS.admin, PORTAL_ONLY],
  ],
};

export function SuspendTenant({ of, close, done }: DialogProps) {
  const notify = useNotice();
  return (
    <SuspendDialog title={`Suspend ${of.data.name}?`} submit={`Suspend ${of.kind}`} choices={CHOICES[of.kind]} close={close} action={async (reason) => {
      await (of.kind === "customer"
        ? api("post", "/api/v1/customers/{id}/suspend", { ...where(of), body: { reason } })
        : api("post", "/api/v1/resellers/{id}/suspend", { ...where(of), body: { reason } }));
      await done();
      notify(`${of.data.name} is suspended.`);
    }}>
      <p>
        {of.kind === "customer"
          ? "Its people cannot sign in to the portal. Nothing is deleted, and you can restore it at any time."
          : "The mail of its customers goes on working, but nobody can create mailboxes for them. Nothing is deleted, and you can restore it at any time."}
      </p>
    </SuspendDialog>
  );
}

export function RestoreTenant({ of, close, done }: DialogProps) {
  const notify = useNotice();
  const closed = of.data.status === "closed";
  return (
    <FormDialog title={`${closed ? "Reopen" : "Restore"} ${of.data.name}?`} submit={`${closed ? "Reopen" : "Restore"} ${of.kind}`} close={close} action={async () => {
      await (of.kind === "customer"
        ? api("post", "/api/v1/customers/{id}/restore", where(of))
        : api("post", "/api/v1/resellers/{id}/restore", where(of)));
      await done();
      notify(`${of.data.name} is active again.`);
    }}>
      <p>
        {of.kind === "customer"
          ? "Its users can sign in again. Mail works again too, unless a bill is unpaid or there is no subscription."
          : "Its users and those of its customers can sign in again."}
      </p>
    </FormDialog>
  );
}

export function CloseTenant({ of, close, done }: DialogProps) {
  const notify = useNotice();
  return (
    <FormDialog title={`Close ${of.data.name}?`} submit={`Close ${of.kind}`} danger close={close} action={async () => {
      await (of.kind === "customer"
        ? api("post", "/api/v1/customers/{id}/close", where(of))
        : api("post", "/api/v1/resellers/{id}/close", where(of)));
      await done();
      notify(`${of.data.name} is closed.`);
    }}>
      {of.kind === "customer" ? (
        <ul className="list-disc space-y-1 pl-5">
          <li>Its subscription ends now. What was paid for the rest of the period is lost.</li>
          <li>Nobody can sign in, read or send mail. Incoming mail is still stored.</li>
          <li>Domains, mailboxes and mail are kept. If you reopen the customer, it needs a new subscription.</li>
        </ul>
      ) : (
        <ul className="list-disc space-y-1 pl-5">
          <li>Nobody of this reseller can sign in any more.</li>
          <li>It must not have open customers or resellers. Close or move them first.</li>
          <li>Its data is kept, and you can reopen it.</li>
        </ul>
      )}
    </FormDialog>
  );
}

/** Gives a customer to another reseller, or to the platform. */
export function MoveCustomer({ customer, close, done }: { customer: Customer; close: () => void; done: () => unknown }) {
  const me = useMe();
  const notify = useNotice();
  const platform = me.tenant.kind === "platform";
  const [direct, setDirect] = useState(false);
  return (
    <FormDialog title={`Move ${customer.name}`} submit="Move customer" close={close} action={async (data) => {
      await api("post", "/api/v1/customers/{id}/move", {
        path: { id: customer.id },
        body: { reseller: direct ? null : text(data, "reseller") },
      });
      await done();
      notify(`${customer.name} was moved.`);
    }}>
      {(fields) => (
        <>
          <ul className="list-disc space-y-1 pl-5">
            <li>
              {customer.reseller_name
                ? `${customer.reseller_name} loses access at once: to the customer, its users, domains, mailboxes and history.`
                : "The platform no longer sells to this customer directly."}
            </li>
            <li>Its mail goes on working, and what was paid stays paid.</li>
            <li>The new seller must offer the plan of the customer. Its prices apply from the next renewal.</li>
          </ul>
          {platform && customer.reseller && (
            <Checkbox label="Make it a direct customer of the platform" checked={direct} onChange={(event) => setDirect(event.target.checked)} />
          )}
          {!direct && <ResellerSelect name="reseller" label="New reseller" error={fields.reseller} />}
        </>
      )}
    </FormDialog>
  );
}

/** Second confirmation: whoever erases types the name. */
export function EraseCustomer({ customer, close, done }: { customer: Customer; close: () => void; done: () => unknown }) {
  const notify = useNotice();
  return (
    <FormDialog title={`Erase the data of ${customer.name}?`} submit="Erase for good" danger close={close} action={async (data) => {
      await api("post", "/api/v1/customers/{id}/erase", {
        path: { id: customer.id },
        body: { name: text(data, "name"), reason: text(data, "reason") },
      });
      await done();
      notify("The data is being erased. This takes a few minutes.");
    }}>
      {(fields) => (
        <>
          <p>Do this when the customer asks for it. It cannot be taken back, and the customer cannot be reopened.</p>
          <ul className="list-disc space-y-1 pl-5">
            <li>Its name, contact, users, their sign-ins and API keys go. In the history only what happened and when stays, without names.</li>
            <li>Invoices, payments and the address on them stay, because the law wants them kept.</li>
            <li>Its domains, mailboxes and forwarding addresses must be deleted before, and gone.</li>
            <li>Backups keep the data until they expire.</li>
            <li>If the customer wants a copy of the data, export it first. The operator does that with a command on the server.</li>
          </ul>
          <Field label="Name of the customer" name="name" hint={`Type “${customer.name}”, to be sure.`} error={fields.name} autoComplete="off" required />
          <Field label="Reason" name="reason" hint="10 to 500 characters. It stays in the history, so do not name anybody." error={fields.reason} minLength={10} maxLength={500} required />
        </>
      )}
    </FormDialog>
  );
}
