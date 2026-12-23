import type { Metadata } from "next";
import { SupportContact } from "@resellermail/portal/features/settings/support";

export const metadata: Metadata = { title: "Support" };

export default function Page() {
  return <SupportContact />;
}
