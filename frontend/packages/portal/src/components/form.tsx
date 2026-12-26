"use client";

import { useId, useState, type ComponentProps, type FormEvent, type ReactNode } from "react";
import { flushSync } from "react-dom";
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
    <div className="space-y-1.5">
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
 * Runs one submission at a time and keeps the error it ended with. The first
 * wrong field gets the focus, and its error is then read aloud with it. Errors
 * of fields that the form does not show become a part of the message.
 */
export function useSubmit(action: (data: FormData) => Promise<unknown>) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [homeless, setHomeless] = useState<string | null>(null);
  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    // Of the form in a window that a part of this one has opened: React passes it on to here.
    if (event.target !== event.currentTarget) return;
    event.preventDefault();
    if (pending) return;
    const form = event.currentTarget;
    setPending(true);
    setError(null);
    setHomeless(null);
    try {
      await action(new FormData(form));
    } catch (failure) {
      // On the page at once, so that the form can be searched for it.
      flushSync(() => setError(failure));
      if (!(failure instanceof ApiFailure)) return;
      const missing = Object.values(failure.fields).filter((text) => !form.textContent.includes(text));
      setHomeless(missing.join(" ") || null);
      form.querySelector<HTMLElement>("[aria-invalid=true]")?.focus();
    } finally {
      setPending(false);
    }
  }
  const fields = error instanceof ApiFailure ? error.fields : {};
  return {
    onSubmit,
    pending,
    fields,
    // A message next to its field needs no second one above the form.
    message: homeless ?? (error && Object.keys(fields).length === 0 ? errorText(error) : null),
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
