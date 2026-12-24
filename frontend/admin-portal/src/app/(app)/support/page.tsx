import type { Metadata } from "next";
import { SupportAccess } from "@resellermail/portal/features/tenants/support-access";

export const metadata: Metadata = { title: "Support access" };

export default function Page() {
  return <SupportAccess />;
}
