import type { ResellerKind, SuspensionReason, TenantStatus, UserStatus } from "../../lib/api-types";
import type { Tone } from "../../components/ui";

export const KINDS: Record<ResellerKind, string> = { master: "Master reseller", reseller: "Reseller" };

export const TENANT_STATUS: Record<TenantStatus, readonly [Tone, string]> = {
  active: ["success", "Active"],
  suspended: ["warning", "Suspended"],
  closed: ["neutral", "Closed"],
};

export const USER_STATUS: Record<UserStatus, readonly [Tone, string]> = {
  invited: ["info", "Invited"],
  active: ["success", "Active"],
  blocked: ["error", "Blocked"],
};

export const REASONS: Record<SuspensionReason, string> = {
  billing: "Unpaid bill",
  abuse: "Abuse",
  admin: "Other reason",
};
