import type { Metadata } from "next";
import { ForwarderList } from "@resellermail/portal/features/mail/forwarder-list";

export const metadata: Metadata = { title: "Forwarding" };

export default function Page() {
  return <ForwarderList />;
}
