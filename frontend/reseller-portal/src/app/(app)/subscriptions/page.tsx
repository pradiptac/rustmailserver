import type { Metadata } from "next";
import { Subscriptions } from "@resellermail/portal/features/billing/subscriptions";

export const metadata: Metadata = { title: "Subscriptions" };

export default function Page() {
  return <Subscriptions />;
}
