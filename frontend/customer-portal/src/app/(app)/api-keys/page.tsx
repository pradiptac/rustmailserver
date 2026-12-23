import type { Metadata } from "next";
import { ApiKeys } from "@resellermail/portal/features/security/api-keys";

export const metadata: Metadata = { title: "API keys" };

export default function Page() {
  return <ApiKeys />;
}
