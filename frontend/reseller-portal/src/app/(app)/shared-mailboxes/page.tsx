import type { Metadata } from "next";
import { SharedMailboxes } from "@resellermail/portal/features/mail/shared-mailboxes";

export const metadata: Metadata = { title: "Shared mailboxes" };

export default function Page() {
  return <SharedMailboxes />;
}
