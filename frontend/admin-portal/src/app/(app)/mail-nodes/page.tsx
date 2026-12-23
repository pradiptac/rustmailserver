import type { Metadata } from "next";
import { MailNodes } from "./mail-nodes";

export const metadata: Metadata = { title: "Mail nodes" };

export default function Page() {
  return <MailNodes />;
}
