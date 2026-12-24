import type { Metadata } from "next";
import { UsageReport } from "@resellermail/portal/features/usage/usage";

export const metadata: Metadata = { title: "Usage" };

export default function Page() {
  return <UsageReport />;
}
