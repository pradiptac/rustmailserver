import type { Me, Permission } from "./api-types";

/** Only decides what is shown. The API checks every request itself. */
export const may = (me: Me, ...needed: Permission[]) =>
  needed.every((permission) => me.permissions.includes(permission));

export const ROLES: Record<Me["role"], string> = {
  SUPER_ADMIN: "Super admin",
  SUPPORT_AGENT: "Support agent",
  MASTER_RESELLER: "Master reseller",
  RESELLER_ADMIN: "Reseller admin",
  RESELLER_STAFF: "Reseller staff",
  CUSTOMER_ADMIN: "Admin",
  CUSTOMER_STAFF: "Staff",
};
