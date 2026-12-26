import type { Metadata } from "next";
import { ImportDetails } from "@resellermail/portal/features/imports/import-details";

export const metadata: Metadata = { title: "Import" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <ImportDetails id={(await params).id} />;
}
