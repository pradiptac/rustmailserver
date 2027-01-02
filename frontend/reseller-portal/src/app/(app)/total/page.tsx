import type { Metadata } from "next";
import { OwnTotal } from "@resellermail/portal/features/selling/total";

export const metadata: Metadata = { title: "Total" };

export default function Page() {
  return <OwnTotal />;
}
