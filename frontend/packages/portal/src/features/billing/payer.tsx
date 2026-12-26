"use client";

import Link from "next/link";
import { useMe } from "../../components/shell";
import type { Customer } from "../../lib/api-types";
import { money } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { Hint } from "./parts";

/**
 * Who pays for the subscription of a customer, as far as the person who is
 * signed in may know it: whose address is on the invoice of the platform, and
 * whose wallet the shown amount leaves.
 */
export function usePayer(customer: Pick<Customer, "id" | "name" | "reseller" | "reseller_name"> | undefined) {
  const me = useMe();
  const platform = me.tenant.kind === "platform";
  const own = me.tenant.id ?? null;
  const seller = customer?.reseller ?? null;
  const reads = may(me, "billing:read");
  // Only the platform sees a master reseller above another reseller.
  const between = useApi("/api/v1/resellers/{id}", platform && seller && may(me, "resellers:read") ? { path: { id: seller } } : null);
  const above = between.data?.parent ? { id: between.data.parent, name: between.data.parent_name ?? "" } : null;
  const top = above ?? (seller && !between.loading ? { id: seller, name: customer?.reseller_name ?? "" } : null);
  const wallet = platform ? top : own ? { id: own, name: "" } : null;
  // Whoever buys from the platform: a reseller at the top, or a direct customer.
  const buyer = !customer ? null : platform ? (seller ? top : { id: customer.id, name: customer.name }) : me.direct ? wallet : null;
  // Read again when people come back from another tab, where they repaired it.
  const profile = useApi("/api/v1/billing-profiles/{id}", reads && buyer ? { path: { id: buyer.id } } : null, () => null);
  const found = useApi("/api/v1/wallets/{id}", customer && reads && wallet ? { path: { id: wallet.id } } : null, () => null);
  return {
    platform,
    loading: between.loading || profile.loading || found.loading,
    /** Whose billing address is missing. */
    noAddress: buyer && !profile.loading && !profile.error && !profile.data ? { ...buyer, reseller: Boolean(seller) } : null,
    /** The wallet that the shown amount leaves. */
    wallet: wallet && found.data ? { ...wallet, left: found.data.balance_minor + found.data.credit_limit_minor } : null,
    /** All wallets that have to cover a renewal, from the bottom up. */
    wallets: [
      seller && seller !== own ? { id: seller, name: customer?.reseller_name ?? "" } : null,
      platform ? above : wallet,
    ].filter((one) => one !== null),
  };
}
export type Payer = ReturnType<typeof usePayer>;

export function MissingAddress({ of, platform }: { of: NonNullable<Payer["noAddress"]>; platform: boolean }) {
  const links = useLinks();
  const page = !platform ? links.ownAddress : of.reseller ? links.reseller?.(of.id) : links.customer?.(of.id);
  return (
    <Hint tone="warning">
      <p>
        {platform ? `The billing address of ${of.name} is missing.` : "Your billing address is missing."} Its state decides about the
        tax, so nothing can be ordered before.{" "}
        {page && <Link href={platform ? `${page}?tab=billing` : page} className="link">Enter it now</Link>}
      </p>
    </Hint>
  );
}

/** Leads to the place where money is added to the wallet. */
function ToWallet({ payer }: { payer: Payer }) {
  const { ownWallet, wallet } = useLinks();
  const page = payer.platform ? payer.wallet && wallet?.(payer.wallet.id) : ownWallet;
  return page ? <Link href={page} className="link whitespace-nowrap">{payer.platform ? "Open the wallet" : "Add money"}</Link> : null;
}

/** What can be spent. With `amount`, only if that is too little for it. */
export function Spendable({ payer, amount }: { payer: Payer; amount?: number }) {
  if (!payer.wallet) return null;
  const whose = payer.platform ? `The wallet of ${payer.wallet.name}` : "Your wallet";
  const left = money(Math.max(payer.wallet.left, 0));
  if (amount === undefined) {
    return (
      <p className="text-muted-foreground">
        {whose} has {left} to spend. <ToWallet payer={payer} />
      </p>
    );
  }
  return (
    <Hint tone="error">
      <p>
        {whose} has only {left} to spend, which is too little for {money(amount)}. <ToWallet payer={payer} />
      </p>
    </Hint>
  );
}

/** Whose wallets have to cover the next period. */
export function PaidFrom({ payer }: { payer: Payer }) {
  const me = useMe();
  if (payer.wallets.length === 0) return <>It goes on as soon as it is paid.</>;
  return (
    <>
      It goes on by itself as soon as{" "}
      {payer.wallets.map((one, index) => (
        <span key={one.id}>
          {index > 0 && " and "}
          {one.id === me.tenant.id ? (
            <>your wallet</>
          ) : (
            <>
              the <LinkTo to="wallet" id={one.id}>wallet</LinkTo> of <LinkTo to="reseller" id={one.id}>{one.name}</LinkTo>
            </>
          )}
        </span>
      ))}{" "}
      {payer.wallets.length > 1 ? "cover" : "covers"} it.
    </>
  );
}
