"use client";

import { PageHeader } from "../../components/ui";

export function Payments(props: { reseller?: string; customer?: string; section?: boolean }) {
  return <PageHeader title="Payments" hint={Object.values(props).join(" ")} />;
}

export function PaymentRequests() {
  return <PageHeader title="Payment requests" />;
}
