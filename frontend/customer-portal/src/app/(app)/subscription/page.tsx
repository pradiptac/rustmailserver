import type { Metadata } from "next";
import { MySubscription } from "@resellermail/portal/features/billing/my-subscription";

export const metadata: Metadata = { title: "Subscription" };

export default function Page() {
  return <MySubscription />;
}
