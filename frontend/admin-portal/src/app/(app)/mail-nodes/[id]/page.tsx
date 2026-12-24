import type { Metadata } from "next";
import { MailNodePage } from "./mail-node";

export const metadata: Metadata = { title: "Mail server" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <MailNodePage id={(await params).id} />;
}
