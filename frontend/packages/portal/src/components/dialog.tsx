"use client";

import { useEffect, useId, useLayoutEffect, useRef, type ReactNode } from "react";
import { ErrorAlert, SubmitButton, useSubmit } from "./form";

/**
 * A dialog that is open while it is rendered, so that its content starts fresh
 * each time:  {open && <Dialog title="…" close={() => setOpen(false)}>…</Dialog>}
 * The browser keeps the focus inside and gives it back afterwards.
 */
export function Dialog({ title, close, locked, children }: {
  title: string;
  close: () => void;
  /** Must not be closed by accident, for example while a secret is shown. */
  locked?: boolean;
  children: ReactNode;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const heading = useId();
  // Closed before it is taken off the page: only then the browser returns the focus.
  useLayoutEffect(() => {
    const element = dialog.current;
    if (element && !element.open) element.showModal();
    return () => element?.close();
  }, []);
  return (
    <dialog
      ref={dialog}
      className="modal"
      aria-labelledby={heading}
      onCancel={(event) => {
        event.preventDefault();
        if (!locked) close();
      }}
    >
      <div className="modal-box space-y-4">
        <h2 id={heading} className="text-lg font-semibold break-words">
          {title}
        </h2>
        {children}
      </div>
    </dialog>
  );
}

/** A form in a dialog. `action` throws what the API refused; after it, `close` is called. */
export function FormDialog({ title, submit, danger, close, action, children }: {
  title: string;
  /** Says what happens: "Create customer", not "OK". */
  submit: string;
  danger?: boolean;
  close: () => void;
  /** Answer `false` to stay open, for example to show a secret. */
  action: (data: FormData) => Promise<unknown>;
  children: ReactNode | ((fields: Record<string, string>) => ReactNode);
}) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    if ((await action(data)) !== false) close();
  });
  const form = useRef<HTMLFormElement>(null);
  const wrong = Object.keys(fields).join();
  useEffect(() => {
    if (wrong) form.current?.querySelector<HTMLElement>("[aria-invalid]")?.focus();
  }, [wrong]);
  return (
    <Dialog title={title} close={close} locked={pending}>
      <form ref={form} onSubmit={onSubmit} className="space-y-4">
        {typeof children === "function" ? children(fields) : children}
        {/* Next to the button: in a long dialog nobody would see it at the top. */}
        <ErrorAlert>{message}</ErrorAlert>
        <div className="modal-action">
          <button type="button" className="btn" onClick={() => !pending && close()}>
            Cancel
          </button>
          <SubmitButton pending={pending} danger={danger} small>
            {submit}
          </SubmitButton>
        </div>
      </form>
    </Dialog>
  );
}

/** A secret that the API gives only once: a password or a key. */
export function SecretDialog({ title, close, children }: {
  title: string;
  close: () => void;
  children: ReactNode;
}) {
  const { onSubmit, pending } = useSubmit(async () => close());
  return (
    <Dialog title={title} close={close} locked>
      {children}
      <form onSubmit={onSubmit} className="space-y-4">
        <label className="flex items-center gap-3">
          <input type="checkbox" className="checkbox checkbox-primary" required />
          I have saved it. It will not be shown again.
        </label>
        <div className="modal-action">
          <SubmitButton pending={pending} small>
            Done
          </SubmitButton>
        </div>
      </form>
    </Dialog>
  );
}
