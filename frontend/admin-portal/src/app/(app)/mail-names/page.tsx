import type { Metadata } from "next";
import { MailNames } from "./mail-names";

export const metadata: Metadata = { title: "DNS entries" };

export default function Page() {
  return <MailNames />;
}
