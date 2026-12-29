"use client";

import { AppWindow, Building, Globe, Inbox, Search, Store, type LucideIcon } from "lucide-react";
import Link from "next/link";
import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { api } from "../lib/api";
import type { SearchHits } from "../lib/api-types";
import type { MenuItem, SearchPlaces } from "../lib/portal";
import { errorText } from "../lib/session";
import { buttonLook } from "../ui/button";
import { cn } from "../ui/cn";
import { Dialog, DialogPopup } from "../ui/dialog";

const KINDS = [
  ["resellers", "Resellers", Store],
  ["customers", "Customers", Building],
  ["domains", "Domains", Globe],
  ["mailboxes", "Mailboxes", Inbox],
] as const;

type Hit = { key: string; href: string; name: string; detail?: string | null; icon: LucideIcon; external?: boolean };

/** Everything the API and the menu have for these words. */
function useHits(text: string, places: SearchPlaces | undefined, pages: readonly MenuItem[]) {
  const [found, setFound] = useState<{ for: string; hits?: SearchHits; error?: string } | null>(null);
  const wanted = text.trim();
  const asks = Boolean(places) && wanted.length >= 2;
  useEffect(() => {
    if (!asks) return;
    let current = true;
    // Waits until people stop typing: searching has a small limit.
    const timer = setTimeout(() => {
      api("get", "/api/v1/search", { query: { q: wanted } }).then(
        (hits) => current && setFound({ for: wanted, hits }),
        (failure: unknown) => current && setFound({ for: wanted, error: errorText(failure) }),
      );
    }, 300);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [asks, wanted]);

  const result = asks && found?.for === wanted ? found : null;
  const things = KINDS.flatMap(([kind, label, icon]) => {
    const place = places?.[kind];
    const hits = result?.hits?.[kind] ?? [];
    if (!place || hits.length === 0) return [];
    return [{
      label,
      hits: hits.map((hit): Hit => ({
        key: `${kind} ${hit.id}`,
        href: place(hit.id),
        name: "address" in hit ? hit.address : hit.name,
        detail: "customer_name" in hit ? hit.customer_name : null,
        icon,
      })),
    }];
  });
  const words = wanted.toLowerCase();
  const menu = pages
    .filter((page) => page.label.toLowerCase().includes(words))
    .map((page): Hit => ({ key: `page ${page.href}`, href: page.href, name: page.label, icon: page.icon ?? AppWindow, external: page.external }));
  const groups = menu.length > 0 ? [...things, { label: "Pages", hits: menu }] : things;
  return { groups, searching: asks && !result, error: result?.error, wanted };
}

function Finder({ places, pages, label, close }: {
  places?: SearchPlaces;
  pages: readonly MenuItem[];
  label: string;
  close: () => void;
}) {
  const id = useId();
  const list = useRef<HTMLDivElement>(null);
  const [text, setText] = useState("");
  /** The key of a hit that somebody chose. It stays marked when others come in above it. */
  const [marked, setMarked] = useState<string | null>(null);
  /** Enter was pressed before the answer was there. */
  const [waiting, setWaiting] = useState(false);
  const { groups, searching, error, wanted } = useHits(text, places, pages);
  const keys = groups.flatMap((group) => group.hits.map((hit) => hit.key));
  const count = keys.length;
  const chosen = marked === null ? -1 : keys.indexOf(marked);
  // Nothing is marked by itself until everything is there: it would be another one a moment later.
  const active = chosen >= 0 || searching ? chosen : 0;
  const option = (index: number) => list.current?.querySelectorAll<HTMLElement>("[role=option]")[index];
  useEffect(() => {
    if (waiting && !searching) list.current?.querySelector<HTMLElement>("[role=option]")?.click();
  }, [waiting, searching]);

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Enter" && active < 0) {
      event.preventDefault();
      setWaiting(true);
    }
    if (count === 0) return;
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step) {
      event.preventDefault();
      const next = active < 0 && step < 0 ? count - 1 : (active + step + count) % count;
      setMarked(keys[next] ?? null);
      setWaiting(false);
      option(next)?.scrollIntoView({ block: "nearest" });
    } else if (event.key === "Enter") {
      event.preventDefault();
      option(active)?.click();
    }
  };

  return (
    <>
      <div className="relative border-b">
        <Search className="pointer-events-none absolute start-4 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" aria-hidden />
        <input
          type="text"
          role="combobox"
          aria-expanded
          aria-controls={`${id}-list`}
          aria-autocomplete="list"
          aria-activedescendant={count > 0 && active >= 0 ? `${id}-${active}` : undefined}
          aria-label={label}
          placeholder={places ? "Name, domain or email address" : "Name of a page"}
          autoComplete="off"
          enterKeyHint="go"
          className="h-12 w-full bg-transparent ps-11 pe-4 text-base outline-none placeholder:text-muted-foreground sm:text-sm"
          value={text}
          onKeyDown={onKeyDown}
          onChange={(event) => {
            setText(event.target.value);
            setMarked(null);
            setWaiting(false);
          }}
        />
      </div>
      <div ref={list} id={`${id}-list`} role="listbox" aria-label="Found" tabIndex={-1} className="max-h-[min(24rem,60dvh)] overflow-y-auto p-2 text-sm">
        {groups.map((group, at) => {
          const before = groups.slice(0, at).reduce((sum, one) => sum + one.hits.length, 0);
          return (
            <div key={group.label} role="group" aria-label={group.label}>
              <p aria-hidden className="px-3 pt-2 pb-1 text-xs font-medium text-muted-foreground">{group.label}</p>
              {group.hits.map(({ key, href, name, detail, icon: Icon, external }, place) => {
                const index = before + place;
                const Way = external ? "a" : Link;
                return (
                  <Way
                    key={key}
                    id={`${id}-${index}`}
                    href={href}
                    {...(external && { target: "_blank", rel: "noopener" })}
                    role="option"
                    aria-selected={index === active}
                    tabIndex={-1}
                    className={`flex min-h-9 items-center gap-2.5 rounded-lg px-3 py-1.5 pointer-coarse:min-h-11 ${index === active ? "bg-accent text-accent-foreground outline-2 -outline-offset-2 outline-ring" : ""}`}
                    // Keeps the focus in the field.
                    onMouseDown={(event) => event.preventDefault()}
                    onMouseMove={() => setMarked(key)}
                    onClick={(event) => {
                      // With one of these the page opens elsewhere, and people go on here.
                      if (!event.ctrlKey && !event.metaKey && !event.shiftKey) close();
                    }}
                  >
                    <Icon className="size-4 shrink-0 opacity-75" aria-hidden />
                    <span className="min-w-0 break-words">{name}</span>
                    {detail && <span className="ml-auto max-w-[45%] truncate text-muted-foreground">{detail}</span>}
                  </Way>
                );
              })}
            </div>
          );
        })}
      </div>
      <p role="status" className={searching || error || count === 0 ? `px-5 pb-4 text-sm ${error ? "text-destructive" : "text-muted-foreground"}` : "sr-only"}>
        {searching ? "Searching…" : (error ?? (count > 0 ? `${count} found` : places && wanted.length === 1 ? "Type at least two characters." : `Nothing found for “${wanted}”.`))}
      </p>
    </>
  );
}

/** Finds customers, domains and mailboxes by a part of their name, and the pages of the menu. */
export function SearchBox({ places, pages }: { places?: SearchPlaces; pages: readonly MenuItem[] }) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const pressed = (event: globalThis.KeyboardEvent) => {
      if (event.key.toLowerCase() !== "k" || !(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) return;
      // Another window may hold something that somebody typed.
      if (document.querySelector("[data-slot=dialog], [data-slot=sheet]")) return;
      event.preventDefault();
      setOpen(true);
    };
    document.addEventListener("keydown", pressed);
    return () => document.removeEventListener("keydown", pressed);
  }, []);
  const kinds = KINDS.filter(([kind]) => places?.[kind]).map(([, label]) => label.toLowerCase());
  const label = `Search ${[...kinds, "pages"].join(", ")}`;
  return (
    <Dialog.Root open={open} onOpenChange={setOpen}>
      <Dialog.Trigger
        data-slot="search"
        aria-keyshortcuts="Control+K Meta+K"
        // On phones only the icon: the name of the portal needs the room.
        className={cn(
          buttonLook({ variant: "ghost", size: "icon" }),
          "size-9 overflow-hidden rounded-full pointer-coarse:size-10 sm:flex sm:w-full sm:max-w-xs sm:min-w-0 sm:shrink sm:justify-start sm:gap-3 sm:rounded-lg sm:bg-muted sm:px-3.5 sm:font-normal sm:text-muted-foreground sm:hover:border-input lg:mr-auto lg:h-10 lg:max-w-md",
        )}
      >
        <Search className="size-5 shrink-0 sm:size-4.5" aria-hidden />
        <span className="truncate max-sm:sr-only">{label}…</span>
        <kbd className="ml-auto shrink-0 rounded border bg-card px-1.5 font-sans text-xs leading-5 max-sm:hidden">Ctrl K</kbd>
      </Dialog.Trigger>
      <DialogPopup className="top-4 max-w-xl translate-y-0 overflow-hidden sm:top-[12vh]">
        <Dialog.Title className="sr-only">Search</Dialog.Title>
        <Finder places={places} pages={pages} label={label} close={() => setOpen(false)} />
      </DialogPopup>
    </Dialog.Root>
  );
}
