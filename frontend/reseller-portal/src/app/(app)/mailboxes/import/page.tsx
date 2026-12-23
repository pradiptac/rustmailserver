import type { Metadata } from "next";
import { ImportMailboxes } from "@resellermail/portal/features/mail/import-mailboxes";

export const metadata: Metadata = { title: "Import mailboxes" };

export default function Page() {
  return <ImportMailboxes />;
}
