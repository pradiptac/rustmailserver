"use client";

import { PageHeader } from "../../components/ui";

export function BrandSettings(props: { of: string }) {
  return <PageHeader title="Brand" hint={Object.values(props).join(" ")} />;
}
