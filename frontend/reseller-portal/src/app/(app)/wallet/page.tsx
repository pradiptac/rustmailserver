import type { Metadata } from "next";
import { MyWallet } from "@resellermail/portal/features/billing/wallets";

export const metadata: Metadata = { title: "Wallet" };

export default function Page() {
  return <MyWallet company="/company" />;
}
