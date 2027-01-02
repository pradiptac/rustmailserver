"use client";

import { ChevronsUpDown, LogOut, Menu as MenuIcon, MonitorSmartphone, Scale, ShieldCheck, UserPen, X } from "lucide-react";
import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { createContext, useContext, useEffect, useState, type ReactNode } from "react";
import type { MyBrand } from "../lib/api-types";
import { barFor, closedPage, currentItem, fromBefore, itemsOf, menuFor, searchFor, type Portal } from "../lib/portal";
import { longDate } from "../lib/format";
import { readBy } from "../lib/refusals";
import { ROLES } from "../lib/roles";
import { useSupport, viewer, type Viewer } from "../lib/support";
import { anotherAccount, call, canSignOut, errorText, mfaSetupNeeded, refusedText, restore, signOut, useSessionState, type Me } from "../lib/session";
import { Alert } from "../ui/alert";
import { Button, buttonLook } from "../ui/button";
import { cn } from "../ui/cn";
import { Dialog, SheetPopup } from "../ui/dialog";
import { Menu as Dropdown, menuItemLook, MenuPopup } from "../ui/dropdown-menu";
import { Spinner } from "../ui/spinner";
import { AttentionBell, AttentionProvider, type AttentionHook } from "./attention";
import { AuthLayout } from "./auth-layout";
import { Bar } from "./bar";
import { BrandMark, useBrand } from "./brand";
import { ConfirmPlace } from "./dialog";
import { useKeptFocus } from "./focus";
import { Footer } from "./footer";
import { Forbidden } from "./forbidden";
import { ErrorAlert } from "./form";
import { FromBefore } from "./billing-elsewhere";
import { Menu } from "./menu";
import { Notices } from "./notice";
import { Avatar } from "./person";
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

/** What belongs to the person: at the top on every screen, and at the bottom of the menu on the left. */
function AccountMenu({ me, leave, place }: { me: Me; leave: () => void; place: "header" | "menu" }) {
  const company = me.tenant_name ?? "Platform";
  return (
    <Dropdown.Root modal={false}>
      {place === "header" ? (
        <Dropdown.Trigger className="shrink-0 rounded-full transition-shadow hover:ring-3 hover:ring-primary/25 aria-expanded:ring-3 aria-expanded:ring-primary/25">
          <Avatar name={me.display_name} />
          <span className="sr-only">{me.display_name}, own account</span>
        </Dropdown.Trigger>
      ) : (
        <Dropdown.Trigger className="flex w-full min-w-0 items-center gap-3 rounded-lg p-2 text-left transition-colors hover:bg-sidebar-accent/60 aria-expanded:bg-sidebar-accent/60">
          <Avatar name={me.display_name} className="size-10" />
          <span className="min-w-0 flex-1">
            <span className="block truncate text-sm font-semibold">{me.display_name}</span>
            <span className="block truncate text-sm text-muted-foreground">{me.tenant_name ?? ROLES[me.role]}</span>
          </span>
          <ChevronsUpDown className="size-4 shrink-0 text-muted-foreground" aria-hidden />
        </Dropdown.Trigger>
      )}
      <MenuPopup {...(place === "menu" && { side: "top", align: "start" })}>
        <div className="mb-1.5 border-b px-2.5 pt-1.5 pb-3 text-sm">
          <p className="truncate font-medium">{me.display_name}</p>
          <p className="truncate text-muted-foreground">{me.email}</p>
          <p className="truncate text-muted-foreground">{ROLES[me.role]}, {company}</p>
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

/** The company will ask for two-step sign-in. On every page, but not where one sets it up. */
function TwoStepSoon({ me }: { me: Me }) {
  const pathname = usePathname();
  const from = me.two_step_required_from;
  if (!from || me.mfa_enabled || pathname === "/account/security") return null;
  return (
    <Alert tone="warning" action={<Link href="/account/security" className={buttonLook({ size: "sm" })}>Set it up now</Link>}>
      <p className="font-medium">{me.tenant_name ?? "Your company"} asks everybody for two-step sign-in from {longDate(from)}.</p>
      <p>It takes about two minutes, and you need your phone. After that day you can only sign in once it is set up.</p>
    </Alert>
  );
}

/**
 * Menu on the left, header, content and footer. Shows its content only to
 * people who are signed in and at home in this portal: the right one of the
 * three, and for customers the address of their brand.
 */
export function Shell({
  portal,
  attention,
  above,
  children,
}: {
  portal: Portal;
  /** What needs the person, for the bell and the dashboard. */
  attention: AttentionHook;
  /** What everybody has to see first, on every page. */
  above?: ReactNode;
  children: ReactNode;
}) {
  const session = useSessionState();
  const router = useRouter();
  const { name } = useBrand();
  const pathname = usePathname();
  const [person, setMe] = useState<Me | null>(null);
  const { opened, leaving } = useSupport();
  const me = person && viewer(person, opened);
  const [home, setHome] = useState<MyBrand | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** The page on which somebody opened the menu of phones. Another page closes it. */
  const [drawer, setDrawer] = useState<string | null>(null);
  const [menu] = useState(() => Dialog.createHandle());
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
        readBy(result);
        setMe(result);
        setError(null);
      },
    ).catch((failure: unknown) => setError(errorText(failure)));
  }, [pathname, router, session]);

  const leave = () => {
    signOut().catch((failure: unknown) => setError(errorText(failure)));
  };

  if (session === "elsewhere") {
    return (
      <AuthLayout badge={portal.badge}>
        <h1 className="text-2xl font-semibold tracking-tight">You cannot use the portal from here</h1>
        <Alert tone="warning" role="alert">{refusedText()}</Alert>
        <p className="text-sm">
          Nothing is lost. Connect to the network of your company, for example in the office or with its VPN, and try again: you are
          still signed in there.
        </p>
        {/* What the page has asked for last was refused for the same reason. */}
        {error && error !== refusedText() && <ErrorAlert>{error}</ErrorAlert>}
        <div className="flex flex-wrap gap-2">
          <Button onClick={() => window.location.reload()}>Try again</Button>
          {canSignOut() ? (
            <Button variant="outline" onClick={leave}>Sign out</Button>
          ) : (
            <Button variant="outline" onClick={anotherAccount}>Sign in with another account</Button>
          )}
        </div>
      </AuthLayout>
    );
  }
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
  const bar = barFor(portal, entries);
  return (
    <MeContext value={{ me, set: setMe, home }}>
      <AttentionProvider find={attention}>
      <a href="#content" className={cn(buttonLook({ size: "sm" }), "sr-only z-30 focus:not-sr-only focus:absolute focus:m-2 focus:px-3")}>
        Skip to content
      </a>
      {/* Around nothing of the page: a window inside it would count as a second one and not dim the page. */}
      <Dialog.Root handle={menu} open={drawer === pathname} onOpenChange={(open) => setDrawer(open ? pathname : null)}>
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
      <div className="min-h-dvh lg:flex">
        <aside className="sticky top-0 hidden h-dvh w-60 shrink-0 flex-col border-r bg-sidebar lg:flex">
          <div className="flex min-h-18 items-center px-5 py-3">{mark}</div>
          <Menu entries={entries} pathname={pathname} name="menu" />
          <div className="mx-3 border-t py-3">
            <AccountMenu me={me} leave={leave} place="menu" />
          </div>
        </aside>
        <div className="flex min-h-dvh min-w-0 flex-1 flex-col">
          <div className={`sticky top-0 z-20 ${opened ? "[@media(max-height:30rem)]:static" : ""}`}>
            {opened && <SupportBanner opened={opened} />}
            <header className="flex h-14 items-center gap-1 border-b bg-sidebar/95 px-4 backdrop-blur sm:gap-2 sm:px-6 lg:h-18 lg:px-8">
                <Dialog.Trigger handle={menu} aria-label="Open menu" className={cn(buttonLook({ variant: "ghost", size: "icon" }), "-ml-2 size-9 pointer-coarse:size-10 lg:hidden")}>
                  <MenuIcon className="size-5" aria-hidden />
                </Dialog.Trigger>
              <Link href="/" className="mr-auto min-w-0 truncate rounded-xs text-base font-semibold tracking-tight lg:hidden">{name}</Link>
              <SearchBox places={places} pages={itemsOf(entries)} />
              <AttentionBell />
              <span className="ml-1 flex lg:ml-2">
                <AccountMenu me={me} leave={leave} place="header" />
              </span>
            </header>
          </div>
          <main id="content" className="mx-auto w-full max-w-7xl flex-1 space-y-5 px-4 py-5 sm:px-6 sm:py-6 lg:px-8">
            {error && <ErrorAlert>{error}</ErrorAlert>}
            {above}
            <TwoStepSoon me={me} />
            {!closed && fromBefore(portal, me, home, pathname) && <FromBefore me={me} />}
            <Notices>{closed ? leaving ? <Loading /> : <Forbidden page={closed} me={me} support={portal.support} /> : children}</Notices>
            <ConfirmPlace />
          </main>
          <Footer changes={portal.changes} />
          <Bar menu={menu} items={bar} current={currentItem(entries, pathname)} />
        </div>
      </div>
      </AttentionProvider>
    </MeContext>
  );
}
