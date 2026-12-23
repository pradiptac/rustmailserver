import type { Metadata } from "next";
import { MailQueue } from "./mail-queue";

export const metadata: Metadata = { title: "Mail queue" };

export default function Page() {
  return <MailQueue />;
}
