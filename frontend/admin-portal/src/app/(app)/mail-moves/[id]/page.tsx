import type { Metadata } from "next";
import { MailMovePage } from "./mail-move";

export const metadata: Metadata = { title: "Move" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <MailMovePage id={(await params).id} />;
}
