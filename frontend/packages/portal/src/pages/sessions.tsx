"use client";

import { Monitor, Smartphone } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { CountrySource } from "../components/country";
import { ErrorAlert } from "../components/form";
import { Loading, PageHeader } from "../components/ui";
import type { OwnSessions } from "../lib/api-types";
import { country, dateTime } from "../lib/format";
import { request } from "../lib/api";
import { call, errorText, signedIn, type SignIn } from "../lib/session";
import { Alert } from "../ui/alert";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";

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
  const [found, setSessions] = useState<OwnSessions | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);

  const load = useCallback(
    () =>
      request("get", "/api/v1/me/sessions").then(setSessions, (failure: unknown) =>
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

  const sessions = found?.data;
  const others = sessions?.some((session) => !session.current);
  return (
    <>
      <PageHeader
        title="My sessions"
        hint="Devices that are signed in to your account. End any that you do not recognize and change your password."
      >
        {others && (
          <Button
            variant="outline"
            onClick={() =>
              void end("/api/v1/me/sessions?keep_current=true", "All other sessions were ended.")
            }
          >
            End all others
          </Button>
        )}
      </PageHeader>
      <div className="space-y-4">
        {error && <ErrorAlert>{error}</ErrorAlert>}
        <div role="status" className={done ? "" : "sr-only"}>
          {done && <Alert tone="success">{done}</Alert>}
        </div>
        {!sessions && !error && <Loading />}
        {sessions && (
          <ul className="divide-y rounded-xl border bg-card">
            {sessions.map((session) => {
              const name = device(session.user_agent);
              const Icon = / on (iOS|Android)$/.test(name) ? Smartphone : Monitor;
              return (
                <li key={session.id} className="flex items-center gap-4 px-5 py-3.5">
                  <span className="grid size-9 shrink-0 place-items-center rounded-lg bg-muted">
                    <Icon className="size-4.5" aria-hidden />
                  </span>
                  <div className="min-w-0 flex-1">
                    <p className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm font-medium">
                      {name}
                      {session.current && <Badge tone="success">This device</Badge>}
                    </p>
                    <p className="text-sm break-words text-muted-foreground">
                      {session.ip}{session.country && `, ${country(session.country)}`} · last used {dateTime(session.last_seen_at)}
                    </p>
                  </div>
                  {!session.current && (
                    <Button
                      variant="outline"
                      size="sm"
                      aria-label={`End session of ${name}, ${session.ip}`}
                      onClick={() =>
                        void end(`/api/v1/me/sessions/${session.id}`, "The session was ended.")
                      }
                    >
                      End
                    </Button>
                  )}
                </li>
              );
            })}
          </ul>
        )}
        <CountrySource source={found?.country_source} />
      </div>
    </>
  );
}
