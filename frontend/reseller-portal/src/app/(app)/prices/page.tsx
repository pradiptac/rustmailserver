import type { Metadata } from "next";
import { Prices } from "@resellermail/portal/features/billing/prices";

export const metadata: Metadata = { title: "My prices" };

export default function Page() {
  return <Prices />;
}
