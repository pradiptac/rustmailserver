"use client";

import { Search } from "lucide-react";
import Link from "next/link";
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import type { SearchHits } from "../lib/api-types";
import type { SearchPlaces } from "../lib/portal";
import { errorText } from "../lib/session";

const KINDS = [
  ["resellers", "Resellers"],
  ["customers", "Customers"],
  ["domains", "Domains"],
  ["mailboxes", "Mailboxes"],
] as const;

/** Finds customers, domains and mailboxes by a part of their name. */
export function SearchBox({ places }: { places: SearchPlaces }) {
  const box = useRef<HTMLDivElement>(null);
  const [text, setText] = useState("");
  const [open, setOpen] = useState(false);
  const [found, setFound] = useState<{ for: string; hits?: SearchHits; error?: string } | null>(null);
  const wanted = text.trim();

  useEffect(() => {
    if (wanted.length < 2) return;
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
  }, [wanted]);

  const result = found?.for === wanted ? found : null;
  const groups = KINDS.flatMap(([kind, label]) => {
    const place = places[kind];
    const hits = result?.hits?.[kind] ?? [];
    return place && hits.length > 0 ? [{ kind, label, place, hits }] : [];
  });
  const count = groups.reduce((sum, group) => sum + group.hits.length, 0);
  const close = () => {
    setOpen(false);
    setText("");
  };

  return (
    <div
      ref={box}
      role="search"
      className="relative w-full max-w-md min-w-0"
      onKeyDown={(event) => {
        if (event.key !== "Escape") return;
        setOpen(false);
        box.current?.querySelector("input")?.focus();
      }}
      onBlur={(event) => {
        if (!box.current?.contains(event.relatedTarget)) setOpen(false);
      }}
    >
      <label className="input input-sm w-full">
        <Search className="size-4 shrink-0 opacity-75" aria-hidden />
        <input
          type="search"
          value={text}
          placeholder="Search"
          aria-label={`Search ${KINDS.filter(([kind]) => places[kind])
            .map(([, label]) => label.toLowerCase())
            .join(", ")}`}
          onFocus={() => setOpen(true)}
          onChange={(event) => {
            setText(event.target.value);
            setOpen(true);
          }}
        />
      </label>
      <p role="status" className="sr-only">
        {open && result ? (result.error ?? `${count} found`) : ""}
      </p>
      {open && wanted.length >= 2 && (
        <div className="absolute inset-x-0 top-full z-20 mt-2 max-h-96 overflow-y-auto rounded-box border border-base-300 bg-base-100 p-2 shadow-lg max-sm:fixed max-sm:inset-x-4 max-sm:top-14">
          {!result && <p className="px-3 py-2 text-base-content/75">Searching…</p>}
          {result?.error && <p className="px-3 py-2 text-error">{result.error}</p>}
          {result?.hits && count === 0 && (
            <p className="px-3 py-2 text-base-content/75">Nothing found for “{wanted}”.</p>
          )}
          {groups.map(({ kind, label, place, hits }) => (
            <div key={kind}>
              <p className="px-3 pt-2 text-xs font-semibold text-base-content/75">{label}</p>
              <ul className="menu w-full p-0">
                {hits.map((hit) => (
                  <li key={hit.id}>
                    <Link href={place(hit.id)} onClick={close} className="justify-between gap-4">
                      <span className="min-w-0 break-words">{"address" in hit ? hit.address : hit.name}</span>
                      {"customer_name" in hit && (
                        <span className="truncate text-base-content/75">{hit.customer_name}</span>
                      )}
                    </Link>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
