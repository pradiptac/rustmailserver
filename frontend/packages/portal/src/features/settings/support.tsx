"use client";

import { Clock, ExternalLink, Mail, Phone } from "lucide-react";
import { ErrorAlert, Field, optional, SubmitButton, TextArea, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Card, Loaded, PageHeader } from "../../components/ui";
import { api } from "../../lib/api";
import type { SupportContact as Contact } from "../../lib/api-types";
import { useApi } from "../../lib/use-api";

const dial = (phone: string) => `tel:${phone.replace(/[^\d+]/g, "")}`;

function Ways({ contact }: { contact: Contact }) {
  const ways = [
    contact.email && ([Mail, "Email", <a key="email" className="link" href={`mailto:${contact.email}`}>{contact.email}</a>] as const),
    contact.phone && ([Phone, "Phone", <a key="phone" className="link" href={dial(contact.phone)}>{contact.phone}</a>] as const),
    contact.help_url &&
      ([ExternalLink, "Help pages", <a key="help" className="link" href={contact.help_url} target="_blank" rel="noopener noreferrer">{contact.help_url}<span className="sr-only"> (opens in a new tab)</span></a>] as const),
    contact.opening_hours && ([Clock, "Hours", <span key="hours" className="whitespace-pre-line">{contact.opening_hours}</span>] as const),
  ].filter((way) => way !== "" && way != null);
  return (
    <dl className="divide-y text-sm">
      {ways.map(([Icon, label, value]) => (
        // Only one element may stand between the list and its entries.
        <div key={label} className="relative py-3.5 pr-5 pl-13 sm:grid sm:grid-cols-[9rem_minmax(0,1fr)]">
          <dt className="text-muted-foreground">
            <Icon className="absolute top-3.5 left-5 size-4.5" aria-hidden />
            {label}
          </dt>
          <dd className="break-words">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Whom the person who is signed in can ask: whoever sells to them. */
export function SupportContact() {
  const found = useApi("/api/v1/me/support");
  const me = useMe();
  return (
    <>
      <PageHeader title="Support" hint="Whom you can ask if something does not work or you have a question." />
      <Loaded from={found}>
        {(seller) => (
          <Card title={seller.name} flush>
            {seller.contact && Object.values(seller.contact).some(Boolean) ? (
              <Ways contact={seller.contact} />
            ) : (
              <p className="p-5 text-sm">{seller.name} has not entered a contact here. Use the one from your contract{me.billing_elsewhere ? "" : " or your invoices"}.</p>
            )}
          </Card>
        )}
      </Loaded>
    </>
  );
}

function ContactForm({ contact, saved }: { contact: Contact; saved: (contact: Contact) => void }) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    saved(
      await api("put", "/api/v1/me/support-contact", {
        body: {
          email: optional(data, "email"),
          phone: optional(data, "phone"),
          help_url: optional(data, "help_url"),
          opening_hours: optional(data, "opening_hours"),
        },
      }),
    );
  });
  return (
    <form method="post" onSubmit={onSubmit} className="max-w-xl space-y-4">
      <ErrorAlert>{message}</ErrorAlert>
      <Field label="Email" name="email" type="email" defaultValue={contact.email ?? ""} error={fields.email} />
      <Field label="Phone" name="phone" type="tel" defaultValue={contact.phone ?? ""} error={fields.phone} hint="With the country code, such as +91 33 4000 1234." />
      <Field label="Help pages" name="help_url" type="url" placeholder="https://" defaultValue={contact.help_url ?? ""} error={fields.help_url} />
      <TextArea label="Opening hours" name="opening_hours" defaultValue={contact.opening_hours ?? ""} error={fields.opening_hours} maxLength={200} />
      <SubmitButton pending={pending} small>Save contact</SubmitButton>
    </form>
  );
}

/** What those who buy from the caller see under "Support". */
export function SupportContactForm() {
  const me = useMe();
  const found = useApi("/api/v1/me/support-contact");
  const notify = useNotice();
  return (
    <>
      <PageHeader
        title="Support contact"
        hint={me.tenant.kind === "reseller" ? "Your customers see this in their portal. What you leave empty is not shown." : "Your resellers and customers see this in their portals. What you leave empty is not shown."}
      />
      <Card>
        <Loaded from={found}>
          {(contact) => (
            <ContactForm
              contact={contact}
              saved={(next) => {
                found.set(next);
                notify("The support contact was saved.");
              }}
            />
          )}
        </Loaded>
      </Card>
    </>
  );
}
