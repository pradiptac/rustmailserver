"use client";

import { useSummary } from "../../components/attention";
import { useMe } from "../../components/shell";
import { Card, ShortList } from "../../components/ui";
import { money } from "../../lib/format";
import { may } from "../../lib/roles";
import { useList } from "../../lib/use-api";
import Link from "next/link";

const one = { limit: 1 };

/**
 * The way to what we billed before another portal began to sell. The pages are not in the menu
 * any more, so this is the only way, and it is there only if there is something.
 */
export function OldRecords() {
  const me = useMe();
  const { kind } = me.tenant;
  const platform = kind === "platform";
  const reads = may(me, "billing:read") && !me.opened;
  const seller = kind === "master" || kind === "reseller";
  // Whoever buys from a reseller got its invoices from that one.
  const invoices = useList("/api/v1/invoices", reads && (platform || me.direct) ? one : null);
  const charges = useList("/api/v1/charges", reads && kind !== "customer" ? one : null);
  const payments = useList("/api/v1/payments", reads && platform ? one : null);
  const subscriptions = useList("/api/v1/subscriptions", reads && kind !== "customer" ? one : null);
  const balance = useSummary().data?.wallet?.balance_minor ?? 0;
  const items = [
    invoices.rows.length > 0 && ["/invoices", "Invoices", "With vouchers and credit notes, to read and to download."],
    seller && charges.rows.length > 0 && ["/statement", "Statement", "What was charged for each customer."],
    payments.rows.length > 0 && ["/payments", "Payments", "What was paid online. You can still pay money back."],
    subscriptions.rows.length > 0 && ["/subscriptions", "Subscriptions", "Those that began here go on until the customer gets a plan."],
    platform && charges.rows.length > 0 && ["/wallets", "Wallets", "Money that is left, or owed. You can still settle it."],
    seller && balance !== 0 && ["/wallet", "Wallet", balance > 0 ? `${money(balance)} are left. Ask your provider to pay them back.` : `${money(-balance)} are still owed.`],
  ].filter((item): item is [string, string, string] => Boolean(item));
  if (items.length === 0) return null;
  return (
    <Card title="From before" hint="What was billed here until billing moved." flush>
      <ShortList
        empty=""
        items={items.map(([href, title, hint]) => ({ key: href, title: <Link href={href} className="link font-medium">{title}</Link>, hint }))}
      />
    </Card>
  );
}
