"use client";

import { ChevronDown, CircleUser, LogOut, Menu as MenuIcon, MonitorSmartphone, Scale, ShieldCheck, UserPen } from "lucide-react";
import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import type { MyBrand } from "../lib/api-types";
import { closedPage, menuFor, searchFor, type Portal } from "../lib/portal";
import { ROLES } from "../lib/roles";
import { useSupport, viewer, type Viewer } from "../lib/support";
import { call, errorText, mfaSetupNeeded, restore, signOut, useSessionState, type Me } from "../lib/session";
import { AuthLayout } from "./auth-layout";
import { BrandMark } from "./brand";
import { useKeptFocus } from "./focus";
import { Footer } from "./footer";
import { Forbidden } from "./forbidden";
import { ErrorAlert } from "./form";
import { Menu } from "./menu";
import { Notices } from "./notice";
import { SearchBox } from "./search";
import { Loading } from "./ui";
import { SupportBanner, useSupportEnd } from "./support-banner";

type Context = { me: Viewer; set: (me: Me) => void; home: MyBrand };
const MeContext = createContext<Context | null>(null);

function useContextOfShell() {
  const context = useContext(MeContext);
  if (!context) throw new Error("only inside Shell");
  return context;
}
/** The signed-in user, with what an opened customer adds; only inside the shell. */
export const useMe = (): Viewer => useContextOfShell().me;
/** After people changed something about themselves. */
export const useSetMe = () => useContextOfShell().set;
/** Brand, portal and webmail of the signed-in user. */
export const useHome = () => useContextOfShell().home;

const ACCOUNT = [
  { href: "/account", label: "Profile", icon: UserPen },
  { href: "/account/security", label: "Security", icon: ShieldCheck },
  { href: "/account/sessions", label: "Sessions", icon: MonitorSmartphone },
  { href: "/licences", label: "Licences", icon: Scale },
];

function AccountMenu({ me, leave }: { me: Me; leave: () => void }) {
  const menu = useRef<HTMLDetailsElement>(null);
  const close = () => menu.current?.removeAttribute("open");
  useEffect(() => {
    const outside = (event: Event) => {
      if (!menu.current?.contains(event.target as Node)) close();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
    };
  }, []);
  return (
    <details
      ref={menu}
      className="dropdown dropdown-end ml-auto min-w-0"
      onKeyDown={(event) => {
        if (event.key !== "Escape" || !menu.current?.open) return;
        close();
        menu.current.querySelector("summary")?.focus();
      }}
    >
      <summary className="btn btn-ghost btn-sm max-w-full flex-nowrap">
        <CircleUser className="size-5 shrink-0" aria-hidden />
        <span className="truncate max-sm:sr-only">{me.display_name}</span>
        <ChevronDown className="size-4 shrink-0" aria-hidden />
      </summary>
      <div className="dropdown-content z-20 mt-2 w-64 rounded-box border border-base-300 bg-base-100 shadow-lg">
        <div className="border-b border-base-300 px-4 py-3 text-sm">
          <p className="truncate font-medium">{me.tenant_name ?? "Platform"}</p>
          <p className="truncate text-base-content/75">{me.email}</p>
          <p className="text-base-content/75">{ROLES[me.role]}</p>
        </div>
        <ul className="menu w-full">
          {ACCOUNT.map(({ href, label, icon: Icon }) => (
            <li key={href}>
              <Link href={href} onClick={close}>
                <Icon className="size-4" aria-hidden />
                {label}
              </Link>
            </li>
          ))}
          <li>
            <button type="button" onClick={leave}>
              <LogOut className="size-4" aria-hidden />
              Sign out
            </button>
          </li>
        </ul>
      </div>
    </details>
  );
}

/**
 * Menu on the left, header, content and footer. Shows its content only to
 * people who are signed in and at home in this portal: the right one of the
 * three, and for customers the address of their brand.
 */
export function Shell({
  portal,
  above,
  children,
}: {
  portal: Portal;
  /** What everybody has to see first, on every page. */
  above?: ReactNode;
  children: ReactNode;
}) {
  const session = useSessionState();
  const router = useRouter();
  const pathname = usePathname();
  const [person, setMe] = useState<Me | null>(null);
  const { opened, leaving } = useSupport();
  const me = person && viewer(person, opened);
  const [home, setHome] = useState<MyBrand | null>(null);
  const [error, setError] = useState<string | null>(null);
  const drawer = useRef<HTMLDialogElement>(null);
  useKeptFocus();
  useSupportEnd(portal.support);

  useEffect(() => {
    drawer.current?.close();
    // The sign-in page also has the setup of the second factor.
    if (session === "signed-out" || session === "mfa-setup") {
      const here = pathname + window.location.search;
      router.replace(here === "/" ? "/sign-in" : `/sign-in?next=${encodeURIComponent(here)}`);
      return;
    }
    if (session === "unknown") {
      restore().catch((failure: unknown) => setError(errorText(failure)));
      return;
    }
    // On every page, because permissions can change at any time.
    call<Me>("GET", "/api/v1/me").then(
      async (result) => {
        if (result.stage !== "active") return mfaSetupNeeded();
        setHome(await call<MyBrand>("GET", "/api/v1/me/brand"));
        setMe(result);
        setError(null);
      },
    ).catch((failure: unknown) => setError(errorText(failure)));
  }, [pathname, router, session]);

  const leave = () => {
    signOut().catch((failure: unknown) => setError(errorText(failure)));
  };

  if (session !== "signed-in" || !me || !home) {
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
          <p role="status">
            <span className="loading loading-spinner" aria-hidden />
            <span className="sr-only">Loading…</span>
          </p>
        )}
      </main>
    );
  }
  if (
    !portal.tenants.includes(me.tenant.kind) ||
    new URL(home.portal_url).origin !== window.location.origin
  ) {
    return (
      <AuthLayout badge={portal.badge}>
        <h1 className="text-2xl font-semibold">Your account is in another portal</h1>
        <p className="break-words">
          You are signed in as {me.email}. The portal for this account is{" "}
          {new URL(home.portal_url).host}.
        </p>
        {error && <ErrorAlert>{error}</ErrorAlert>}
        <div className="flex flex-wrap gap-2">
          <a href={home.portal_url} className="btn btn-primary">
            Go to your portal
          </a>
          <button type="button" className="btn" onClick={leave}>
            Sign out
          </button>
        </div>
      </AuthLayout>
    );
  }

  const entries = menuFor(portal, me, home);
  const places = searchFor(portal, me);
  const closed = closedPage(portal, me, home, pathname);
  const mark = <BrandMark badge={portal.badge} href="/" />;
  return (
    <MeContext value={{ me, set: setMe, home }}>
      <a href="#content" className="btn btn-primary btn-sm sr-only z-30 focus:not-sr-only focus:absolute focus:m-2">
        Skip to content
      </a>
      <div className="min-h-dvh lg:flex">
        <aside className="sticky top-0 hidden h-dvh w-64 shrink-0 flex-col border-r border-base-300 bg-base-100 lg:flex">
          <div className="px-6 py-4">{mark}</div>
          <Menu entries={entries} pathname={pathname} name="menu" />
        </aside>
        <dialog ref={drawer} className="modal modal-start lg:hidden" aria-label="Menu">
          <div className="modal-box flex h-dvh max-h-none w-72 max-w-[85vw] flex-col p-0">
            <div className="flex items-center justify-between gap-2 px-6 py-4">
              {mark}
              <form method="dialog">
                <button className="btn btn-square btn-ghost btn-sm" aria-label="Close menu">
                  ✕
                </button>
              </form>
            </div>
            <Menu entries={entries} pathname={pathname} name="menu-phone" />
          </div>
          <form method="dialog" className="modal-backdrop">
            <button tabIndex={-1}>Close menu</button>
          </form>
        </dialog>
        <div className="flex min-h-dvh min-w-0 flex-1 flex-col">
          {opened && <SupportBanner opened={opened} />}
          <header className="flex items-center gap-3 border-b border-base-300 bg-base-100 px-4 py-3 sm:px-8">
            <button
              type="button"
              className="btn btn-square btn-ghost btn-sm lg:hidden"
              aria-label="Open menu"
              onClick={() => drawer.current?.showModal()}
            >
              <MenuIcon className="size-5" aria-hidden />
            </button>
            {places && <SearchBox places={places} />}
            <AccountMenu me={me} leave={leave} />
          </header>
          <main id="content" className="mx-auto w-full max-w-6xl flex-1 space-y-6 px-4 py-6 sm:px-8">
            {error && <ErrorAlert>{error}</ErrorAlert>}
            {above}
            <Notices>{closed ? leaving ? <Loading /> : <Forbidden page={closed} me={me} support={portal.support} /> : children}</Notices>
          </main>
          <Footer changes={portal.changes} />
        </div>
      </div>
    </MeContext>
  );
}
