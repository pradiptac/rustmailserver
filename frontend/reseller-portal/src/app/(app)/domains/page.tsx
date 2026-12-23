import type { Metadata } from "next";
import { DomainList } from "@resellermail/portal/features/mail/domain-list";

export const metadata: Metadata = { title: "Domains" };

export default function Page() {
  return <DomainList />;
}
