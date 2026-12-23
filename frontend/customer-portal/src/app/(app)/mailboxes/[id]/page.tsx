import type { Metadata } from "next";
import { MailboxDetails } from "@resellermail/portal/features/mail/mailbox-details";

export const metadata: Metadata = { title: "Mailbox" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <MailboxDetails id={(await params).id} />;
}
