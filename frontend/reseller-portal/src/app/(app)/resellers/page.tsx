import type { Metadata } from "next";
import { ResellerList } from "@resellermail/portal/features/tenants/resellers";

export const metadata: Metadata = { title: "Resellers" };

export default function Page() {
  return <ResellerList />;
}
