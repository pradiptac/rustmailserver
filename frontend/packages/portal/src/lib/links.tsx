"use client";

import Link from "next/link";
import { createContext, useContext, type ReactNode } from "react";

/** Addresses of the pages for one thing. What a portal has no page for is left out. */
export type PortalLinks = Partial<
  Record<
    | "reseller"
    | "customer"
    | "user"
    | "domain"
    | "mailbox"
    | "plan"
    | "subscription"
    | "wallet"
    /** Page for ordering for this customer; "" if it is chosen there. */
    | "order"
    | "invoice"
    | "payment"
    | "mailNode",
    (id: string) => string
  >
>;

const Links = createContext<PortalLinks>({});

/** Around the pages of a portal, so that shared screens lead to its own addresses. */
export function LinksProvider({ links, children }: { links: PortalLinks; children: ReactNode }) {
  return <Links value={links}>{children}</Links>;
}

export const useLinks = () => useContext(Links);

/** A name that leads to its page, or only the name if this portal has no such page. */
export function LinkTo({ to, id, children }: {
  to: keyof PortalLinks;
  id: string | null | undefined;
  children: ReactNode;
}) {
  const address = useLinks()[to];
  if (!address || !id) return <>{children}</>;
  return (
    <Link href={address(id)} className="link link-hover font-medium">
      {children}
    </Link>
  );
}
