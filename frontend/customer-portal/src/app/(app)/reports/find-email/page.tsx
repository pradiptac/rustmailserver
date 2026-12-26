import type { Metadata } from "next";
import { FindEmail } from "@resellermail/portal/features/reports/find-email";

export const metadata: Metadata = { title: "Find an email" };

export default function Page() {
  return <FindEmail />;
}
