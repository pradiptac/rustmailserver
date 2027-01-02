import { ExternalLink } from "lucide-react";
import Link from "next/link";
import type { Viewer } from "../lib/support";
import { Alert } from "../ui/alert";
import { buttonLook } from "../ui/button";
import { PageHeader } from "./ui";

/*
 * Another portal can sell what we deliver. Then it has the orders, prices and bills, and this one
 * says where they are. `me.selling_portal_url` is missing if the operator has not named the
 * address, and for whoever buys from a reseller: that one has its own way to bill.
 */

/** "subscription" stands for a price and a period. What somebody else sells is only a plan here. */
export const planWord = (me: Viewer) => (me.billing_elsewhere ? "plan" : "subscription");

/** To the portal where the plan is bought, or to whoever sells it. */
export function ManageBilling({ me, small }: { me: Viewer; small?: boolean }) {
  const look = buttonLook({ variant: "outline", size: small ? "sm" : "default" });
  if (me.selling_portal_url) {
    return (
      <a href={me.selling_portal_url} target="_blank" rel="noopener" className={look}>
        <ExternalLink aria-hidden />
        Manage plan and billing
        <span className="sr-only">(opens in a new tab)</span>
      </a>
    );
  }
  // The platform asks nobody: its own operator has the other portal.
  return me.tenant.kind === "platform" ? null : <Link href="/support" className={look}>Ask your provider</Link>;
}

/** In place of a page that only whoever sells needs. */
export function BillingMoved({ label, me }: { label: string; me: Viewer }) {
  const platform = me.tenant.kind === "platform";
  const here = `Here you see your ${me.tenant.kind === "customer" ? "plan and how much of it is used" : "total and what is left of it"}.`;
  return (
    <>
      <PageHeader title={label} />
      <Alert tone="info" className="max-w-prose" action={<ManageBilling me={me} small />}>
        <p className="font-medium">This is no longer in this portal.</p>
        <p>
          {platform
            ? "Your other portal sells and bills: orders, prices, payments and renewals are there. Here you give plans to customers and totals to resellers."
            : me.selling_portal_url
              ? `You order, pay and renew in the portal where you buy. ${here}`
              : `Your provider tells you how to order and pay. ${here}`}
        </p>
        <p>Mail goes on as before.</p>
      </Alert>
    </>
  );
}

/** Above a page with old papers. */
export const FromBefore = ({ me }: { me: Viewer }) => (
  <Alert tone="info" action={<ManageBilling me={me} small />}>
    This is from the time before billing moved to {me.tenant.kind === "platform" ? "your other portal" : "another place"}. Nothing new is added here.
  </Alert>
);
