import type { ResellerKind, TenantStatus, UserStatus } from "../../lib/api-types";
import type { Tone } from "../../components/ui";

export const KINDS: Record<ResellerKind, string> = { master: "Master reseller", reseller: "Reseller" };

export const TENANT_STATUS: Record<TenantStatus, readonly [Tone, string]> = {
  active: ["success", "Active"],
  suspended: ["error", "Suspended"],
  closed: ["neutral", "Closed"],
};

export const USER_STATUS: Record<UserStatus, readonly [Tone, string]> = {
  invited: ["info", "Invited"],
  active: ["success", "Active"],
  blocked: ["error", "Blocked"],
};

/** Which users: those of exactly one tenant. */
export type Scope = { kind: "reseller" | "customer"; id: string };
export const scopeQuery = (scope?: Scope) => (scope ? { [scope.kind]: scope.id } : {});

type Looks<T extends string> = Record<T, readonly [Tone, string]>;
/** For `SelectFilter` and for `choice` of `useFilters`. */
export const options = <T extends string>(map: Looks<T>) =>
  known(map).map((value) => [value, map[value][1]] as const);
export const known = <T extends string>(map: Record<T, unknown>) => Object.keys(map) as T[];
