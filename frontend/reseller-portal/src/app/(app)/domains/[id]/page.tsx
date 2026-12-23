import type { Metadata } from "next";
import { DomainDetails } from "@resellermail/portal/features/mail/domain-details";

export const metadata: Metadata = { title: "Domain" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <DomainDetails id={(await params).id} />;
}
