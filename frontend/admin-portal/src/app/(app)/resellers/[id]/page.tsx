import type { Metadata } from "next";
import { ResellerDetails } from "@resellermail/portal/features/tenants/reseller";

export const metadata: Metadata = { title: "Reseller" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <ResellerDetails id={(await params).id} />;
}
