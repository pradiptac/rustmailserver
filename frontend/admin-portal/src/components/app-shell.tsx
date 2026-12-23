"use client";

import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { createContext, useContext, useEffect, useState, type ReactNode } from "react";
import {
  call,
  errorText,
  mfaSetupNeeded,
  restore,
  signOut,
  useSessionState,
  type Me,
} from "@/lib/session";
import { ErrorAlert } from "./form";

const MeContext = createContext<Me | null>(null);

/** The signed-in user; only inside the shell. */
export function useMe(): Me {
  const me = useContext(MeContext);
  if (!me) throw new Error("useMe outside AppShell");
  return me;
}

/** Header and navigation. Shows its content only to people who are signed in. */
export function AppShell({ children }: { children: ReactNode }) {
  const session = useSessionState();
  const router = useRouter();
  const pathname = usePathname();
  const [me, setMe] = useState<Me | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    // The sign-in page also has the setup of the second factor.
    if (session === "signed-out" || session === "mfa-setup") {
      router.replace(pathname === "/" ? "/sign-in" : `/sign-in?next=${pathname}`);
      return;
    }
    if (session === "unknown") {
      restore().catch((failure: unknown) => setError(errorText(failure)));
      return;
    }
    call<Me>("GET", "/api/v1/me").then(
      (result) => {
        if (result.stage !== "active") return mfaSetupNeeded();
        setMe(result);
        setError(null);
      },
      (failure: unknown) => setError(errorText(failure)),
    );
  }, [pathname, router, session]);

  if (session !== "signed-in" || !me) {
    return (
      <main className="mx-auto max-w-md space-y-4 px-4 py-24 text-center">
        {error ? (
          <>
            <ErrorAlert>{error}</ErrorAlert>
            <button type="button" className="btn" onClick={() => window.location.reload()}>
              Try again
            </button>
          </>
        ) : (
          <span className="loading loading-spinner" role="status" aria-label="Loading" />
        )}
      </main>
    );
  }

  const links = [
    ...(me.tenant.kind === "platform" ? [{ href: "/", label: "System status" }] : []),
    { href: "/account", label: "My sessions" },
  ];
  return (
    <MeContext value={me}>
      <header className="flex flex-wrap items-center gap-x-6 gap-y-2 border-b border-base-300 bg-base-100 px-4 py-3 sm:px-8">
        <span className="text-lg font-semibold">
          ResellerMail <span className="badge badge-outline ml-2">Admin</span>
        </span>
        <nav aria-label="Main" className="order-last w-full sm:order-none sm:w-auto">
          <ul className="flex gap-1">
            {links.map(({ href, label }) => (
              <li key={href}>
                <Link
                  href={href}
                  aria-current={pathname === href ? "page" : undefined}
                  className={`btn btn-sm btn-ghost ${pathname === href ? "btn-active" : ""}`}
                >
                  {label}
                </Link>
              </li>
            ))}
          </ul>
        </nav>
        <div className="ml-auto flex min-w-0 items-center gap-3">
          <span className="hidden truncate text-sm md:inline">{me.email}</span>
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => signOut().catch((failure: unknown) => setError(errorText(failure)))}
          >
            Sign out
          </button>
        </div>
      </header>
      <main className="mx-auto max-w-3xl px-4 py-8 sm:px-8">
        {error && <ErrorAlert>{error}</ErrorAlert>}
        {children}
      </main>
    </MeContext>
  );
}
