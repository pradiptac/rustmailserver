import type { LucideIcon } from "lucide-react";
import type { Me, MyBrand, Permission, TenantKind } from "./api-types";

export type MenuItem = {
  label: string;
  href: string;
  icon: LucideIcon;
  /** Hidden from people without all of these. */
  needs?: Permission[];
  /** For rules that permissions cannot express. */
  when?: (me: Me) => boolean;
  /** Leaves the portal. */
  external?: boolean;
  /** Replaces `href`, where the brand decides about the address. */
  at?: (home: MyBrand) => string;
};
export type MenuSection = { label: string; icon: LucideIcon; items: MenuItem[] };

/** Address of the page of one hit, for each kind that this portal has pages for. */
export type SearchPlaces = Partial<
  Record<"resellers" | "customers" | "domains" | "mailboxes", (id: string) => string>
>;

export type Portal = {
  /** Next to the product name. Customers see only the name of their brand. */
  badge?: string;
  /** Whose home this portal is. Everybody else is sent to theirs. */
  tenants: readonly TenantKind[];
  menu: readonly (MenuItem | MenuSection)[];
  /** Pages for what the search field at the top finds. Without it there is none. */
  search?: SearchPlaces;
  /** Page with the list of changes, if this portal has one. */
  changes?: string;
};

export type Brand = { name: string; logo: string | null };
export const PRODUCT: Brand = { name: "ResellerMail", logo: null };

const visible = (item: MenuItem, me: Me) =>
  (item.needs ?? []).every((permission) => me.permissions.includes(permission)) &&
  (item.when?.(me) ?? true);

/** The menu for one person, without sections that would be empty. */
export function menuFor(portal: Portal, me: Me, home: MyBrand): (MenuItem | MenuSection)[] {
  const placed = (item: MenuItem) => (item.at ? { ...item, href: item.at(home) } : item);
  return portal.menu.flatMap<MenuItem | MenuSection>((entry) => {
    if (!("items" in entry)) return visible(entry, me) ? [placed(entry)] : [];
    const items = entry.items.filter((item) => visible(item, me)).map(placed);
    return items.length > 0 ? [{ ...entry, items }] : [];
  });
}

/** The entry that a page belongs to: the longest address that contains it. */
export function currentItem(menu: readonly (MenuItem | MenuSection)[], pathname: string) {
  const inside = (href: string) =>
    href === "/" ? pathname === "/" : pathname === href || pathname.startsWith(`${href}/`);
  return menu
    .flatMap((entry) => ("items" in entry ? entry.items : [entry]))
    .filter((item) => !item.external && inside(item.href))
    .sort((a, b) => b.href.length - a.href.length)[0];
}
