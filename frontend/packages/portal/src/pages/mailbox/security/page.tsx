"use client";

import { ChevronRight, KeyRound, LifeBuoy, LockKeyhole, ScanQrCode, Smartphone, TabletSmartphone, type LucideIcon } from "lucide-react";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { FormDialog } from "../../../components/dialog";
import { ErrorAlert, SubmitButton, useSubmit } from "../../../components/form";
import { Loading } from "../../../components/ui";
import { phonesCan } from "../../../features/mail/phone-help";
import type { MailboxRecoveryCodes, SecurityLink } from "../../../lib/api-types";
import { longDate } from "../../../lib/format";
import { useLinkToken } from "../../../lib/link-token";
import { codeOf } from "../../../lib/failure";
import { ownerCall } from "../../../lib/session";
import { Alert } from "../../../ui/alert";
import { Button, buttonLook } from "../../../ui/button";
import { Title } from "../../title";
import { ForgotLink, Opened } from "../opened";
import { AppPasswords } from "./app-passwords";
import { Name, NewPassword, newPasswordOf, Proof, proofOf, said, Step, within, type Part, type State, type View } from "./parts";
import { MyPhones, SetUpPhone } from "./phone";
import { Codes, SetUp } from "./set-up";
import { PAGE, SignIn } from "./sign-in";

/**
 * Where owners of mailboxes look after their sign-in. They have no account in the portal: the page
 * has a session of its own, for a quarter of an hour, in a cookie that scripts cannot read.
 */
export function MailboxSecurityPage() {
  const token = useLinkToken();
  const [used, setUsed] = useState<string | null>(null);
  if (token === undefined) return <Loading />;
  if (token && token !== used) {
    return (
      <Opened<SecurityLink>
        key={token}
        token={token}
        endpoint="/api/v1/mailbox-security/link"
        title={PAGE}
        help={
          <div className="space-y-2">
            <p>If you have set up two-step sign-in with it already, all is well.</p>
            {/* The token is not in the address any more, so this is this page without it. */}
            <p>If not, <Button variant="link" onClick={() => setUsed(token)}>sign in here</Button> and ask for a new link, or ask the administrator of your company.</p>
          </div>
        }
      >
        {(link) => <Owner link={{ ...link, token }} />}
      </Opened>
    );
  }
  return <Owner />;
}

type Session = { is: "looking" } | { is: "out"; note?: ReactNode; link?: boolean } | { is: "in"; state: State } | { is: "failed"; error: unknown };

function Owner({ link }: { link?: SecurityLink & { token: string } }) {
  const [session, setSession] = useState<Session>(link ? { is: "out", link: true } : { is: "looking" });
  const [view, setView] = useState<View>("main");
  const look = useCallback(() => {
    ownerCall<State>("GET", "").then(
      (state) => setSession({ is: "in", state }),
      (error: unknown) => setSession((before) => (codeOf(error) === "UNAUTHENTICATED" ? { is: "out", note: before.is === "in" ? LATE : undefined } : before.is === "in" ? before : { is: "failed", error })),
    );
  }, []);
  useEffect(() => {
    if (!link) look();
  }, [look, link]);
  const pending = session.is === "in" && session.state.pending;
  useEffect(() => {
    if (!pending) return;
    const timer = setInterval(look, 2000);
    return () => clearInterval(timer);
  }, [pending, look]);
  const ends = session.is === "in" && view === "main" ? session.state.ends_at : null;
  useEffect(() => {
    if (!ends) return;
    // The page of somebody who has gone away shows nothing any more.
    const timer = setTimeout(look, Math.max(new Date(ends).getTime() - Date.now(), 0) + 1000);
    return () => clearTimeout(timer);
  }, [ends, look]);

  if (session.is === "looking") return <Loading />;
  if (session.is === "failed") {
    return (
      <>
        <Title>{PAGE}</Title>
        <ErrorAlert>{said(session.error)}</ErrorAlert>
        <Button variant="outline" onClick={() => { setSession({ is: "looking" }); look(); }}>Try again</Button>
      </>
    );
  }
  if (session.is === "out") {
    return (
      <SignIn
        link={session.link ? link : undefined}
        note={session.note}
        done={(state) => {
          // With a link, or after a lost phone, there is only one thing that people came for.
          setView(link && session.link || state.recovering ? "two-step" : "main");
          setSession({ is: "in", state });
        }}
      />
    );
  }
  const part: Part = {
    state: session.state,
    changed: (state) => setSession({ is: "in", state }),
    go: setView,
    expired: () => setSession({ is: "out", note: LATE }),
  };
  const leave = (note?: ReactNode) => setSession({ is: "out", note });
  switch (view) {
    case "two-step":
      return <SetUp {...part} />;
    case "app-passwords":
      return <AppPasswords {...part} />;
    case "phone":
      return <SetUpPhone {...part} />;
    case "phones":
      return <MyPhones {...part} />;
    case "password":
      return <ChangePassword {...part} />;
    case "codes":
      return <NewCodes {...part} />;
    case "main":
      return <Main {...part} leave={leave} />;
  }
}

const LATE = "For your safety this page closes after 15 minutes. Sign in again to go on.";

function Row({ icon: Icon, title, hint, open }: { icon: LucideIcon; title: string; hint: ReactNode; open: () => void }) {
  return (
    <li>
      <button type="button" onClick={open} className="flex w-full cursor-pointer items-center gap-3.5 rounded-lg px-2 py-3 text-left text-sm transition-colors hover:bg-accent focus-visible:-outline-offset-2">
        <span className="grid size-9 shrink-0 place-items-center rounded-lg bg-tile/10 text-tile dark:bg-tile/15"><Icon className="size-5" aria-hidden /></span>
        <span className="min-w-0 flex-1">
          <span className="block font-medium">{title}</span>
          <span className="block text-muted-foreground">{hint}</span>
        </span>
        <ChevronRight className="size-4 shrink-0 text-muted-foreground" aria-hidden />
      </button>
    </li>
  );
}

function Main({ state, go, changed, expired, leave }: Part & { leave: (note?: ReactNode) => void }) {
  const [off, setOff] = useState(false);
  const signOut = useSubmit(async () => {
    await ownerCall("POST", "/close");
    leave("You are signed out.");
  });
  const { two_step: on, asked, locked, recovering, due_at: due, recovery_codes_left: left, copied_to: copies } = state;
  const count = state.app_passwords.length;
  const only = locked || recovering;
  return (
    <Step title={PAGE} hint={<Name>{state.address}</Name>}>
      {state.pending && <p role="status" className="text-sm text-muted-foreground">The mail server is taking over the last change…</p>}
      {recovering ? (
        <Alert tone="warning">
          <p className="font-medium">Set up another phone now.</p>
          <p>You came in with a recovery code. Until you have finished, nothing else is possible here.</p>
        </Alert>
      ) : locked ? (
        <Alert tone="error">
          <p className="font-medium">Your mailbox waits for two-step sign-in.</p>
          <p>Your company asks for it, and the time to set it up is over. Until it is done you cannot open the mailbox with your password. Mail for you arrives and is kept.</p>
        </Alert>
      ) : on ? (
        <Alert tone="success">
          <p className="font-medium">Two-step sign-in is on.</p>
          <p>Nobody opens your mailbox with the password alone.</p>
        </Alert>
      ) : asked ? (
        <Alert tone="warning">
          <p className="font-medium">Set up two-step sign-in{due && ` by ${longDate(due)}`}.</p>
          <p>Your company asks for it. After that day you cannot open the mailbox until it is done.</p>
        </Alert>
      ) : (
        <Alert tone="info">
          <p className="font-medium">Two-step sign-in is off.</p>
          <p>Your password alone opens the mailbox. With two-step sign-in a thief would need your phone as well.</p>
        </Alert>
      )}
      {copies.length > 0 && (
        <Alert tone="info">
          <p className="font-medium">Copies of your mail go to somebody else in your company.</p>
          <ul className="space-y-1">
            {copies.map(({ address, incoming, outgoing }) => (
              <li key={address}><span className="font-medium break-all">{address}</span> gets {incoming && outgoing ? "all mail that arrives and that you send" : incoming ? "all mail that arrives" : "all mail that you send"}.</li>
            ))}
          </ul>
          <p>An administrator of your company has set this. Ask there if you want to know why.</p>
        </Alert>
      )}
      {!on || recovering ? <Button size="lg" className="w-full" onClick={() => go("two-step")}>{recovering ? "Set up another phone" : "Set up two-step sign-in"}</Button> : null}
      {on && left <= 3 && !recovering && (
        <Alert tone="warning">{left === 0 ? "You have no recovery codes left." : `You have only ${left} recovery ${left === 1 ? "code" : "codes"} left.`} Make new ones, so that you get in if you lose your phone.</Alert>
      )}
      {!only && (
        <ul className="-mx-2 divide-y border-t">
          {phonesCan(state.phones) && <Row icon={Smartphone} title="Set up a phone" hint="Mail, calendar and contacts on an iPhone or Android phone." open={() => go("phone")} />}
          {state.may_use.active_sync && <Row icon={TabletSmartphone} title="Phones with my mailbox" hint="See which ones use it, and remove one." open={() => go("phones")} />}
          <Row icon={KeyRound} title="App passwords" hint={count === 0 ? "For phones and mail programs. You have none." : `For phones and mail programs. You have ${count}.`} open={() => go("app-passwords")} />
          {(on || !asked) && <Row icon={LockKeyhole} title="New password" hint="Change the password of your mailbox." open={() => go("password")} />}
          {on && <Row icon={ScanQrCode} title="Another phone for codes" hint="Move two-step sign-in to a new phone." open={() => go("two-step")} />}
          {on && <Row icon={LifeBuoy} title="Recovery codes" hint={`${left} left, for a lost phone.`} open={() => go("codes")} />}
        </ul>
      )}
      {state.networks_limited && <p className="text-sm text-muted-foreground">Your company allows opening this mailbox only from certain networks, such as the one of the office.</p>}
      {on && !recovering && (
        <p className="text-sm text-muted-foreground">
          {asked ? "Your company asks for two-step sign-in, so you cannot turn it off." : <Button variant="link" className="min-h-6" onClick={() => setOff(true)}>Turn off two-step sign-in</Button>}
        </p>
      )}
      <ErrorAlert>{signOut.message}</ErrorAlert>
      <form method="post" onSubmit={signOut.onSubmit} className="flex flex-wrap items-center justify-between gap-2 border-t pt-5">
        {only ? <span /> : <a href={state.webmail_url} rel="noopener" className={buttonLook({ variant: "outline" })}>Go to webmail</a>}
        <Button type="submit" variant="ghost" aria-disabled={signOut.pending}>Sign out</Button>
      </form>
      {off && (
        <FormDialog
          title="Turn off two-step sign-in?"
          submit="Turn it off"
          danger
          close={() => setOff(false)}
          action={async (data) => changed(await within(expired, () => ownerCall<State>("POST", "/two-step/remove", proofOf(data))))}
        >
          {(fields) => (
            <>
              <p>Then your password alone opens the mailbox again. Your recovery codes stop working.</p>
              <Proof code fields={fields} address={state.address} />
            </>
          )}
        </FormDialog>
      )}
    </Step>
  );
}

function ChangePassword({ state, changed, go, expired }: Part) {
  const [done, setDone] = useState(false);
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const new_password = newPasswordOf(data);
    changed(await within(expired, () => ownerCall<State>("POST", "/password", { ...proofOf(data), new_password })));
    setDone(true);
  });
  const programs = "Phones and mail programs are signed out. App passwords do not work any more: make a new one for each.";
  if (done) {
    return (
      <Step key="done" title="Your password was changed">
        <Alert role="status" tone="success">From now on use the new password for webmail.</Alert>
        <p className="text-sm">{programs}</p>
        <div className="grid gap-2">
          <Button size="lg" onClick={() => go("app-passwords")}>Make an app password</Button>
          <Button variant="ghost" onClick={() => go("main")}>Back to the overview</Button>
        </div>
      </Step>
    );
  }
  return (
    <Step key="form" title="New password" hint="For your mailbox. Everybody who is signed in with the old one is signed out." back={pending ? undefined : () => go("main")}>
      <Alert tone="info">{programs}</Alert>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Proof code={state.two_step} fields={fields} address={state.address} />
        <NewPassword fields={fields} />
        <SubmitButton pending={pending}>Change the password</SubmitButton>
      </form>
      <p className="text-sm text-muted-foreground">You do not know the present one? <ForgotLink /></p>
    </Step>
  );
}

function NewCodes({ state, changed, go, expired }: Part) {
  const [codes, setCodes] = useState<MailboxRecoveryCodes | null>(null);
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => setCodes(await within(expired, () => ownerCall<MailboxRecoveryCodes>("POST", "/recovery-codes", proofOf(data)))));
  if (codes) return <Codes address={state.address} codes={codes.recovery_codes} done={() => { changed(codes.state); go("main"); }} />;
  return (
    <Step title="New recovery codes" hint={`You have ${state.recovery_codes_left} left. New ones replace all of them.`} back={pending ? undefined : () => go("main")}>
      <form method="post" onSubmit={onSubmit} className="space-y-4">
        <ErrorAlert>{message}</ErrorAlert>
        <Proof code fields={fields} address={state.address} />
        <SubmitButton pending={pending}>Make new codes</SubmitButton>
      </form>
    </Step>
  );
}
