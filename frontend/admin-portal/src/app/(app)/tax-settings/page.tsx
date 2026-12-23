import type { Metadata } from "next";
import { TaxSettings } from "@resellermail/portal/features/billing/tax-settings";

export const metadata: Metadata = { title: "Tax settings" };

export default function Page() {
  return <TaxSettings />;
}
