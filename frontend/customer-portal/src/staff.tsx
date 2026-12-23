"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { StaffList } from "@resellermail/portal/features/tenants/staff";

/** The people of the customer who is signed in. */
export function Staff() {
  const { tenant } = useMe();
  return tenant.id && <StaffList scope={{ kind: "customer", id: tenant.id }} />;
}
