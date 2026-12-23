"use client";

import { PageHeader } from "../../components/ui";

export function Prices(props: { plan?: string; reseller?: string; customer?: string; section?: boolean }) {
  return <PageHeader title="Prices" hint={Object.values(props).join(" ")} />;
}
