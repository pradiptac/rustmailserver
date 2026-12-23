import type { Metadata } from "next";
import { Sessions } from "@resellermail/portal/pages/sessions";

export const metadata: Metadata = { title: "My sessions" };

export default function Page() {
  return <Sessions />;
}
