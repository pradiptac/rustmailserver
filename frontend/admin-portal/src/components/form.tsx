"use client";

import { useId, useState, type ComponentProps, type FormEvent, type ReactNode } from "react";
import { ApiFailure, errorText } from "@/lib/session";

type FieldProps = Omit<ComponentProps<"input">, "id"> & {
  label: string;
  hint?: string;
  error?: string;
};

export function Field({ label, hint, error, ...input }: FieldProps) {
  const id = useId();
  const note = error ?? hint;
  return (
    <div className="space-y-1">
      <label htmlFor={id} className="block text-sm font-medium">
        {label}
      </label>
      <input
        id={id}
        className={`input w-full ${error ? "input-error" : ""}`}
        aria-invalid={error ? true : undefined}
        aria-describedby={note ? `${id}-note` : undefined}
        {...input}
      />
      {note && (
        <p id={`${id}-note`} className={`text-sm ${error ? "text-error" : "opacity-80"}`}>
          {note}
        </p>
      )}
    </div>
  );
}

/** Runs one submission at a time and keeps the error it ended with. */
export function useSubmit(action: (data: FormData) => Promise<void>) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (pending) return;
    setPending(true);
    setError(null);
    try {
      await action(new FormData(event.currentTarget));
    } catch (failure) {
      setError(failure);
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
    message: error && Object.keys(fields).length === 0 ? errorText(error) : null,
  };
}

export function ErrorAlert({ children }: { children: ReactNode }) {
  return (
    <div role="alert" className={children ? "alert alert-soft alert-error" : "sr-only"}>
      {children}
    </div>
  );
}

export function SubmitButton({ pending, children }: { pending: boolean; children: ReactNode }) {
  return (
    // Not `disabled`: that would drop the keyboard focus.
    <button type="submit" className="btn btn-primary w-full" aria-disabled={pending}>
      {pending && <span className="loading loading-spinner loading-sm" aria-hidden />}
      {children}
    </button>
  );
}

export const text = (data: FormData, name: string) => {
  const value = data.get(name);
  return typeof value === "string" ? value : "";
};
