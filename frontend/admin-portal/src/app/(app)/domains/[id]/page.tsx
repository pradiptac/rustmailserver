import type { Metadata } from "next";
import { PlatformDomain } from "./domain";

export const metadata: Metadata = { title: "Domain" };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  return <PlatformDomain id={(await params).id} />;
}
