import type { Metadata } from "next";
import { MailLists } from "@resellermail/portal/features/mail/lists";

export const metadata: Metadata = { title: "Lists" };

export default function Page() {
  return <MailLists />;
}
