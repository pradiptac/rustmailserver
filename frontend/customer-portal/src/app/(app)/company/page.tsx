import type { Metadata } from "next";
import { CompanyData } from "@resellermail/portal/features/settings/company";

export const metadata: Metadata = { title: "Company" };

export default function Page() {
  return <CompanyData />;
}
