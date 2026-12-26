import type { Metadata } from "next";
import { ImportList } from "@resellermail/portal/features/imports/import-list";

export const metadata: Metadata = { title: "Bring old mail" };

export default function Page() {
  return <ImportList />;
}
