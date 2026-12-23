import type { Metadata } from "next";
import { BrandSettings } from "@resellermail/portal/features/settings/brand";

export const metadata: Metadata = { title: "Brand of the platform" };

export default function Page() {
  return <BrandSettings of="platform" />;
}
