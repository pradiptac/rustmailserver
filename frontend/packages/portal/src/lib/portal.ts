import type { LucideIcon } from "lucide-react";
import type { MyBrand, Permission, TenantKind } from "./api-types";
import { isSupport, viewer, type Viewer } from "./support";

export type MenuItem = {
  label: string;
  href: string;
  icon: LucideIcon;
  /** One word for the bar of phones, if the label is too long for it. */
  short?: string;
  /** Hidden from people without all of these. */
  needs?: Permission[];
  /** For rules that permissions cannot express. */
  when?: (me: Viewer) => boolean;
  /** Leaves the portal. */
  external?: boolean;
  /** Replaces `href`, where the brand or the opened customer decides about the address. */
  at?: (home: MyBrand, me: Viewer) => string;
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
  /** For the bar at the bottom of phones: these addresses, the first four that the person may see. */
  bar: readonly string[];
  /** Pages that are not in the menu but need more than the entry they belong to. */
  inner?: readonly Pick<MenuItem, "label" | "href" | "needs">[];
  /** Page where support staff open a customer, if this portal has one. */
  support?: string;
  /** Pages for what the search field at the top finds. Without it there is none. */
  search?: SearchPlaces;
  /** Page with the list of changes, if this portal has one. */
  changes?: string;
};

export type Brand = { name: string; logo: string | null };
export const PRODUCT: Brand = { name: "ResellerMail", logo: null };

const visible = (item: Pick<MenuItem, "needs" | "when">, me: Viewer) =>
  (item.needs ?? []).every((permission) => me.permissions.includes(permission)) &&
  (item.when?.(me) ?? true);

/** The menu for one person, without sections that would be empty. */
export function menuFor(portal: Portal, me: Viewer, home: MyBrand): (MenuItem | MenuSection)[] {
  const placed = (item: MenuItem) => (item.at ? { ...item, href: item.at(home, me) } : item);
  return portal.menu.flatMap<MenuItem | MenuSection>((entry) => {
    if (!("items" in entry)) return visible(entry, me) ? [placed(entry)] : [];
    const items = entry.items.filter((item) => visible(item, me)).map(placed);
    return items.length > 0 ? [{ ...entry, items }] : [];
  });
}

const SEARCHED = {
  resellers: "resellers:read",
  customers: "customers:read",
  domains: "domains:read",
  mailboxes: "mailboxes:read",
} as const satisfies Record<keyof SearchPlaces, Permission>;

/** What this person can search for, or undefined if there is nothing. */
export function searchFor({ search = {} }: Portal, me: Viewer): SearchPlaces | undefined {
  const kinds = Object.keys(SEARCHED) as (keyof SearchPlaces)[];
  const found = kinds.filter((kind) => search[kind] && me.permissions.includes(SEARCHED[kind]));
  return found.length > 0 ? Object.fromEntries(found.map((kind) => [kind, search[kind]])) : undefined;
}

/** The shortcuts of one person on a phone. The rest is behind "More". */
export function barFor(portal: Portal, menu: readonly (MenuItem | MenuSection)[]): MenuItem[] {
  const items = itemsOf(menu);
  return portal.bar.flatMap((href) => items.find((item) => item.href === href) ?? []).slice(0, 4);
}

/** What contains the page: the one with the longest address. */
function around<T extends { href: string }>(items: readonly T[], pathname: string): T | undefined {
  const inside = (href: string) =>
    href === "/" ? pathname === "/" : pathname === href || pathname.startsWith(`${href}/`);
  return items.filter((item) => inside(item.href)).sort((a, b) => b.href.length - a.href.length)[0];
}

/** All entries that lead to a page of the portal. */
export const itemsOf = (menu: readonly (MenuItem | MenuSection)[]) =>
  menu.flatMap((entry) => ("items" in entry ? entry.items : [entry])).filter((item) => !item.external);

/** The entry of the menu that a page belongs to. */
export const currentItem = (menu: readonly (MenuItem | MenuSection)[], pathname: string) =>
  around(itemsOf(menu), pathname);

/** The page, if this person may not open it: its name, and whether a permission is what is missing. */
export function closedPage(portal: Portal, me: Viewer, home: MyBrand, pathname: string) {
  const page: Pick<MenuItem, "label" | "href" | "needs" | "when"> | undefined = around(
    [...itemsOf(menuFor(portal, me, home)), ...itemsOf(portal.menu), ...(portal.inner ?? [])],
    pathname,
  );
  if (!page || visible(page, me)) return null;
  return {
    label: page.label,
    permission: !visible({ needs: page.needs }, me),
    /** Whether support staff see it once they opened a customer. */
    opens: isSupport(me) && visible(page, viewer(me, { id: "", customer: "", name: "", reason: "", until: 0 })),
  };
}
