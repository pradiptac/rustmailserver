import type { Metadata } from "next";
import { InvoiceDetails } from "@resellermail/portal/features/billing/invoices";

export const metadata: Metadata = { title: "Invoice" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <InvoiceDetails id={(await params).id} />;
}
