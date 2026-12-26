"use client";

import { useState, type ReactNode } from "react";
import { FormDialog } from "../../components/dialog";
import { text } from "../../components/form";
import type { SuspensionReason } from "../../lib/api-types";

export type SuspendChoice = readonly [reason: SuspensionReason, label: string, effect: string];

/** Asks for the reason, because it can decide what happens to incoming mail. */
export function SuspendDialog({ title, submit, choices, close, action, children }: {
  title: string;
  submit: string;
  choices: readonly [SuspendChoice, ...SuspendChoice[]];
  close: () => void;
  action: (reason: SuspensionReason) => Promise<unknown>;
  children?: ReactNode;
}) {
  const [chosen, setChosen] = useState(choices[0][0]);
  return (
    <FormDialog title={title} submit={submit} danger close={close} action={(data) => action(text(data, "reason") as SuspensionReason)}>
      {children}
      <fieldset className="space-y-3">
        <legend className="mb-2 text-sm font-medium">Reason</legend>
        {choices.map(([reason, label, effect]) => (
          <label key={reason} className="flex items-start gap-3">
            <input type="radio" name="reason" value={reason} className="radio radio-primary" checked={chosen === reason} onChange={() => setChosen(reason)} />
            <span>
              {label}
              <span className="block text-sm text-muted-foreground">{effect}</span>
            </span>
          </label>
        ))}
      </fieldset>
    </FormDialog>
  );
}
