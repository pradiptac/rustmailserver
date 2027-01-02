"use client";

import { Select } from "../../components/form";
import { Loaded } from "../../components/ui";
import { useList } from "../../lib/use-api";
import { includes, includesMore } from "../billing/parts";
import { useState } from "react";

/** All of them, because somebody can have one that is retired. */
export const usePlans = () => useList("/api/v1/plans", { limit: 200 });

/** One of the plans. The one that somebody has already is there too if it was retired. */
export function PlanSelect({ list, start, error, none }: {
  list: ReturnType<typeof usePlans>;
  start?: { id: string; name: string };
  error?: string;
  /** Text of an empty choice. Without it, one has to be chosen. */
  none?: string;
}) {
  const [chosen, setChosen] = useState(start?.id ?? "");
  const plan = list.rows.find(({ id }) => id === chosen);
  return (
    <Loaded from={{ ...list, data: list.whole }}>
      {() => (
        <Select
          label={none === undefined ? "Plan" : "Plan (optional)"}
          name="plan"
          value={chosen}
          error={error}
          required={none === undefined}
          hint={plan ? `${includes(plan)}, ${includesMore(plan)}.` : none === undefined ? "Says how large a mailbox may be, how many domains and aliases there are, and so on." : undefined}
          onChange={(event) => setChosen(event.target.value)}
        >
          {(none !== undefined || !chosen) && <option value="" disabled={none === undefined}>{none ?? "Choose a plan"}</option>}
          {start && !list.rows.some(({ id }) => id === start.id) && <option value={start.id}>{start.name}</option>}
          {list.rows.filter(({ id, status }) => status === "active" || id === start?.id).map(({ id, name, status }) => (
            <option key={id} value={id}>{name}{status === "retired" && " (retired)"}</option>
          ))}
        </Select>
      )}
    </Loaded>
  );
}
