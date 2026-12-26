import type { Metadata } from "next";
import { UnusedMailboxes } from "@resellermail/portal/features/reports/mailboxes";

export const metadata: Metadata = { title: "Unused mailboxes" };

export default function Page() {
  return <UnusedMailboxes />;
}
