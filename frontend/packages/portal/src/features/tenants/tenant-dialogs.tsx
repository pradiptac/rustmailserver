"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, Field, optional, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { api } from "../../lib/api";
import type { Customer, Reseller } from "../../lib/api-types";
import { ApiFailure } from "../../lib/session";
import { REASONS } from "../mail/states";
import { SuspendDialog, type SuspendChoice } from "../mail/suspend-dialog";
import { ResellerSelect } from "./reseller-select";

/** A customer or a reseller, as the shared dialogs need it. */
export type Tenant = { kind: "customer"; data: Customer } | { kind: "reseller"; data: Reseller };
type DialogProps = { of: Tenant; close: () => void; done: () => unknown };

const where = (of: Tenant) => ({ path: { id: of.data.id } });

/** The own number of whoever sells, which finds the customer again. Only the platform has it. */
const useNumbered = (present?: string | null) => {
  const me = useMe();
  return me.tenant.kind === "platform" && (me.billing_elsewhere || Boolean(present));
};
const TAKEN = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
/** The API answers with the ID of whoever has the number. People need the name. */
export async function named<T>(kind: Tenant["kind"], request: Promise<T>): Promise<T> {
  try {
    return await request;
  } catch (error) {
    const id = error instanceof ApiFailure ? error.fields.external_id : undefined;
    if (!(error instanceof ApiFailure) || !id || !TAKEN.test(id)) throw error;
    const path = { id };
    const other = await (kind === "customer" ? api("get", "/api/v1/customers/{id}", { path }) : api("get", "/api/v1/resellers/{id}", { path })).catch(() => null);
    throw new ApiFailure(error.status, error.code, error.message, { ...error.fields, external_id: `${other?.name ?? `Another ${kind}`} has this number already.` });
  }
}

export function ContactFields({ of, fields }: {
  of?: { external_id?: string | null; name: string; contact_email?: string | null; contact_phone?: string | null };
  fields: Record<string, string>;
}) {
  const numbered = useNumbered(of?.external_id);
  return (
    <>
      <Field label="Name" name="name" defaultValue={of?.name} error={fields.name} maxLength={200} autoComplete="off" required />
      <Field label="Contact email (optional)" name="contact_email" type="email" defaultValue={of?.contact_email ?? ""} error={fields.contact_email} maxLength={254} autoComplete="off" />
      <Field label="Contact phone (optional)" name="contact_phone" type="tel" defaultValue={of?.contact_phone ?? ""} error={fields.contact_phone} maxLength={50} autoComplete="off" />
      {numbered && <Field label="Number in your portal (optional)" name="external_id" defaultValue={of?.external_id ?? ""} hint="The one under which your other portal knows it, without spaces. Each can be used once." error={fields.external_id} maxLength={100} autoComplete="off" autoCapitalize="none" spellCheck={false} />}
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
        external_id: data.has("external_id") ? (optional(data, "external_id") ?? null) : undefined,
      };
      await named(of.kind, of.kind === "customer"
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
  const elsewhere = useMe().billing_elsewhere;
  // Whoever has not paid is blocked in another way then, which ends by paying.
  const choices = elsewhere ? (CHOICES[of.kind].slice(1) as unknown as typeof CHOICES.customer) : CHOICES[of.kind];
  return (
    <SuspendDialog title={`Suspend ${of.data.name}?`} submit={`Suspend ${of.kind}`} choices={choices} close={close} action={async (reason) => {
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
  const elsewhere = useMe().billing_elsewhere;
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
          ? elsewhere ? `Its users can sign in again. ${closed ? "It has no plan any more: give it one, and mail works again too." : "Mail works again too, unless it has not paid or has no plan."}` : "Its users can sign in again. Mail works again too, unless a bill is unpaid or there is no subscription."
          : `Its users and those of its customers can sign in again.${elsewhere && closed ? " It has no total any more: give it one." : ""}`}
      </p>
    </FormDialog>
  );
}

export function CloseTenant({ of, close, done }: DialogProps) {
  const notify = useNotice();
  const elsewhere = useMe().billing_elsewhere;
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
          <li>{elsewhere ? "Its plan ends now." : "Its subscription ends now. What was paid for the rest of the period is lost."}</li>
          <li>Nobody can sign in, read or send mail. Incoming mail is still stored.</li>
          <li>Domains, mailboxes and mail are kept. If you reopen the customer, it needs a new {elsewhere ? "plan" : "subscription"}.</li>
        </ul>
      ) : (
        <ul className="list-disc space-y-1 pl-5">
          <li>Nobody of this reseller can sign in any more.</li>
          {elsewhere && <li>Its total ends now.</li>}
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
            {me.billing_elsewhere ? (
              <>
                <li>Its mail goes on working.</li>
                <li>If its plan is a share of a total, it comes out of the total of the new reseller from now on. That one needs as much left, or nothing is moved.</li>
              </>
            ) : (
              <>
                <li>Its mail goes on working, and what was paid stays paid.</li>
                <li>The new seller must offer the plan of the customer. Its prices apply from the next renewal.</li>
              </>
            )}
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
