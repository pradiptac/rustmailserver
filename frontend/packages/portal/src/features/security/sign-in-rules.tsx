"use client";

import { useMe } from "../../components/shell";
import { PageHeader } from "../../components/ui";
import { useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { MailboxRules } from "../mail/mailbox-rules";
import { useIsCustomer } from "../mail/parts";
import { PortalRules } from "./portal-rules";

const Part = ({ title, hint }: { title: string; hint: string }) => (
  <div className="space-y-1">
    <h2 className="text-lg font-semibold tracking-tight">{title}</h2>
    <p className="max-w-prose text-sm text-muted-foreground">{hint}</p>
  </div>
);

/** Both kinds of sign-in of one customer: the mailboxes of everybody, and the portal of the few who manage them. */
export function SignInRules({ customer }: { customer: string }) {
  const me = useMe();
  const links = useLinks();
  const own = useIsCustomer();
  return (
    <div className="space-y-8">
      {may(me, "mailboxes:read") && (
        <section className="space-y-4">
          <Part title="Mailboxes" hint="How the owners of mailboxes sign in, in webmail, on phones and in mail programs." />
          <MailboxRules
            customer={customer}
            // In the portals above, the list of mailboxes is on the page of the customer.
            list={(only) => (own ? `${links.mailboxes}?only=${only}` : `${links.customer?.(customer)}?tab=mail&mailbox-only=${only}`)}
          />
        </section>
      )}
      {may(me, "users:read") && (
        <section className="space-y-4">
          <Part
            title={own ? "This portal" : "Its portal"}
            hint={`How people sign in who look after mailboxes, domains and ${me.billing_elsewhere ? "staff" : "invoices"} ${own ? "here" : "of this customer"}. Most owners of mailboxes have no such account.`}
          />
          <PortalRules of={{ kind: "customer", id: customer }} />
        </section>
      )}
    </div>
  );
}

/** The own rules of whoever is signed in. */
export function OwnSignInRules() {
  const { tenant } = useMe();
  return (
    <>
      <PageHeader title="Sign-in rules" hint={tenant.kind === "customer" ? "Who needs more than a password, and from where people may sign in." : "How you and your colleagues sign in to this portal. The rules of a customer are on its page."} />
      {tenant.kind === "customer" ? <SignInRules customer={tenant.id ?? ""} /> : <PortalRules of={{ kind: "reseller", id: tenant.id ?? "" }} />}
    </>
  );
}
