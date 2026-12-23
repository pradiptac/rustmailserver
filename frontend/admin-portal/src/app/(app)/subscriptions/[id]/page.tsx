import type { Metadata } from "next";
import { SubscriptionDetails } from "@resellermail/portal/features/billing/subscriptions";

export const metadata: Metadata = { title: "Subscription" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <SubscriptionDetails id={(await params).id} />;
}
