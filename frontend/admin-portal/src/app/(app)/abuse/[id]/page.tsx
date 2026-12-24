import type { Metadata } from "next";
import { CaseDetails } from "@resellermail/portal/features/abuse/case";

export const metadata: Metadata = { title: "Case of abuse" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <CaseDetails id={(await params).id} />;
}
