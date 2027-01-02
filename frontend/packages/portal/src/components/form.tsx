"use client";

import { useEffect, useId, useRef, useState, type ComponentProps, type FormEvent, type ReactNode } from "react";
import { flushSync } from "react-dom";
import { CANCELLED, codeOf } from "../lib/failure";
import { planRefusal } from "../lib/refusals";
import { ApiFailure, errorText } from "../lib/session";
import { Alert } from "../ui/alert";
import { Button } from "../ui/button";
import { CheckboxInput, Input, NativeSelect, SwitchInput, Textarea } from "../ui/input";
import { Spinner } from "../ui/spinner";

type Around = { label: string; hint?: ReactNode; error?: string };

/** Label, input and what belongs to it. `input` gets the attributes that connect them. */
function Labelled({ label, hint, error, children }: Around & {
  children: (props: {
    id: string;
    "aria-invalid": true | undefined;
    "aria-describedby": string | undefined;
  }) => ReactNode;
}) {
  const id = useId();
  const note = error ?? hint;
  return (
    <div data-slot="field" className="space-y-1.5">
      <label htmlFor={id} className="block text-sm font-medium">
        {label}
      </label>
      {children({
        id,
        "aria-invalid": error ? true : undefined,
        "aria-describedby": note ? `${id}-note` : undefined,
      })}
      {note && (
        <p id={`${id}-note`} className={`text-sm ${error ? "text-destructive" : "text-muted-foreground"}`}>
          {note}
        </p>
      )}
    </div>
  );
}

export function Field({ label, hint, error, ...input }: Omit<ComponentProps<"input">, "id"> & Around) {
  return (
    <Labelled label={label} hint={hint} error={error}>
      {(props) => <Input {...props} {...input} />}
    </Labelled>
  );
}

export function TextArea({ label, hint, error, ...input }: Omit<ComponentProps<"textarea">, "id"> & Around) {
  return (
    <Labelled label={label} hint={hint} error={error}>
      {(props) => <Textarea {...props} rows={3} {...input} />}
    </Labelled>
  );
}

export function Select({ label, hint, error, children, ...input }: Omit<ComponentProps<"select">, "id"> & Around) {
  return (
    <Labelled label={label} hint={hint} error={error}>
      {(props) => (
        <NativeSelect {...props} {...input}>
          {children}
        </NativeSelect>
      )}
    </Labelled>
  );
}

/** One yes or no. `toggle` for something that applies at once. */
export function Checkbox({ label, hint, toggle, ...input }: Omit<ComponentProps<"input">, "id" | "type"> & {
  label: ReactNode;
  hint?: ReactNode;
  toggle?: boolean;
}) {
  const id = useId();
  const Box = toggle ? SwitchInput : CheckboxInput;
  return (
    <div className="flex items-start gap-3">
      <Box id={id} className="mt-0.5" aria-describedby={hint ? `${id}-note` : undefined} {...input} />
      <div className="min-w-0 text-sm">
        <label htmlFor={id} className="font-medium">{label}</label>
        {hint && (
          <p id={`${id}-note`} className="text-sm text-muted-foreground">
            {hint}
          </p>
        )}
      </div>
    </div>
  );
}

/**
 * The names of errors that were about what somebody changes now. A group (`fieldset`, or `data-together` for
 * fields that are compared with each other) is one answer. A field without a name is not sent, so
 * it changes nothing: the search of a list, or "Show what I type". Errors are found by their text;
 * where many can be the same, as in rows, `data-about` has the name.
 */
function outdated(target: EventTarget | null, fields: Record<string, string>) {
  if (!(target instanceof HTMLInputElement || target instanceof HTMLSelectElement || target instanceof HTMLTextAreaElement) || !target.name) return [];
  const about = target.closest<HTMLElement>("[data-about]")?.dataset.about;
  if (about) return [about];
  const around = target.closest("[data-together]") ?? target.closest("fieldset, [data-slot=field]");
  const note = document.getElementById(target.getAttribute("aria-describedby") ?? "");
  const shown = `${around?.textContent ?? ""}\n${note?.textContent ?? ""}`;
  const found = Object.keys(fields).filter((name) => shown.includes(fields[name] ?? ""));
  // The same words can stand at another field, which still has its old value.
  const same = found.filter((name) => name === target.name);
  return same.length > 0 && !around?.matches("[data-together]") ? same : found;
}

/**
 * Runs one submission at a time and keeps the error it ended with. The first
 * wrong field gets the focus, and its error is then read aloud with it. Errors
 * of fields that the form does not show become a part of the message. An error
 * goes as soon as its field changes, because it was about the old value.
 */
export function useSubmit(action: (data: FormData) => Promise<unknown>) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [homeless, setHomeless] = useState<string | null>(null);
  /** Errors about something that was changed since. */
  const [old, setOld] = useState<string[]>([]);
  const listening = useRef<AbortController>(null);
  useEffect(() => () => listening.current?.abort(), []);
  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    // Of the form in a window that a part of this one has opened: React passes it on to here.
    if (event.target !== event.currentTarget) return;
    event.preventDefault();
    if (pending) return;
    const form = event.currentTarget;
    setPending(true);
    setError(null);
    setHomeless(null);
    setOld([]);
    listening.current?.abort();
    try {
      await action(new FormData(form));
    } catch (failure) {
      // Nothing was sent, and the form is as it was.
      if (codeOf(failure) === CANCELLED) return;
      // On the page at once, so that the form can be searched for it.
      flushSync(() => setError(failure));
      if (!(failure instanceof ApiFailure)) return;
      const missing = Object.values(failure.fields).filter((text) => !form.textContent.includes(text));
      setHomeless(missing.join(" ") || null);
      const wrong = form.querySelector<HTMLElement>("[aria-invalid=true]");
      // Behind "More settings" nobody would see it, and it could not take the focus.
      const closed = wrong?.closest("details");
      const opens = closed && !closed.open;
      if (opens) closed.open = true;
      // What is just unfolding takes the focus a moment later.
      const focus = (tries: number) => {
        wrong?.focus();
        if (tries && document.activeElement !== wrong) requestAnimationFrame(() => focus(tries - 1));
      };
      focus(opens ? 10 : 0);
      listening.current = new AbortController();
      // At the window, after React: drawn again before React knows what was typed, a field with a
      // value of its own would get the old one back, and the first key would be lost.
      window.addEventListener("input", ({ target }) => {
        if (!(target instanceof Node) || !form.contains(target)) return;
        const gone = outdated(target, failure.fields);
        if (gone.length > 0) setOld((before) => [...before, ...gone]);
        // Said by the form itself about all of it, such as "Nothing is chosen yet."
        if (Object.keys(failure.fields).length === 0 && failure.code === "INVALID") setError(null);
      }, { signal: listening.current.signal });
    } finally {
      setPending(false);
    }
  }
  const given = error instanceof ApiFailure ? error.fields : {};
  const fields = Object.fromEntries(Object.entries(given).filter(([name]) => !old.includes(name)));
  return {
    onSubmit,
    pending,
    fields,
    // A message next to its field needs no second one above the form.
    message: [planRefusal(error), homeless].filter(Boolean).join(" ") || (error && Object.keys(given).length === 0 ? errorText(error) : null),
  };
}

export function ErrorAlert({ children }: { children: ReactNode }) {
  // Always there: screen readers only report changes of a region that they know.
  return <div role="alert" className={children ? "" : "sr-only"}>{children && <Alert tone="error">{children}</Alert>}</div>;
}

export function SubmitButton({ pending, small, danger, children }: {
  pending: boolean;
  /** As wide as its text, for dialogs and settings. */
  small?: boolean;
  danger?: boolean;
  children: ReactNode;
}) {
  return (
    // Not `disabled`: that would drop the keyboard focus.
    <Button type="submit" variant={danger ? "danger" : "default"} size={small ? "default" : "lg"} className={small ? "" : "w-full"} aria-disabled={pending}>
      {pending && <Spinner />}
      {children}
    </Button>
  );
}

export const text = (data: FormData, name: string) => {
  const value = data.get(name);
  return typeof value === "string" ? value : "";
};
/** What was typed, or undefined if the field is empty. */
export const optional = (data: FormData, name: string) => text(data, name).trim() || undefined;
