"use client";

import { useEffect, useId, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { currentQuestion, leavePlace, onQuestion, takePlace, type Question } from "../lib/confirm";
import { ApiFailure } from "../lib/failure";
import { Button } from "../ui/button";
import { Dialog as Root, DialogPopup } from "../ui/dialog";
import { Checkbox, ErrorAlert, Field, optional, SubmitButton, text, useSubmit } from "./form";

/**
 * On a phone a field with the focus would open the keyboard over the window. The window does not
 * hear itself that it was touched: it is opened by our own buttons.
 */
const onPhone = () => matchMedia("(pointer: coarse)").matches;

/**
 * While the buttons stand still, what has the focus must not go behind them (WCAG 2.4.11): the
 * browser then scrolls it above their height, which an error or a second row changes.
 */
function keepsRoom(end: HTMLDivElement | null) {
  const popup = end?.closest<HTMLElement>("[data-slot=dialog]");
  if (!end || !popup) return;
  const watch = new ResizeObserver(() => {
    popup.style.scrollPaddingBottom = getComputedStyle(end).position === "sticky" ? `${end.offsetHeight + 8}px` : "";
  });
  watch.observe(end);
  watch.observe(popup);
  return () => watch.disconnect();
}

/**
 * The buttons at the end of a window. The one that does something stands last. In a long window
 * they stay in sight, and so does an error next to them. On a low screen, such as a phone on its
 * side or a page at 200 %, they would take the room of what people read, so they scroll with it.
 */
export function DialogActions({ error, children }: { error?: ReactNode; children: ReactNode }) {
  return (
    <div
      ref={keepsRoom}
      data-slot="dialog-actions"
      className="sticky -bottom-5 z-10 -mx-5 -mb-5 border-t bg-popover px-5 py-4 sm:-bottom-6 sm:-mx-6 sm:-mb-6 sm:px-6 [@media(max-height:30rem)]:static"
    >
      <ErrorAlert>{error}</ErrorAlert>
      <div className={`flex flex-wrap justify-end gap-2 ${error ? "mt-3" : ""}`}>{children}</div>
    </div>
  );
}

/**
 * A dialog that is open while it is rendered, so that its content starts fresh
 * each time:  {open && <Dialog title="…" close={() => setOpen(false)}>…</Dialog>}
 * It keeps the focus inside and gives it back afterwards. A click beside it does
 * nothing: what somebody typed would be lost.
 */
export function Dialog({ title, close, locked, children }: {
  title: string;
  close: () => void;
  /** Must not be closed by accident, for example while a secret is shown. */
  locked?: boolean;
  children: ReactNode;
}) {
  const popup = useRef<HTMLDivElement>(null);
  return (
    <Root.Root open disablePointerDismissal onOpenChange={(open) => !open && !locked && close()}>
      <DialogPopup
        ref={popup}
        initialFocus={() => (onPhone() ? popup.current : true)}
        className="space-y-4 p-5 text-sm sm:p-6"
      >
        <Root.Title className="text-lg font-semibold tracking-tight break-words">{title}</Root.Title>
        {children}
        <ConfirmPlace />
      </DialogPopup>
    </Root.Root>
  );
}

const FIELDS = "input:not([type=hidden], :disabled), select:not(:disabled), textarea:not(:disabled)";

/**
 * While a form still loads, only its buttons are there, so the focus is on "Cancel". It goes to the
 * first field once there is one, unless it has left the buttons. Not on a phone.
 */
function firstField(form: HTMLFormElement | null) {
  if (!form || form.querySelector(FIELDS) || onPhone()) return;
  const watch = new MutationObserver(() => {
    const first = form.querySelector<HTMLElement>(FIELDS);
    if (!first) return;
    watch.disconnect();
    if (document.activeElement?.closest("[data-slot=dialog-actions]")) first.focus();
  });
  watch.observe(form, { childList: true, subtree: true });
  return () => watch.disconnect();
}

/** A form in a dialog. `action` throws what the API refused; after it, `close` is called. */
export function FormDialog({ title, submit, cancel = "Cancel", danger, close, action, children }: {
  title: string;
  /** Says what happens: "Create customer", not "OK". */
  submit: string;
  /** Another word for leaving, where "Cancel" could be mistaken for the action. */
  cancel?: string;
  danger?: boolean;
  close: () => void;
  /** Answer `false` to stay open, for example to show a secret. */
  action: (data: FormData) => Promise<unknown>;
  children: ReactNode | ((fields: Record<string, string>) => ReactNode);
}) {
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    if ((await action(data)) !== false) close();
  });
  return (
    <Dialog title={title} close={close} locked={pending}>
      <form method="post" ref={firstField} onSubmit={onSubmit} className="space-y-4">
        {typeof children === "function" ? children(fields) : children}
        <DialogActions error={message}>
          <Button variant="outline" onClick={() => !pending && close()}>
            {cancel}
          </Button>
          <SubmitButton pending={pending} danger={danger} small>
            {submit}
          </SubmitButton>
        </DialogActions>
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
      {/* Around all of it, so that the button stays in sight. */}
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        {children}
        <Checkbox label="I have saved it. It will not be shown again." required />
        <DialogActions>
          <SubmitButton pending={pending} small>
            Done
          </SubmitButton>
        </DialogActions>
      </form>
    </Dialog>
  );
}

/**
 * Where "Confirm it is you" appears if a request from here needs the own password. The page has
 * one, and each window, so that it opens above the window that has sent the request.
 */
export function ConfirmPlace() {
  const place = useId();
  useEffect(() => {
    takePlace(place);
    return () => leavePlace(place);
  }, [place]);
  const question = useSyncExternalStore(onQuestion, () => currentQuestion(place), () => null);
  return question && <ConfirmWindow question={question} />;
}

function ConfirmWindow({ question }: { question: Question }) {
  // Two-step sign-in can be new since the question was asked.
  const [code, setCode] = useState("code" in question.fields);
  return (
    <FormDialog
      title="Confirm it is you"
      submit="Confirm"
      close={question.cancel}
      action={async (data) => {
        try {
          await question.answer({ password: text(data, "confirm_password"), code: optional(data, "confirm_code") });
        } catch (error) {
          if (error instanceof ApiFailure && error.fields.code) setCode(true);
          throw error;
        }
        // The answer has closed this window.
        return false;
      }}
    >
      {(fields) => (
        <>
          <p>
            Somebody at your open computer must not be able to do this. Enter the password with which you signed in to this portal, not
            the one of a mailbox.
          </p>
          <Field label="Your own password" name="confirm_password" type="password" autoComplete="current-password" error={fields.password} required />
          {code && (
            <Field
              label="Code from your app, or a recovery code"
              name="confirm_code"
              autoComplete="one-time-code"
              autoCapitalize="none"
              spellCheck={false}
              error={fields.code}
              required
            />
          )}
          <p className="text-muted-foreground">You are not asked again for ten minutes. If you cancel, nothing is changed.</p>
        </>
      )}
    </FormDialog>
  );
}
