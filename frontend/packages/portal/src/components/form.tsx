"use client";

import { useId, useState, type ComponentProps, type FormEvent, type ReactNode } from "react";
import { flushSync } from "react-dom";
import { ApiFailure, errorText } from "../lib/session";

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
    <div className="space-y-1">
      <label htmlFor={id} className="block text-sm font-medium">
        {label}
      </label>
      {children({
        id,
        "aria-invalid": error ? true : undefined,
        "aria-describedby": note ? `${id}-note` : undefined,
      })}
      {note && (
        <p id={`${id}-note`} className={`text-sm ${error ? "text-error" : "text-base-content/75"}`}>
          {note}
        </p>
      )}
    </div>
  );
}

export function Field({ label, hint, error, ...input }: Omit<ComponentProps<"input">, "id"> & Around) {
  return (
    <Labelled label={label} hint={hint} error={error}>
      {(props) => <input {...props} className={`input w-full ${error ? "input-error" : ""}`} {...input} />}
    </Labelled>
  );
}

export function TextArea({ label, hint, error, ...input }: Omit<ComponentProps<"textarea">, "id"> & Around) {
  return (
    <Labelled label={label} hint={hint} error={error}>
      {(props) => (
        <textarea {...props} rows={3} className={`textarea w-full ${error ? "textarea-error" : ""}`} {...input} />
      )}
    </Labelled>
  );
}

export function Select({ label, hint, error, children, ...input }: Omit<ComponentProps<"select">, "id"> & Around) {
  return (
    <Labelled label={label} hint={hint} error={error}>
      {(props) => (
        <select {...props} className={`select w-full ${error ? "select-error" : ""}`} {...input}>
          {children}
        </select>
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
  return (
    <div className="flex items-start gap-3">
      <input
        id={id}
        type="checkbox"
        className={toggle ? "toggle toggle-primary" : "checkbox checkbox-primary"}
        aria-describedby={hint ? `${id}-note` : undefined}
        {...input}
      />
      <div>
        <label htmlFor={id}>{label}</label>
        {hint && (
          <p id={`${id}-note`} className="text-sm text-base-content/75">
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
  return (
    <div role="alert" className={children ? "alert alert-soft alert-error" : "sr-only"}>
      {children}
    </div>
  );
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
    <button
      type="submit"
      className={`btn ${danger ? "btn-error" : "btn-primary"} ${small ? "" : "w-full"}`}
      aria-disabled={pending}
    >
      {pending && <span className="loading loading-spinner loading-sm" aria-hidden />}
      {children}
    </button>
  );
}

export const text = (data: FormData, name: string) => {
  const value = data.get(name);
  return typeof value === "string" ? value : "";
};
/** What was typed, or undefined if the field is empty. */
export const optional = (data: FormData, name: string) => text(data, name).trim() || undefined;
