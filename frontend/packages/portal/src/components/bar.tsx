"use client";

import { Menu as MenuIcon } from "lucide-react";
import Link from "next/link";
import type { MenuItem } from "../lib/portal";
import { cn } from "../ui/cn";
import { Dialog } from "../ui/dialog";

const PLACE = "flex min-w-0 flex-1 flex-col items-center justify-center gap-1 rounded-lg px-0.5 text-[0.71875rem] leading-none transition-colors focus-visible:-outline-offset-2";

/**
 * At the bottom of phones, under the thumb: the pages that people need most, and the whole
 * menu. `menu` is the handle of that one. Not on a phone on its side, where it
 * would take a fifth of the page.
 */
export function Bar({ menu, items, current }: { menu: ReturnType<typeof Dialog.createHandle>; items: readonly MenuItem[]; current: MenuItem | undefined }) {
  const elsewhere = !items.some((item) => item.href === current?.href);
  return (
    <>
      {/* As high as the bar, so that it covers nothing at the end of the page. */}
      <div className="h-[calc(4rem+env(safe-area-inset-bottom))] shrink-0 lg:hidden [@media(max-height:30rem)]:hidden" aria-hidden />
      <nav
        data-slot="bar"
        aria-label="Shortcuts"
        className="fixed inset-x-0 bottom-0 z-20 border-t bg-sidebar pb-[env(safe-area-inset-bottom)] text-sidebar-foreground lg:hidden [@media(max-height:30rem)]:hidden"
      >
        <ul className="mx-auto flex h-16 max-w-lg items-stretch px-1 *:flex *:min-w-0 *:flex-auto">
          {items.map(({ href, label, icon: Icon }) => {
            const active = href === current?.href;
            return (
              <li key={href}>
                <Link href={href} aria-current={active ? "page" : undefined} className={cn(PLACE, active && "font-semibold text-brand-text forced-colors:underline")}>
                  <Icon className={cn("size-5.5 shrink-0", active && "fill-current/20")} aria-hidden />
                  <span className="max-w-full truncate pb-0.5">{label}</span>
                </Link>
              </li>
            );
          })}
          <li>
            <Dialog.Trigger handle={menu} className={cn(PLACE, elsewhere && "font-semibold text-brand-text")}>
              <MenuIcon className="size-5.5 shrink-0" aria-hidden />
              <span className="pb-0.5">More</span>
            </Dialog.Trigger>
          </li>
        </ul>
      </nav>
    </>
  );
}
