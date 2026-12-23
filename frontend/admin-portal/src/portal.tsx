"use client";

import { Shell } from "@resellermail/portal/components/shell";
import type { Portal } from "@resellermail/portal/lib/portal";
import { Activity, LayoutDashboard, Server } from "lucide-react";
import type { ReactNode } from "react";

const PORTAL: Portal = {
  badge: "Admin",
  tenants: ["platform"],
  menu: [
    { label: "Dashboard", href: "/", icon: LayoutDashboard },
    {
      label: "Infrastructure",
      icon: Server,
      items: [{ label: "Status", href: "/status", icon: Activity }],
    },
  ],
};

export function PortalShell({ children }: { children: ReactNode }) {
  return <Shell portal={PORTAL}>{children}</Shell>;
}
