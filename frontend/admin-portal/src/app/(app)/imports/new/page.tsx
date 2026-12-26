import type { Metadata } from "next";
import { NewImport } from "@resellermail/portal/features/imports/new-import";

export const metadata: Metadata = { title: "New import" };

export default function Page() {
  return <NewImport />;
}
