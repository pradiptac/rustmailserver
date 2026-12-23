import type { Metadata } from "next";
import { PaymentRequests } from "@resellermail/portal/features/billing/payments";

export const metadata: Metadata = { title: "Payment requests" };

export default function Page() {
  return <PaymentRequests />;
}
