import type { Metadata } from "next";
import { ImportList } from "@resellermail/portal/features/imports/import-list";
import { ImportsOfPlatform } from "@resellermail/portal/features/imports/platform";

export const metadata: Metadata = { title: "Bring old mail" };

export default function Page() {
  return <ImportList above={<ImportsOfPlatform />} />;
}
