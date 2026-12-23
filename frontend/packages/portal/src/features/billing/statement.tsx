"use client";

import { PageHeader } from "../../components/ui";

export function Statement(props: { reseller?: string; section?: boolean }) {
  return <PageHeader title="Statement" hint={Object.values(props).join(" ")} />;
}
