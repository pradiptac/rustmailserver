"use client";

import { useCallback, useEffect, useState } from "react";
import { ErrorAlert } from "../components/form";
import { Loading, PageHeader } from "../components/ui";
import type { SessionInfo } from "../lib/api-types";
import { dateTime } from "../lib/format";
import { call, errorText, signedIn, type SignIn } from "../lib/session";

/** Enough to recognize one's own devices. */
export function device(userAgent: string) {
  const find = (list: [RegExp, string][]) => list.find(([test]) => test.test(userAgent))?.[1];
  const browser = find([
    [/Edg\//, "Edge"],
    [/OPR\//, "Opera"],
    [/Firefox\//, "Firefox"],
    [/Chrome\//, "Chrome"],
    [/Safari\//, "Safari"],
  ]);
  const system = find([
    [/iPhone|iPad/, "iOS"],
    [/Android/, "Android"],
    [/Windows/, "Windows"],
    [/Mac OS X/, "macOS"],
    [/Linux/, "Linux"],
  ]);
  return [browser ?? "Unknown browser", system].filter(Boolean).join(" on ");
}

export function Sessions() {
  const [sessions, setSessions] = useState<SessionInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);

  const load = useCallback(
    () =>
      call<SessionInfo[]>("GET", "/api/v1/me/sessions").then(setSessions, (failure: unknown) =>
        setError(errorText(failure)),
      ),
    [],
  );
  useEffect(() => void load(), [load]);

  async function end(path: string, message: string) {
    setError(null);
    setDone(null);
    try {
      const result = await call<{ sign_in?: SignIn } | undefined>("DELETE", path);
      // Ending all others also gives this tab new tokens.
      if (result?.sign_in) signedIn(result.sign_in);
      // The list first, so that the message never stands above an old one.
      await load();
      setDone(message);
    } catch (failure) {
      await load();
      setError(errorText(failure));
    }
  }

  const others = sessions?.some((session) => !session.current);
  return (
    <>
      <PageHeader
        title="My sessions"
        hint="Devices that are signed in to your account. End any that you do not recognize and change your password."
      >
        {others && (
          <button
            type="button"
            className="btn btn-sm btn-outline"
            onClick={() =>
              void end("/api/v1/me/sessions?keep_current=true", "All other sessions were ended.")
            }
          >
            End all others
          </button>
        )}
      </PageHeader>
      <div className="space-y-4">
        {error && <ErrorAlert>{error}</ErrorAlert>}
        <div role="status" className={done ? "alert alert-soft alert-success" : "sr-only"}>
          {done}
        </div>
        {!sessions && !error && <Loading />}
        {sessions && (
          <ul className="list rounded-box border border-base-300 bg-base-100">
            {sessions.map((session) => {
              const name = device(session.user_agent);
              return (
                <li key={session.id} className="list-row items-center">
                  <div className="list-col-grow min-w-0">
                    <p className="font-medium">
                      {name}
                      {session.current && (
                        <span className="badge badge-soft badge-success ml-2">This device</span>
                      )}
                    </p>
                    <p className="text-sm text-base-content/75">
                      {session.ip} · last used {dateTime(session.last_seen_at)}
                    </p>
                  </div>
                  {!session.current && (
                    <button
                      type="button"
                      className="btn btn-sm"
                      aria-label={`End session of ${name}, ${session.ip}`}
                      onClick={() =>
                        void end(`/api/v1/me/sessions/${session.id}`, "The session was ended.")
                      }
                    >
                      End
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </>
  );
}
