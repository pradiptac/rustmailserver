import type { Metadata } from "next";
import { Statement } from "@resellermail/portal/features/billing/statement";

export const metadata: Metadata = { title: "Statement" };

export default function Page() {
  return <Statement />;
}
