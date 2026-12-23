import type { ReactNode } from "react";
import { PortalShell } from "@/portal";

export default function Layout({ children }: { children: ReactNode }) {
  return <PortalShell>{children}</PortalShell>;
}
