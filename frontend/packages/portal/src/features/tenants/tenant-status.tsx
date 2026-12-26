"use client";

import { StatusBadge } from "../../components/ui";
import type { SuspensionReason, TenantStatus } from "../../lib/api-types";
import { REASONS } from "../mail/states";
import { TENANT_STATUS } from "./labels";

/** Status of a customer or reseller, with the reason if it is suspended. */
export function TenantState({ of }: {
  of: { status: TenantStatus; suspension_reason?: SuspensionReason | null };
}) {
  return (
    <span className="inline-flex flex-wrap items-center gap-x-2 gap-y-1">
      <StatusBadge value={of.status} map={TENANT_STATUS} />
      {of.suspension_reason && <span className="text-sm font-normal text-muted-foreground">{REASONS[of.suspension_reason]}</span>}
    </span>
  );
}
