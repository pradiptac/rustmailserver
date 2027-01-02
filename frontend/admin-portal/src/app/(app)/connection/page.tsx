import type { Metadata } from "next";
import { Connection } from "@resellermail/portal/features/selling/connection";

export const metadata: Metadata = { title: "Connection to your portal" };

export default function Page() {
  return <Connection />;
}
