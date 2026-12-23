"use client";

import { PageHeader } from "../../components/ui";

export function MySubscription() {
  return <PageHeader title="Subscription" />;
}

export function Usage(props: { section?: boolean }) {
  return <PageHeader title="Usage" hint={Object.values(props).join(" ")} />;
}
