"use client";

import { dateTime } from "../../lib/format";
import { Alert } from "../../ui/alert";
import type { MailLogLimits as Known } from "../../lib/api-types";
import { gapText } from "./words";

/**
 * What the log does not know about the chosen time. Always there when something is
 * shown: an empty list must not look like "nothing happened".
 */
export function WhatIsMissing({ known, from, what }: {
  known: Known;
  /** Begin of the chosen time. */
  from?: string;
  /** Such as "Mail". */
  what: string;
}) {
  if (!known.since) {
    return <Alert tone="info">The mail server has not reported anything yet, so nothing is known so far.</Alert>;
  }
  const late = from !== undefined && Date.parse(known.since) > Date.parse(from);
  if (known.gaps.length === 0 && !late) return null;
  return (
    <Alert tone="warning">
      {known.gaps.length > 0 && (
        <>
          <ul className="space-y-1">
            {known.gaps.map((gap) => <li key={gap.from} className="font-medium">{gapText(gap)}</li>)}
          </ul>
          <p>{what} of that time can be missing here.{what === "Mail" && " It was still delivered."}</p>
        </>
      )}
      {late && <p>Nothing is known before {dateTime(known.since)}. The log is kept for {known.kept_days} days.</p>}
    </Alert>
  );
}
