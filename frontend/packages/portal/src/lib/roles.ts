import type { Me, Permission, Role } from "./api-types";

/** Only decides what is shown. The API checks every request itself. */
export const may = (me: Me, ...needed: Permission[]) =>
  needed.every((permission) => me.permissions.includes(permission));

export const ROLES: Record<Role, string> = {
  SUPER_ADMIN: "Super admin",
  SUPPORT_AGENT: "Support agent",
  MASTER_RESELLER: "Master reseller",
  RESELLER_ADMIN: "Reseller admin",
  RESELLER_STAFF: "Reseller staff",
  CUSTOMER_ADMIN: "Admin",
  CUSTOMER_STAFF: "Staff",
};

const ORDER = Object.keys(ROLES) as Role[];

/** Whether the role lets somebody act on another user: on lower ones, and administrators on equals. */
export function outranks(me: Me, user: { id: string; role: Role }) {
  if (user.id === me.id) return false;
  const difference = ORDER.indexOf(user.role) - ORDER.indexOf(me.role);
  return difference > 0 || (difference === 0 && !me.role.endsWith("_STAFF") && may(me, "users:manage"));
}
