import type { Metadata } from "next";
import { Plans } from "@resellermail/portal/features/billing/plans";

export const metadata: Metadata = { title: "Plans" };

export default function Page() {
  return <Plans />;
}
