"use client";

import { ChevronDown, LogOut, Menu as MenuIcon, MonitorSmartphone, Scale, ShieldCheck, User, UserPen, X } from "lucide-react";
import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { createContext, useContext, useEffect, useState, type ReactNode } from "react";
import type { MyBrand } from "../lib/api-types";
import { closedPage, itemsOf, menuFor, searchFor, type Portal } from "../lib/portal";
import { ROLES } from "../lib/roles";
import { useSupport, viewer, type Viewer } from "../lib/support";
import { call, errorText, mfaSetupNeeded, restore, signOut, useSessionState, type Me } from "../lib/session";
import { Button, buttonLook } from "../ui/button";
import { cn } from "../ui/cn";
import { Dialog, SheetPopup } from "../ui/dialog";
import { Menu as Dropdown, menuItemLook, MenuPopup } from "../ui/dropdown-menu";
import { Spinner } from "../ui/spinner";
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
  return (
    <Dropdown.Root modal={false}>
      <Dropdown.Trigger className={cn(buttonLook({ variant: "ghost" }), "ml-auto min-w-0 shrink px-1.5")}>
        <span className="grid size-7 shrink-0 place-items-center rounded-full bg-secondary text-secondary-foreground">
          <User aria-hidden />
        </span>
        <span className="truncate max-sm:sr-only">{me.display_name}</span>
        <ChevronDown className="opacity-60" aria-hidden />
      </Dropdown.Trigger>
      <MenuPopup>
        <div className="mb-1.5 border-b px-2.5 pt-1.5 pb-3 text-sm">
          <p className="truncate font-medium">{me.tenant_name ?? "Platform"}</p>
          <p className="truncate text-muted-foreground">{me.email}</p>
          <p className="text-muted-foreground">{ROLES[me.role]}</p>
        </div>
        {ACCOUNT.map(({ href, label, icon: Icon }) => (
          <Dropdown.LinkItem key={href} closeOnClick render={<Link href={href} />} className={menuItemLook}>
            <Icon aria-hidden />
            {label}
          </Dropdown.LinkItem>
        ))}
        <Dropdown.Item onClick={leave} className={menuItemLook}>
          <LogOut aria-hidden />
          Sign out
        </Dropdown.Item>
      </MenuPopup>
    </Dropdown.Root>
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
  /** The page on which somebody opened the menu of phones. Another page closes it. */
  const [drawer, setDrawer] = useState<string | null>(null);
  // For good: otherwise it would be open again after "back".
  if (drawer !== null && drawer !== pathname) setDrawer(null);
  useKeptFocus();
  useSupportEnd(portal.support);

  useEffect(() => {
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
            <Button variant="outline" onClick={() => window.location.reload()}>Try again</Button>
          </>
        ) : (
          <p role="status" className="grid place-items-center text-muted-foreground">
            <Spinner className="size-5" />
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
        <h1 className="text-2xl font-semibold tracking-tight">Your account is in another portal</h1>
        <p className="break-words">
          You are signed in as {me.email}. The portal for this account is{" "}
          {new URL(home.portal_url).host}.
        </p>
        {error && <ErrorAlert>{error}</ErrorAlert>}
        <div className="flex flex-wrap gap-2">
          <a href={home.portal_url} className={buttonLook()}>
            Go to your portal
          </a>
          <Button variant="outline" onClick={leave}>Sign out</Button>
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
      <a href="#content" className={cn(buttonLook({ size: "sm" }), "sr-only z-30 focus:not-sr-only focus:absolute focus:m-2 focus:px-3")}>
        Skip to content
      </a>
      <div className="min-h-dvh lg:flex">
        <aside className="sticky top-0 hidden h-dvh w-64 shrink-0 flex-col border-r bg-sidebar lg:flex">
          <div className="px-5 py-4">{mark}</div>
          <Menu entries={entries} pathname={pathname} name="menu" />
        </aside>
        <div className="flex min-h-dvh min-w-0 flex-1 flex-col">
          <div className={`sticky top-0 z-20 ${opened ? "[@media(max-height:30rem)]:static" : ""}`}>
            {opened && <SupportBanner opened={opened} />}
            <header className="flex h-14 items-center gap-2 border-b bg-card/90 px-4 backdrop-blur sm:gap-3 sm:px-8">
              <Dialog.Root open={drawer === pathname} onOpenChange={(open) => setDrawer(open ? pathname : null)}>
                <Dialog.Trigger aria-label="Open menu" className={cn(buttonLook({ variant: "ghost", size: "icon" }), "-ml-2 size-9 lg:hidden")}>
                  <MenuIcon className="size-5" aria-hidden />
                </Dialog.Trigger>
                <SheetPopup aria-label="Menu" className="lg:hidden">
                  <div className="flex items-center justify-between gap-2 px-5 py-4">
                    {mark}
                    <Dialog.Close aria-label="Close menu" className={buttonLook({ variant: "ghost", size: "icon" })}>
                      <X aria-hidden />
                    </Dialog.Close>
                  </div>
                  <Menu entries={entries} pathname={pathname} name="menu-phone" />
                </SheetPopup>
              </Dialog.Root>
              <SearchBox places={places} pages={itemsOf(entries)} />
              <AccountMenu me={me} leave={leave} />
            </header>
          </div>
          <main id="content" className="mx-auto w-full max-w-6xl flex-1 space-y-6 px-4 py-6 sm:px-8 sm:py-8">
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
