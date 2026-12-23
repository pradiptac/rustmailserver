"use client";

import { PageHeader } from "../../components/ui";

export function Wallets() {
  return <PageHeader title="Wallets" />;
}

export function WalletDetails(props: { reseller: string }) {
  return <PageHeader title="Wallet" hint={Object.values(props).join(" ")} />;
}

export function MyWallet() {
  return <PageHeader title="Wallet" />;
}
