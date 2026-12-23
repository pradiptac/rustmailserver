"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { BrandSettings } from "@resellermail/portal/features/settings/brand";

export function OwnBrand() {
  const { tenant } = useMe();
  return tenant.id ? <BrandSettings of={tenant.id} /> : null;
}
