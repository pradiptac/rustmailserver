import { AuthLayout } from "@resellermail/portal/components/auth-layout";
import type { ReactNode } from "react";

export default function Layout({ children }: { children: ReactNode }) {
  return <AuthLayout badge="Reseller">{children}</AuthLayout>;
}
