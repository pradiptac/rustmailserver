import type { Metadata } from "next";
import { MailboxList } from "@resellermail/portal/features/mail/mailbox-list";

export const metadata: Metadata = { title: "Mailboxes" };

export default function Page() {
  return <MailboxList />;
}
