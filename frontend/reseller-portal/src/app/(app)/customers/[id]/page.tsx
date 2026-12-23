import type { Metadata } from "next";
import { CustomerDetails } from "@resellermail/portal/features/tenants/customer";

export const metadata: Metadata = { title: "Customer" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <CustomerDetails id={(await params).id} />;
}
