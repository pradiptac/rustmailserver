"use client";

import { PageHeader } from "../../components/ui";

export function OrderSubscription(props: { customer?: string }) {
  return <PageHeader title="New subscription" hint={Object.values(props).join(" ")} />;
}
