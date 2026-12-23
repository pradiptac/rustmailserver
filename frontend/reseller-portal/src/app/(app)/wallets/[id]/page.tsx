import type { Metadata } from "next";
import { WalletDetails } from "@resellermail/portal/features/billing/wallets";

export const metadata: Metadata = { title: "Wallet" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <WalletDetails reseller={(await params).id} />;
}
