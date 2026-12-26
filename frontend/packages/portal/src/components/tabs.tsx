"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";
import { Fragment, useEffect, useRef, type ReactNode } from "react";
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
  const row = useRef<HTMLElement>(null);
  useEffect(() => {
    const link = row.current?.querySelector<HTMLElement>("[aria-current]");
    if (row.current && link) row.current.scrollLeft = link.offsetLeft - (row.current.clientWidth - link.offsetWidth) / 2;
  }, [current?.id]);
  return (
    <>
      <nav ref={row} aria-label={label} data-slot="tabs" className="relative -mx-1 flex gap-1 overflow-x-auto border-b px-1 pt-1 [scrollbar-width:none]">
        {shown.map((tab) => (
          <Link
            key={tab.id}
            href={tab === shown[0] ? pathname : `${pathname}?tab=${tab.id}`}
            scroll={false}
            className={`relative flex h-10 shrink-0 items-center px-3 text-sm whitespace-nowrap transition-colors after:absolute after:inset-x-3 after:bottom-0 after:h-0.5 after:rounded-full focus-visible:-outline-offset-2 ${tab === current ? "font-medium after:bg-primary forced-colors:after:bg-[Highlight]" : "text-muted-foreground hover:text-foreground"}`}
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
