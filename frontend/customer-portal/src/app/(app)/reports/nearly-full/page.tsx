import type { Metadata } from "next";
import { NearlyFull } from "@resellermail/portal/features/reports/mailboxes";

export const metadata: Metadata = { title: "Nearly full" };

export default function Page() {
  return <NearlyFull />;
}
