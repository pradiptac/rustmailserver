"use client";

import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { errorText } from "../lib/session";
import { Input } from "../ui/input";

export type Choice = { id: string; name: string; detail?: string | null };

/**
 * A form field to choose one of many by its name. The value in the form is the
 * ID. `find` gets what was typed, at first an empty text.
 */
export function Picker({ label, name, hint, error, required = true, initial, find, onChoose }: {
  label: string;
  name: string;
  hint?: string;
  error?: string;
  required?: boolean;
  initial?: Choice;
  find: (typed: string) => Promise<Choice[]>;
  onChoose?: (choice: Choice | null) => void;
}) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const [typed, setTyped] = useState(initial?.name ?? "");
  const [chosen, setChosen] = useState<Choice | null>(initial ?? null);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const [found, setFound] = useState<{ for: string; rows: Choice[]; error?: string } | null>(null);
  const latest = useRef(find);
  useEffect(() => {
    latest.current = find;
  });
  const wanted = chosen ? "" : typed.trim();

  useEffect(() => {
    if (!open) return;
    let current = true;
    // Waits until people stop typing: searching has a small limit.
    const timer = setTimeout(
      () => {
        latest.current(wanted).then(
          (rows) => current && setFound({ for: wanted, rows }),
          (failure: unknown) => current && setFound({ for: wanted, rows: [], error: errorText(failure) }),
        );
      },
      wanted ? 300 : 0,
    );
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [open, wanted]);
  useEffect(() => {
    input.current?.setCustomValidity(
      required && !chosen ? "Choose one from the list." : !chosen && typed.trim() ? "Choose one from the list, or leave this empty." : "",
    );
  }, [chosen, required, typed]);

  const result = found?.for === wanted ? found : null;
  const rows = result?.rows ?? [];
  const choose = (choice: Choice) => {
    setChosen(choice);
    setTyped(choice.name);
    setOpen(false);
    onChoose?.(choice);
  };
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (!open) return setOpen(true);
      const step = event.key === "ArrowDown" ? 1 : -1;
      if (rows.length > 0) setActive((active + step + rows.length) % rows.length);
    } else if (event.key === "Enter" && open) {
      event.preventDefault();
      const row = rows[active];
      if (row) choose(row);
    } else if (event.key === "Escape" && open) {
      // Closes the list only, not the dialog around it.
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
    }
  };
  const note = error ?? hint;
  return (
    <div className="space-y-1.5">
      <label htmlFor={id} className="block text-sm font-medium">{label}</label>
      <Input
        ref={input}
        id={id}
        role="combobox"
        aria-expanded={open}
        aria-controls={`${id}-list`}
        aria-autocomplete="list"
        aria-activedescendant={open && rows[active] ? `${id}-${active}` : undefined}
        aria-invalid={error ? true : undefined}
        aria-describedby={note ? `${id}-note` : undefined}
        autoComplete="off"
        placeholder="Type a part of the name"
        value={typed}
        required={required}
        onFocus={() => !chosen && setOpen(true)}
        onClick={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onKeyDown={onKeyDown}
        onChange={(event) => {
          setTyped(event.target.value);
          setActive(0);
          setOpen(true);
          if (chosen) {
            setChosen(null);
            onChoose?.(null);
          }
        }}
      />
      <input type="hidden" name={name} value={chosen?.id ?? ""} />
      {/* In the flow of the page: a dialog would cut off a list that floats. */}
      <ul
        id={`${id}-list`}
        role="listbox"
        aria-label={label}
        className={open ? "max-h-56 overflow-y-auto rounded-xl border bg-popover p-1 text-sm shadow-sm" : "hidden"}
      >
        {rows.map((row, index) => (
          <li
            key={row.id}
            id={`${id}-${index}`}
            role="option"
            aria-selected={index === active}
            className={`flex cursor-pointer justify-between gap-4 rounded-lg px-3 py-2 ${index === active ? "bg-accent text-accent-foreground outline-2 -outline-offset-2 outline-ring" : ""}`}
            // Keeps the focus in the field.
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => choose(row)}
            onMouseEnter={() => setActive(index)}
          >
            <span className="min-w-0 break-words">{row.name}</span>
            {row.detail && <span className="truncate text-muted-foreground">{row.detail}</span>}
          </li>
        ))}
      </ul>
      {open && (
        <p role="status" className={rows.length > 0 ? "sr-only" : "px-1 text-sm text-muted-foreground"}>
          {!result ? "Searching…" : (result.error ?? (rows.length > 0 ? `${rows.length} found` : "Nothing found."))}
        </p>
      )}
      {note && <p id={`${id}-note`} className={`text-sm ${error ? "text-destructive" : "text-muted-foreground"}`}>{note}</p>}
    </div>
  );
}
