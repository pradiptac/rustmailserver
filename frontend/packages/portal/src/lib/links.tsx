"use client";

import Link from "next/link";
import { createContext, useContext, type ReactNode } from "react";

type Details =
  | "reseller"
  | "customer"
  | "user"
  | "domain"
  | "mailbox"
  | "plan"
  | "subscription"
  | "invoice"
  | "payment"
  | "mailNode"
  | "mailMove"
  | "abuseCase"
  /** An import of old mail. */
  | "import"
  | "sharedMailbox"
  | "list"
  /** The ID is that of the reseller. */
  | "wallet";
type Lists = "imports" | "sharedMailboxes" | "lists" | "abuseCases" | "domains" | "mailboxes" | "aliases" | "forwarders" | "importMailboxes" | "resellers" | "customers" | "users" | "subscriptions" | "invoices" | "wallets";

/** Addresses of the pages of a portal. What it has no page for is left out. */
export type PortalLinks = Partial<Record<Details, (id: string) => string>> &
  Partial<Record<Lists, string>> & {
    /** Page to order a subscription, with the customer already chosen if one is given. */
    order?: (customer?: string) => string;
    /** Page to bring old mail along, with the domain already chosen if one is given. */
    newImport?: (domain?: string) => string;
    /** One's own wallet, and the page with one's own billing address. */
    ownWallet?: string;
    ownAddress?: string;
    /** How to reach whoever is above. */
    support?: string;
  };

const Links = createContext<PortalLinks>({});

/** Around the pages of a portal, so that shared screens lead to its own addresses. */
export function LinksProvider({ links, children }: { links: PortalLinks; children: ReactNode }) {
  return <Links value={links}>{children}</Links>;
}

export const useLinks = () => useContext(Links);

/** A name that leads to its page, or only the name if this portal has no such page. */
export function LinkTo({ to, id, children }: {
  to: Details;
  id: string | null | undefined;
  children: ReactNode;
}) {
  const address = useLinks()[to];
  if (!address || !id) return <>{children}</>;
  return (
    <Link href={address(id)} className="link font-medium">
      {children}
    </Link>
  );
}
