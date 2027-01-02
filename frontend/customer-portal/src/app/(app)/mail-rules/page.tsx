import type { Metadata } from "next";
import { OwnMailRules } from "@resellermail/portal/features/mail/mail-rules";

export const metadata: Metadata = { title: "Mail rules" };

export default function Page() {
  return <OwnMailRules />;
}
