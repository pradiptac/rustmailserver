import type { Metadata } from "next";
import { SupportContactForm } from "@resellermail/portal/features/settings/support";

export const metadata: Metadata = { title: "Support contact" };

export default function Page() {
  return <SupportContactForm />;
}
