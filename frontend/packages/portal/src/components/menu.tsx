"use client";

import { ChevronDown } from "lucide-react";
import Link from "next/link";
import { currentItem, type MenuItem, type MenuSection } from "../lib/portal";
import { cn } from "../ui/cn";

type Entries = readonly (MenuItem | MenuSection)[];

const ROW = "flex w-full items-center gap-2.5 rounded-lg px-2.5 text-sm transition-colors hover:bg-sidebar-accent/60 focus-visible:outline-offset-1";

function Entry({ item, active, top }: { item: MenuItem; active: boolean; top?: boolean }) {
  const Icon = item.icon;
  const content = (
    <>
      <Icon className={cn("shrink-0", top ? "size-4.5" : "size-4", !active && "opacity-75")} aria-hidden />
      {item.label}
    </>
  );
  const look = cn(ROW, top ? "min-h-9 font-medium" : "min-h-8", "pointer-coarse:min-h-10", active && "bg-sidebar-accent font-medium text-brand-text hover:bg-sidebar-accent forced-colors:underline");
  return (
    <li>
      {item.external ? (
        <a href={item.href} target="_blank" rel="noopener" className={look}>
          {content}
          <span className="sr-only">(opens in a new tab)</span>
        </a>
      ) : (
        <Link href={item.href} aria-current={active ? "page" : undefined} className={look}>
          {content}
        </Link>
      )}
    </li>
  );
}

/**
 * Sections open like an accordion: browsers close the others, because all have
 * the same `name`. Every entry has an icon; the types demand one.
 */
export function Menu({ entries, pathname, name }: { entries: Entries; pathname: string; name: string }) {
  const current = currentItem(entries, pathname);
  return (
    <nav aria-label="Main" className="min-h-0 flex-1 overflow-y-auto px-3 pt-1 pb-4 text-sidebar-foreground">
      <ul className="space-y-0.5">
        {entries.map((entry) => {
          if (!("items" in entry)) {
            return <Entry key={entry.href} item={entry} active={entry === current} top />;
          }
          const Icon = entry.icon;
          return (
            <li key={entry.label}>
              <details name={name} open={current !== undefined && entry.items.includes(current)} className="group slides">
                <summary className={cn(ROW, "min-h-9 list-none font-medium pointer-coarse:min-h-10")}>
                  <Icon className="size-4.5 shrink-0 opacity-75" aria-hidden />
                  {entry.label}
                  <ChevronDown className="ml-auto size-4 shrink-0 opacity-60 transition-transform group-open:rotate-180" aria-hidden />
                </summary>
                <ul className="ml-[1.2rem] space-y-0.5 border-l py-1 pr-1 pl-2.5">
                  {entry.items.map((item) => (
                    <Entry key={item.href} item={item} active={item === current} />
                  ))}
                </ul>
              </details>
            </li>
          );
        })}
      </ul>
    </nav>
  );
}
