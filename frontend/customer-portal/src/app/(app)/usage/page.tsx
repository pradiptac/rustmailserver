import type { Metadata } from "next";
import { Usage } from "@resellermail/portal/features/billing/my-subscription";

export const metadata: Metadata = { title: "Usage" };

export default function Page() {
  return <Usage />;
}
