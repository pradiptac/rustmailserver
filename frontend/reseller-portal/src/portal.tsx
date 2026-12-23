"use client";

import { Shell } from "@resellermail/portal/components/shell";
import type { Portal } from "@resellermail/portal/lib/portal";
import { LayoutDashboard } from "lucide-react";
import type { ReactNode } from "react";

const PORTAL: Portal = {
  badge: "Reseller",
  tenants: ["master", "reseller"],
  menu: [
    { label: "Dashboard", href: "/", icon: LayoutDashboard },
  ],
};

export function PortalShell({ children }: { children: ReactNode }) {
  return <Shell portal={PORTAL}>{children}</Shell>;
}
