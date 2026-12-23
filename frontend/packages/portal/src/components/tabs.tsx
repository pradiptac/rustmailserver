"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";
import { Fragment, type ReactNode } from "react";
import { useFilters } from "../lib/use-filters";

export type Tab = { id: string; label: string; content: ReactNode };

/**
 * Parts of a long page, of which one is shown. Which one is in the address, so
 * that "back" and links work. `false` leaves one out.
 */
export function Tabs({ label, tabs }: { label: string; tabs: (Tab | false)[] }) {
  const pathname = usePathname();
  const shown = tabs.filter((tab) => tab !== false);
  const wanted = useFilters().get("tab");
  const current = shown.find((tab) => tab.id === wanted) ?? shown[0];
  return (
    <>
      <nav aria-label={label} className="tabs tabs-border border-b border-base-300">
        {shown.map((tab) => (
          <Link
            key={tab.id}
            href={tab === shown[0] ? pathname : `${pathname}?tab=${tab.id}`}
            scroll={false}
            className={`tab ${tab === current ? "tab-active font-medium" : "text-base-content/75"}`}
            aria-current={tab === current ? "page" : undefined}
          >
            {tab.label}
          </Link>
        ))}
      </nav>
      <Fragment key={current?.id}>{current?.content}</Fragment>
    </>
  );
}
