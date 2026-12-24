"use client";

import Link from "next/link";
import { currentItem, type MenuItem, type MenuSection } from "../lib/portal";

type Entries = readonly (MenuItem | MenuSection)[];

function Entry({ item, active, top }: { item: MenuItem; active: boolean; top?: boolean }) {
  const Icon = item.icon;
  const content = (
    <>
      <Icon className={top ? "size-5 shrink-0" : "size-4 shrink-0"} aria-hidden />
      {item.label}
    </>
  );
  const look = `${top ? "font-medium" : ""} ${active ? "menu-active" : ""}`;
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
    <nav aria-label="Main" className="min-h-0 flex-1 overflow-y-auto px-3 pt-1 pb-4">
      <ul className="menu w-full gap-1 p-0">
        {entries.map((entry) => {
          if (!("items" in entry)) {
            return <Entry key={entry.href} item={entry} active={entry === current} top />;
          }
          const Icon = entry.icon;
          return (
            <li key={entry.label}>
              <details name={name} open={current !== undefined && entry.items.includes(current)}>
                <summary className="font-medium">
                  <Icon className="size-5 shrink-0" aria-hidden />
                  {entry.label}
                </summary>
                <ul>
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
