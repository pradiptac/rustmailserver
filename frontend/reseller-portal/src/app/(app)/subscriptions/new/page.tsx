import type { Metadata } from "next";
import { OrderSubscription } from "@resellermail/portal/features/billing/order";

export const metadata: Metadata = { title: "New subscription" };

export default function Page() {
  return <OrderSubscription />;
}
