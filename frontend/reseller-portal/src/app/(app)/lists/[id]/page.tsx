import type { Metadata } from "next";
import { ListDetails } from "@resellermail/portal/features/mail/list-details";

export const metadata: Metadata = { title: "List" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <ListDetails id={(await params).id} />;
}
