"use client";

import { Bell, CircleCheck } from "lucide-react";
import { usePathname } from "next/navigation";
import { createContext, useContext, useState, type ReactNode } from "react";
import type { Dashboard } from "../lib/api-types";
import { number } from "../lib/format";
import { useApi } from "../lib/use-api";
import { buttonLook } from "../ui/button";
import { cn } from "../ui/cn";
import { Popover, PopoverPopup } from "../ui/popover";
import { Card, LoadError, Loading, Tasks, type Task } from "./ui";

export type AttentionItem = Task & { key: string };
/** What needs this person, the worst first. `loading`: nobody can say yet that there is nothing. */
export type Attention = { items: AttentionItem[]; loading: boolean };
/** Each portal finds its own; a hook, because some ask the API for more than the summary. */
export type AttentionHook = (summary: Dashboard | undefined) => Attention;

type Summary = ReturnType<typeof useApi<"/api/v1/summary">>;
const AttentionContext = createContext<(Attention & { summary: Summary }) | null>(null);

/** The bell and the dashboard show the same, so the API is asked once for both. */
export function AttentionProvider({ find: useFound, children }: { find: AttentionHook; children: ReactNode }) {
  const front = usePathname() === "/";
  // The API counts whole tables for it, so not every minute where only the bell shows it.
  const summary = useApi("/api/v1/summary", {}, () => (front ? 60_000 : 300_000));
  const { items, loading } = useFound(summary.data);
  return <AttentionContext value={{ summary, items, loading: loading || summary.loading }}>{children}</AttentionContext>;
}

function useAttention() {
  const context = useContext(AttentionContext);
  if (!context) throw new Error("only inside Shell");
  return context;
}
/** The figures of the dashboard, for the portal of the signed-in person. */
export const useSummary = () => useAttention().summary;

/** Without this, an empty list would look like something that is broken. */
function Nothing() {
  return (
    <p className="flex items-center gap-3 px-5 py-4 text-sm">
      <CircleCheck className="size-5 shrink-0 text-success-foreground" aria-hidden />
      Nothing at the moment.
    </p>
  );
}

/** What needs this person, as a part of the dashboard. */
export function AttentionCard() {
  const { items, loading } = useAttention();
  return (
    <Card title="Needs attention" flush>
      {items.length > 0 ? <Tasks items={items} /> : loading ? <Loading /> : <Nothing />}
    </Card>
  );
}

/** The same in the header, so that it is known on every page. */
export function AttentionBell() {
  const { items, loading, summary } = useAttention();
  const [open, setOpen] = useState(false);
  const count = items.length;
  const bad = items.some((item) => item.tone === "error");
  const unknown = summary.error !== null && summary.data === undefined;
  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Trigger data-slot="bell" className={cn(buttonLook({ variant: "ghost", size: "icon" }), "relative size-9 rounded-full pointer-coarse:size-10")}>
        <Bell className="size-5" aria-hidden />
        <span className="sr-only">Needs attention{count > 0 ? `: ${number(count)}` : ""}</span>
        {count > 0 && (
          <span
            aria-hidden
            className={cn(
              "absolute -top-0.5 -right-0.5 grid h-4.5 min-w-4.5 place-items-center rounded-full px-1 text-[0.6875rem] leading-none font-semibold tabular-nums",
              bad ? "bg-destructive text-destructive-ink" : "bg-warning text-black",
            )}
          >
            {count > 9 ? "9+" : count}
          </span>
        )}
      </Popover.Trigger>
      <PopoverPopup>
        <Popover.Title className="px-5 pt-4 pb-2 font-semibold">Needs attention</Popover.Title>
        {count > 0 ? (
          // Whoever chose one is on the way to it.
          <div onClick={(event) => (event.target as Element).closest("a") && setOpen(false)}>
            <Tasks items={items} />
          </div>
        ) : unknown ? (
          <div className="px-5 pb-5"><LoadError error={summary.error} retry={summary.reload} /></div>
        ) : loading ? <Loading /> : <Nothing />}
      </PopoverPopup>
    </Popover.Root>
  );
}
