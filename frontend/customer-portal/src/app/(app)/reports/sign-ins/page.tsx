import type { Metadata } from "next";
import { SignIns } from "@resellermail/portal/features/reports/sign-ins";

export const metadata: Metadata = { title: "Sign-ins" };

export default function Page() {
  return <SignIns />;
}
