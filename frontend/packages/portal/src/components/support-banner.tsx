"use client";

import { LifeBuoy } from "lucide-react";
import { usePathname, useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { api } from "../lib/api";
import { errorText } from "../lib/session";
import { closeCustomer, left, useSupport, type Opened } from "../lib/support";
import { Button } from "../ui/button";
import { Spinner } from "../ui/spinner";

/** The customer is closed: back to the names, wherever this person was. */
export function useSupportEnd(names: string | undefined) {
  const router = useRouter();
  const pathname = usePathname();
  const { opened, leaving } = useSupport();
  useEffect(() => {
    if (!leaving || !names) return;
    if (pathname === names) left();
    else router.push(names);
  }, [leaving, names, pathname, router]);
  useEffect(() => {
    if (!opened) return;
    // A sleeping computer does not count, so the clock is asked, and again on the way back.
    const check = () => {
      if (Date.now() >= opened.until) closeCustomer(opened.id, `The hour with ${opened.name} is over.`);
    };
    const timer = setInterval(check, 1000);
    window.addEventListener("focus", check);
    return () => {
      clearInterval(timer);
      window.removeEventListener("focus", check);
    };
  }, [opened]);
}

const minutesLeft = (until: number) => Math.max(0, Math.ceil((until - Date.now()) / 60_000));

/** Always in sight while a customer is open: which one, why, for how long, and the way out. */
export function SupportBanner({ opened }: { opened: Opened }) {
  const [minutes, setMinutes] = useState(() => minutesLeft(opened.until));
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    const timer = setInterval(() => setMinutes(minutesLeft(opened.until)), 1000);
    return () => clearInterval(timer);
  }, [opened]);
  const end = async () => {
    setPending(true);
    try {
      await api("delete", "/api/v1/support-grants/{id}", { path: { id: opened.id } });
      closeCustomer(opened.id);
    } catch (failure) {
      setError(errorText(failure));
      setPending(false);
    }
  };
  const last = minutes <= 5;
  return (
    <section
      aria-label="Support access"
      className={`flex items-center gap-3 px-4 py-2 text-card sm:px-8 ${last ? "bg-warning-foreground" : "bg-info-foreground"}`}
    >
      <LifeBuoy className="size-5 shrink-0 max-sm:hidden" aria-hidden />
      <div className="min-w-0 flex-1 text-sm">
        <p className="flex flex-wrap gap-x-3">
          <strong className="min-w-0 break-words">{opened.name}</strong>
          <span className="whitespace-nowrap">{minutes === 1 ? "1 minute left" : `${minutes} minutes left`}</span>
        </p>
        <p className="line-clamp-2 break-words">Reason: {opened.reason}</p>
        <p role="alert" className={error ? "font-medium" : "sr-only"}>{error}</p>
        <p role="status" className="sr-only">{last ? "Support access ends in a few minutes." : ""}</p>
      </div>
      <Button variant="outline" size="sm" className="focus-visible:outline-card" aria-disabled={pending} onClick={() => !pending && void end()}>
        {pending && <Spinner />}
        End now
      </Button>
    </section>
  );
}
