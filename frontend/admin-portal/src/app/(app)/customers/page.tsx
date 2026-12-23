import type { Metadata } from "next";
import { CustomerList } from "@resellermail/portal/features/tenants/customers";

export const metadata: Metadata = { title: "Customers" };

export default function Page() {
  return <CustomerList />;
}
