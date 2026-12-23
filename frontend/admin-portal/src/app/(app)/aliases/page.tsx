import type { Metadata } from "next";
import { AliasList } from "@resellermail/portal/features/mail/alias-list";

export const metadata: Metadata = { title: "Aliases" };

export default function Page() {
  return <AliasList />;
}
