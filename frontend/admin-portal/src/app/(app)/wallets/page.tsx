import type { Metadata } from "next";
import { Wallets } from "@resellermail/portal/features/billing/wallets";

export const metadata: Metadata = { title: "Wallets" };

export default function Page() {
  return <Wallets />;
}
