import type { Metadata } from "next";
import { Abuse } from "@resellermail/portal/features/abuse/cases";

export const metadata: Metadata = { title: "Abuse" };

export default function Page() {
  return <Abuse />;
}
