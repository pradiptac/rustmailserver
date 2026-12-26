"use client";

import { useState } from "react";
import { Badge } from "../../components/ui";
import { number } from "../../lib/format";
import { LinkTo } from "../../lib/links";
import { Input } from "../../ui/input";
import { matching } from "./choosing";
import type { GroupMember } from "../../lib/api-types";

const STATE: Partial<Record<GroupMember["status"], string>> = {
  provisioning: "Being created",
  suspended: "Suspended",
  deleting: "Deleted",
  purging: "Being destroyed",
};

/** Who belongs to a shared mailbox or a list. Long ones scroll and can be searched. */
export function PeopleList({ people, label }: { people: GroupMember[]; label: string }) {
  const [typed, setTyped] = useState("");
  const long = people.length > 10;
  const shown = long ? matching(people, typed) : people;
  return (
    <div className="space-y-3">
      {long && (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <Input look="sm" type="search" className="w-full sm:w-72" aria-label="Search members" placeholder="Search members" value={typed} onChange={(event) => setTyped(event.target.value)} />
          <p role="status" className="text-sm text-muted-foreground">{typed.trim() ? `${number(shown.length)} of ${number(people.length)}` : number(people.length)}</p>
        </div>
      )}
      {shown.length === 0 ? (
        <p className="text-sm">Nobody matches this search.</p>
      ) : (
        <div role={long ? "region" : undefined} aria-label={long ? label : undefined} tabIndex={long ? 0 : undefined} className={`rounded-lg border ${long ? "max-h-96 overflow-y-auto" : ""}`}>
          <ul aria-label={label} className="divide-y text-sm">
            {shown.map((person) => (
              <li key={person.id} className="flex items-center justify-between gap-3 px-3 py-2">
                <span className="min-w-0">
                  <span className="block break-all"><LinkTo to="mailbox" id={person.id}>{person.address}</LinkTo></span>
                  {person.display_name && <span className="block break-words text-muted-foreground">{person.display_name}</span>}
                </span>
                {!person.active && <Badge tone={person.status === "provisioning" ? "info" : "error"}>{STATE[person.status] ?? "Not active"}</Badge>}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
