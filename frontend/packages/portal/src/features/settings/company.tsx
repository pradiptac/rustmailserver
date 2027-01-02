"use client";

import { ErrorAlert, Field, SubmitButton, text, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Card, Loaded, PageHeader } from "../../components/ui";
import { api } from "../../lib/api";
import type { OwnTenant } from "../../lib/api-types";
import { may } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { PasswordHelp } from "../mail/password-help";
import { BillingProfile } from "../billing/billing-profile";

function ContactForm({ tenant, saved }: { tenant: OwnTenant; saved: (tenant: OwnTenant) => void }) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    saved(
      await api("patch", "/api/v1/me/tenant", {
        body: { contact_email: text(data, "contact_email").trim(), contact_phone: text(data, "contact_phone").trim() },
      }),
    );
  });
  return (
    <form method="post" onSubmit={onSubmit} className="max-w-xl space-y-4">
      <ErrorAlert>{message}</ErrorAlert>
      <div className="text-sm">
        <p className="text-muted-foreground">Name</p>
        <p className="mt-0.5 font-medium break-words">{tenant.name}</p>
        <p className="mt-1 text-muted-foreground">Only {tenant.direct ? "the platform" : "your provider"} can change it.</p>
      </div>
      <Field label="Contact email" name="contact_email" type="email" defaultValue={tenant.contact_email ?? ""} error={fields.contact_email} />
      <Field label="Contact phone" name="contact_phone" type="tel" defaultValue={tenant.contact_phone ?? ""} error={fields.contact_phone} />
      <SubmitButton pending={pending} small>Save contact</SubmitButton>
    </form>
  );
}

/** Contact and billing address of one's own organization. Only for its administrators. */
export function CompanyData() {
  const me = useMe();
  const found = useApi("/api/v1/me/tenant");
  const notify = useNotice();
  return (
    <>
      <PageHeader title="Company" hint={me.direct && !me.billing_elsewhere ? "How we reach you, and the address on your invoices." : me.direct ? "How we reach you." : "How your provider reaches you."} />
      <Loaded from={found}>
        {(tenant) => (
          <>
            <Card title="Contact">
              <ContactForm
                tenant={tenant}
                saved={(next) => {
                  found.set(next);
                  notify("The contact was saved.");
                }}
              />
            </Card>
            {tenant.kind === "customer" && <PasswordHelp customer={tenant.id} />}
            {/* Only whoever buys from the platform gets invoices from it. */}
            {tenant.direct && !me.billing_elsewhere && may(me, "billing:read") && <BillingProfile id={tenant.id} />}
          </>
        )}
      </Loaded>
    </>
  );
}
