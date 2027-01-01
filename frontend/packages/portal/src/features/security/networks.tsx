"use client";

import { MapPin, X } from "lucide-react";
import { useRef, useState } from "react";
import { Field } from "../../components/form";
import { network } from "../../lib/format";
import { networkError } from "../../lib/networks";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";

/** What somebody typed, as single networks. */
const typed = (text: string) => text.split(/[\s,;]+/).filter(Boolean);
/** With what stands in the field and was not added yet: people forget the button. */
export const allNetworks = (list: readonly string[], data: FormData) => {
  const open = data.get("network");
  return [...new Set([...list, ...(typeof open === "string" ? typed(open) : [])])];
};

/** The networks from which something can be opened, one in each row. The list is that of the window around it. */
export function NetworkList({ list, change, mine, error }: {
  list: readonly string[];
  change: (list: string[]) => void;
  /** Where this person is now. */
  mine: string;
  error?: string;
}) {
  const field = useRef<HTMLDivElement>(null);
  const [wrong, setWrong] = useState<string | null>(null);
  const input = () => field.current?.querySelector("input");
  const add = (more: string[]) => change([...new Set([...list, ...more])]);
  function take() {
    const now = input();
    if (!now) return;
    const all = typed(now.value);
    const refused = all.filter((one) => networkError(one));
    add(all.filter((one) => !refused.includes(one)));
    setWrong(refused.map(networkError)[0] ?? null);
    // What is wrong stays, to be corrected.
    now.value = refused.join(" ");
    now.focus();
  }
  const known = list.some((one) => one === mine || one === `${mine}/32` || one === `${mine}/128`);
  return (
    <div className="space-y-4">
      {list.length > 0 ? (
        <ul aria-label="Allowed networks" className="divide-y rounded-lg border">
          {list.map((one) => (
            <li key={one} className="flex items-center justify-between gap-2 py-1 pr-1 pl-3">
              <span className="min-w-0 font-mono text-[13px] break-all">{network(one)}</span>
              <Button
                variant="ghost"
                size="icon"
                aria-label={`Remove ${network(one)}`}
                onClick={() => {
                  change(list.filter((other) => other !== one));
                  // The button goes away. An error was about the old list.
                  input()?.focus();
                  input()?.dispatchEvent(new Event("input", { bubbles: true }));
                }}
              >
                <X aria-hidden />
              </Button>
            </li>
          ))}
        </ul>
      ) : (
        <p>The list is empty, so people can sign in from everywhere.</p>
      )}
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-muted/60 px-3 py-2">
        <span className="flex min-w-0 items-center gap-2">
          <MapPin className="size-4 shrink-0 text-muted-foreground" aria-hidden />
          <span className="min-w-0">Your address now: <strong className="font-mono text-[13px] font-medium break-all">{mine}</strong></span>
        </span>
        {known ? <span className="text-muted-foreground">In the list</span> : <Button variant="outline" size="sm" onClick={() => add([mine])}>Add your address</Button>}
      </div>
      <div ref={field} className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <Field
            label="Another address or network"
            name="network"
            placeholder="203.0.113.7 or 203.0.113.0/24"
            hint="At most 20 in the list."
            error={wrong ?? error}
            onInput={() => setWrong(null)}
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            onKeyDown={(event) => {
              // It would send the whole window.
              if (event.key !== "Enter" || !event.currentTarget.value.trim()) return;
              event.preventDefault();
              take();
            }}
          />
        </div>
        <div className="pt-6.5"><Button variant="outline" onClick={take}>Add</Button></div>
      </div>
    </div>
  );
}

/** What people who are no technicians have to know before they limit anything to a network. */
export function NetworkAdvice() {
  return (
    <Alert tone="info">
      <p>
        Enter the address that your office has <strong className="font-medium">on the internet</strong>. If you are in the office now, it is your
        address below. Addresses such as 192.168.1.5 are only known inside the office and do not work here.
      </p>
      <p>
        Many internet lines get a new address from time to time, and then nobody gets in. Ask your internet provider for a fixed address
        first.
      </p>
    </Alert>
  );
}

/** One in each line, for reading. */
export function Networks({ list }: { list: readonly string[] }) {
  return (
    <ul className="space-y-1">
      {list.map((one) => <li key={one} className="font-mono text-[13px] break-all">{network(one)}</li>)}
    </ul>
  );
}
