import type { Metadata } from "next";
import { OwnSignInRules } from "@resellermail/portal/features/security/sign-in-rules";

export const metadata: Metadata = { title: "Sign-in rules" };

export default function Page() {
  return <OwnSignInRules />;
}
