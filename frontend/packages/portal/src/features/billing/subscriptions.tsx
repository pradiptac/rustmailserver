"use client";

import { PageHeader } from "../../components/ui";

export function Subscriptions(props: { customer?: string; reseller?: string; section?: boolean }) {
  return <PageHeader title="Subscriptions" hint={Object.values(props).join(" ")} />;
}

export function SubscriptionDetails(props: { id: string }) {
  return <PageHeader title="Subscription" hint={Object.values(props).join(" ")} />;
}
