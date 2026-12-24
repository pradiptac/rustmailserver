import type { Metadata } from "next";
import { MailNodes } from "./mail-nodes";

export const metadata: Metadata = { title: "Mail servers" };

export default function Page() {
  return <MailNodes />;
}
