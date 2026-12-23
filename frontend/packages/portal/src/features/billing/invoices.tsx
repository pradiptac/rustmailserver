"use client";

import { PageHeader } from "../../components/ui";

export function Invoices(props: { reseller?: string; customer?: string; section?: boolean }) {
  return <PageHeader title="Invoices" hint={Object.values(props).join(" ")} />;
}

export function InvoiceDetails(props: { id: string }) {
  return <PageHeader title="Invoice" hint={Object.values(props).join(" ")} />;
}

export function MyInvoices() {
  return <PageHeader title="Invoices" />;
}
