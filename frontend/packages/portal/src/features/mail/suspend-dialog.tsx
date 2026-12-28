"use client";

import { useState, type ReactNode } from "react";
import { FormDialog } from "../../components/dialog";
import { text } from "../../components/form";
import type { SuspensionReason } from "../../lib/api-types";
import { Choice } from "./parts";

/** Above the choices of a customer, which say what they do and not why. */
export const STOP = "What should stop?";
export type SuspendChoice = readonly [reason: SuspensionReason, label: string, effect: string];

/** Asks for the reason, because it can decide what happens to incoming mail. */
export function SuspendDialog({ title, submit, question = "Reason", choices, close, action, children }: {
  title: string;
  submit: string;
  /** Above the choices. */
  question?: string;
  choices: readonly [SuspendChoice, ...SuspendChoice[]];
  close: () => void;
  action: (reason: SuspensionReason) => Promise<unknown>;
  children?: ReactNode;
}) {
  const [chosen, setChosen] = useState(choices[0][0]);
  return (
    <FormDialog title={title} submit={submit} danger close={close} action={(data) => action(text(data, "reason") as SuspensionReason)}>
      {children}
      <fieldset className="space-y-2">
        <legend className="mb-2 text-sm font-medium">{question}</legend>
        {choices.map(([reason, label, effect]) => (
          <Choice key={reason} name="reason" value={reason} label={label} hint={effect} checked={chosen === reason} onChange={() => setChosen(reason)} />
        ))}
      </fieldset>
    </FormDialog>
  );
}
