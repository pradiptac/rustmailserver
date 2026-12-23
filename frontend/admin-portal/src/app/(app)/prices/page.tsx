import type { Metadata } from "next";
import { Prices } from "@resellermail/portal/features/billing/prices";

export const metadata: Metadata = { title: "Prices" };

export default function Page() {
  return <Prices />;
}
