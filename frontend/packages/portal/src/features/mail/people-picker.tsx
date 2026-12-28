"use client";

import { Check } from "lucide-react";
import { useEffect, useId, useState, type KeyboardEvent } from "react";
import { errorText } from "../../lib/session";
import { useList } from "../../lib/use-api";
import { Button } from "../../ui/button";
import { Input } from "../../ui/input";
import { addable, byAddress, matching, sameChoice, toggled, type Person } from "./choosing";
import { type Mailbox } from "../../lib/api-types";

/** As many rows as the API gives at once. */
const PAGE = 200;
/** The order needs all of them. Beyond this, people search. */
const AT_ONCE = 1000;

/**
 * Chooses many mailboxes of one domain. The list is one stop for the Tab key: arrows
 * move in it, Space chooses. So it can be used with 500 of them as well.
 */
export function PeoplePicker({ domain, peopleOnly, without, most, chosen, choose, error: given }: {
  domain: { id: string; name: string };
  /** Leaves out shared mailboxes. */
  peopleOnly?: boolean;
  /** ID of a mailbox that makes no sense here. */
  without?: string;
  most: number;
  chosen: Person[];
  choose: (chosen: Person[]) => void;
  error?: string;
}) {
  const id = useId();
  const [typed, setTyped] = useState("");
  const [wanted, setWanted] = useState("");
  const [onlyChosen, setOnlyChosen] = useState(false);
  const [active, setActive] = useState(0);
  // An error belongs to the people it was given for.
  const [refused, setRefused] = useState({ given, chosen });
  if (refused.given !== given) setRefused({ given, chosen });
  const error = sameChoice(refused.chosen, chosen) ? given : undefined;
  useEffect(() => {
    // Waits until people stop typing: searching has a small limit.
    const timer = setTimeout(() => setWanted(typed.trim()), 300);
    return () => clearTimeout(timer);
  }, [typed]);
  const found = useList(
    "/api/v1/mailboxes",
    { domain: domain.id, kind: peopleOnly ? "person" : undefined, search: wanted || undefined, limit: PAGE },
  );
  const boxes: Mailbox[] = found.rows;
  const { more: next, loadingMore, error: failed } = found;
  useEffect(() => {
    if (next && !loadingMore && !failed && boxes.length < AT_ONCE) void next();
  }, [next, loadingMore, failed, boxes.length]);
  const rows: (Person & { note?: string })[] = onlyChosen
    ? byAddress(matching(chosen, typed))
    : byAddress(boxes)
        .filter((box) => box.status !== "deleting" && box.status !== "purging" && box.id !== without)
        .map((box) => ({
          id: box.id,
          address: box.address,
          display_name: box.display_name,
          note: box.status === "suspended" ? "Suspended" : box.kind === "shared" ? "Shared" : undefined,
        }));
  const at = Math.min(active, Math.max(rows.length - 1, 0));
  const isChosen = new Set(chosen.map((person) => person.id));
  const more = onlyChosen ? null : addable(chosen, rows, most);
  const full = chosen.length >= most;

  const go = (index: number) => {
    setActive(index);
    document.getElementById(`${id}-${index}`)?.scrollIntoView({ block: "nearest" });
  };
  const onKeyDown = (event: KeyboardEvent) => {
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: rows.length - 1, PageDown: at + 10, PageUp: at - 10 }[event.key];
    const row = rows[at];
    if (to !== undefined) go(Math.max(0, Math.min(to, rows.length - 1)));
    else if (event.key === " " && row) choose(toggled(chosen, row, most));
    else return;
    event.preventDefault();
  };
  const loading = !onlyChosen && (found.loading || wanted !== typed.trim());
  const nothing = found.error && !onlyChosen
    ? errorText(found.error)
    : onlyChosen && chosen.length === 0
      ? "Nobody is chosen yet."
      : typed.trim()
        ? "Nothing found."
        : `There is no mailbox in ${domain.name} yet.`;

  return (
    <fieldset className="min-w-0 space-y-2">
      <legend className="mb-1.5 text-sm font-medium">Members</legend>
      <div className="flex items-center gap-2">
        <Input
          type="search"
          aria-label="Search mailboxes"
          placeholder="Search by name or address"
          autoComplete="off"
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? `${id}-error` : undefined}
          aria-controls={`${id}-list`}
          value={typed}
          className="min-w-0 flex-1"
          onChange={(event) => {
            setTyped(event.target.value);
            setActive(0);
          }}
          onKeyDown={(event) => {
            // Enter would send the form before anybody was chosen.
            if (event.key === "Enter") event.preventDefault();
            if (event.key === "ArrowDown") {
              event.preventDefault();
              document.getElementById(`${id}-list`)?.focus();
            }
          }}
        />
        <Button
          variant={onlyChosen ? "default" : "outline"}
          aria-pressed={onlyChosen}
          onClick={() => {
            setOnlyChosen(!onlyChosen);
            setActive(0);
          }}
        >
          Only chosen
        </Button>
      </div>
      {error && <p id={`${id}-error`} className="text-sm text-destructive">{error}</p>}
      <ul
        id={`${id}-list`}
        role="listbox"
        aria-multiselectable="true"
        aria-label={`Mailboxes of ${domain.name}`}
        aria-activedescendant={rows[at] ? `${id}-${at}` : undefined}
        tabIndex={0}
        onKeyDown={onKeyDown}
        className={rows.length > 0 && !loading ? "group/people max-h-60 overflow-y-auto rounded-xl border bg-popover p-1 text-sm" : "hidden"}
      >
        {rows.map((row, index) => {
          const selected = isChosen.has(row.id);
          return (
            <li
              key={row.id}
              id={`${id}-${index}`}
              role="option"
              aria-selected={selected}
              aria-disabled={(!selected && full) || undefined}
              className={`flex cursor-pointer items-center gap-3 rounded-lg px-3 py-2 hover:bg-muted aria-disabled:cursor-default aria-disabled:text-muted-foreground ${index === at ? "group-focus/people:outline-2 group-focus/people:-outline-offset-2 group-focus/people:outline-ring" : ""}`}
              onClick={() => {
                setActive(index);
                choose(toggled(chosen, row, most));
              }}
            >
              <span className={`grid size-4.5 shrink-0 place-items-center rounded-[5px] border ${selected ? "border-primary bg-primary text-primary-foreground" : "border-input bg-card"}`} aria-hidden>
                {selected && <Check className="size-3.5" strokeWidth={3} />}
              </span>
              <span className="min-w-0 flex-1">
                <span className="block wrap-anywhere">{row.address}</span>
                {row.display_name && <span className="block break-words text-muted-foreground">{row.display_name}</span>}
              </span>
              {row.note && <span className="shrink-0 text-muted-foreground">{row.note}</span>}
            </li>
          );
        })}
      </ul>
      {(loading || rows.length === 0) && (
        <p className="rounded-xl border border-dashed px-3 py-4 text-center text-sm text-muted-foreground">{loading ? "Searching…" : nothing}</p>
      )}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p role="status" className="text-sm text-muted-foreground tabular-nums">
          {chosen.length} of {most} chosen{full && ", more are not possible"}
        </p>
        <span className="flex flex-wrap gap-1">
          {!onlyChosen && !loading && found.more && (
            <Button variant="ghost" size="sm" aria-disabled={found.loadingMore} onClick={() => !found.loadingMore && void found.more?.()}>Show more</Button>
          )}
          {!loading && more && more.length > 1 && (
            <Button variant="ghost" size="sm" onClick={() => choose([...chosen, ...more])}>Choose all shown</Button>
          )}
          {chosen.length > 1 && <Button variant="ghost" size="sm" onClick={() => choose([])}>Choose none</Button>}
        </span>
      </div>
    </fieldset>
  );
}
