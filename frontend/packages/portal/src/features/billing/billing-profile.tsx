"use client";

import { PageHeader } from "../../components/ui";

export function BillingProfile(props: { id: string }) {
  return <PageHeader title="Billing address" hint={Object.values(props).join(" ")} />;
}
