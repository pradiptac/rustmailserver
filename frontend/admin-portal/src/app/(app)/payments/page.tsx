import type { Metadata } from "next";
import { Payments } from "@resellermail/portal/features/billing/payments";

export const metadata: Metadata = { title: "Payments" };

export default function Page() {
  return <Payments />;
}
