import type { Metadata } from "next";
import { StaffList } from "@resellermail/portal/features/tenants/staff";

export const metadata: Metadata = { title: "Staff" };

export default function Page() {
  return <StaffList />;
}
