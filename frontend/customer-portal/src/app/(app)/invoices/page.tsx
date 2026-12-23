import type { Metadata } from "next";
import { Invoices } from "@resellermail/portal/features/billing/invoices";

export const metadata: Metadata = { title: "Invoices" };

export default function Page() {
  return <Invoices />;
}
