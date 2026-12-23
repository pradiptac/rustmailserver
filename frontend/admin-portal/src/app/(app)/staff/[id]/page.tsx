import type { Metadata } from "next";
import { UserDetails } from "@resellermail/portal/features/tenants/user";

export const metadata: Metadata = { title: "Staff" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <UserDetails id={(await params).id} />;
}
