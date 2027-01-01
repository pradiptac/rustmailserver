"use client";

import { Smartphone } from "lucide-react";
import { QRCodeSVG } from "qrcode.react";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { FormDialog } from "../../../components/dialog";
import { Checkbox, ErrorAlert, Select, SubmitButton, text, useSubmit } from "../../../components/form";
import { Loading } from "../../../components/ui";
import { CopyValue } from "../../../features/mail/parts";
import { AndroidByHand, IphoneByHand, phonesCan, Steps } from "../../../features/mail/phone-help";
import { PhoneList, phonesAsOf, phonesBusy, PhoneStays, removed, removePhoneTitle } from "../../../features/mail/phones";
import type { CreatedAppPassword, Phone, PhoneProfile, Phones, PhoneSettings } from "../../../lib/api-types";
import { dateTime } from "../../../lib/format";
import { ownerCall } from "../../../lib/session";
import { Alert } from "../../../ui/alert";
import { Button, buttonLook } from "../../../ui/button";
import { Disclosure } from "../../../ui/disclosure";
import { Make, MOST } from "./app-passwords";
import { said, Step, within, type Part, type State } from "./parts";

const TITLE = "Set up a phone";
type Kind = "iphone" | "android";
/** The settings, or why there are none. The app password is there in any case and must not get lost. */
type Profile = { is: "there"; profile: PhoneProfile } | { is: "failed"; why: string };

const withoutExchange = (phones: PhoneSettings): PhoneSettings => ({ ...phones, active_sync: null });
/** Android does everything with one account of that kind. An iPhone has the profile, unless Exchange is all that is allowed. */
const byExchange = (kind: Kind, phones: PhoneSettings) => Boolean(phones.active_sync) && (kind === "android" || !phonesCan(withoutExchange(phones)));

/** First the app password, because the phone asks for it in the middle of the rest. */
export function SetUpPhone(props: Part) {
  const { state, go, changed, expired } = props;
  const [kind, setKind] = useState<Kind | null>(null);
  const [made, setMade] = useState<CreatedAppPassword | null>(null);
  const [profile, setProfile] = useState<Profile | null>(null);
  const fetchProfile = () =>
    ownerCall<PhoneProfile>("POST", "/phone-profile", {}).then(
      (one) => setProfile({ is: "there", profile: one }),
      (error: unknown) => setProfile({ is: "failed", why: said(error) }),
    );

  const [looking, setLooking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** What the phone may use decides which app password it needs, and may have changed since the page was opened. */
  const choose = async (one: Kind) => {
    if (looking) return;
    setLooking(true);
    setError(null);
    try {
      changed(await within(expired, () => ownerCall<State>("GET", "")));
      setKind(one);
    } catch (failure) {
      setError(said(failure));
    }
    setLooking(false);
  };

  if (made && kind) {
    const done = () => {
      changed(made.state);
      go("main");
    };
    return kind === "iphone"
      ? <Iphone made={made} profile={profile} again={fetchProfile} done={done} />
      : <Android made={made} done={done} />;
  }
  if (kind) {
    return (
      <Make
        {...props}
        title={`First an app password for the ${kind === "iphone" ? "iPhone" : "phone"}`}
        hint="Step 1 of 2. The phone uses it instead of your password. If you lose the phone, you remove only this one."
        name={kind === "iphone" ? "My iPhone" : "My Android phone"}
        exchange={byExchange(kind, state.phones)}
        back={() => setKind(null)}
        done={async (one) => {
          if (kind === "iphone" && phonesCan(withoutExchange(one.state.phones))) await fetchProfile();
          else setProfile(null);
          setMade(one);
        }}
      />
    );
  }
  return (
    <Step title={TITLE} hint="For mail, calendar and contacts, as far as your company allows them." back={() => go("main")}>
      {!state.app_passwords_allowed ? (
        <div className="space-y-3">
          <Alert tone="warning">Set up two-step sign-in first. Then you can connect a phone.</Alert>
          <Button size="lg" className="w-full" onClick={() => go("two-step")}>Set up two-step sign-in</Button>
        </div>
      ) : state.app_passwords.length >= MOST ? (
        <div className="space-y-3">
          <Alert tone="info">Each phone gets an app password, and {MOST} are the most. Remove one that you do not use any more.</Alert>
          <Button size="lg" className="w-full" onClick={() => go("app-passwords")}>Show my app passwords</Button>
        </div>
      ) : (
        <>
          <p className="text-sm">Which phone is it? Have it at hand. It takes about five minutes.</p>
          <ErrorAlert>{error}</ErrorAlert>
          <div className="grid gap-2" aria-busy={looking}>
            <Button size="lg" onClick={() => void choose("iphone")}>iPhone or iPad</Button>
            <Button size="lg" onClick={() => void choose("android")}>Android phone</Button>
          </div>
        </>
      )}
    </Step>
  );
}

const Section = ({ title, children }: { title: string; children: ReactNode }) => (
  <section className="space-y-3 border-t pt-5 text-sm">
    <h2 className="text-base font-medium">{title}</h2>
    {children}
  </section>
);

const Password = ({ made, hint }: { made: CreatedAppPassword; hint: string }) => (
  <>
    <CopyValue label="App password" value={made.password} hint={hint} />
    <p className="text-sm text-muted-foreground">Leave this page open until the phone works. You will not see the app password again.</p>
  </>
);

function Finish({ done }: { done: () => void }) {
  return (
    <form method="post" className="space-y-4 border-t pt-5" onSubmit={(event) => { event.preventDefault(); done(); }}>
      <Checkbox label="The phone is set up" hint="Or you have saved the app password for later." required />
      <SubmitButton pending={false}>Done</SubmitButton>
    </form>
  );
}

function Iphone({ made, profile, again, done }: { made: CreatedAppPassword; profile: Profile | null; again: () => Promise<void>; done: () => void }) {
  const { phones } = made.state;
  if (!profile) {
    // Only ActiveSync is allowed, and that is not in the settings to scan.
    return (
      <Step key="hand" title="Set up your iPhone" hint="Step 2 of 2.">
        <Password made={made} hint="Enter this one where the iPhone asks for a password." />
        <Section title="Add the account"><IphoneByHand phones={phones} /></Section>
        <Finish done={done} />
      </Step>
    );
  }
  return (
    <Step key="scan" title="Set up your iPhone" hint="Step 2 of 2. The settings come from a code. You enter only the app password.">
      <Password made={made} hint="The iPhone asks for it later, up to three times." />
      <Section title="1. Load the settings">
        {profile.is === "there" ? <Scan key={profile.profile.url} profile={profile.profile} again={again} /> : <Again text={profile.why} again={again} />}
      </Section>
      <Section title="2. Install them on the iPhone">
        <Steps>
          {[
            "If the iPhone asks whether the page may load a profile, press Allow.",
            "Open the app Settings. Near the top it says Profile Downloaded. Press it.",
            "Press Install, and enter the code that unlocks your iPhone.",
            "Enter the app password from this page wherever a password is asked for.",
          ]}
        </Steps>
        <Alert tone="info">
          <p className="font-medium">The iPhone says “Not Signed” in red. That is expected.</p>
          <p>It means that Apple has not checked who made the settings. You made them yourself on this page. Never install a profile that somebody sent to you.</p>
        </Alert>
      </Section>
      <Disclosure title="It does not work?" className="text-sm">
        <div className="space-y-5">
          <p>If nothing happens after the scan, open the link in Safari: other browsers do not pass the settings on. If the iPhone does not find Profile Downloaded, look under General, VPN &amp; Device Management. Or enter everything by hand:</p>
          <IphoneByHand phones={withoutExchange(phones)} />
        </div>
      </Disclosure>
      <Finish done={done} />
    </Step>
  );
}

function Again({ text: why, again }: { text: string; again: () => Promise<void> }) {
  const { onSubmit, pending, message } = useSubmit(again);
  return (
    <form method="post" onSubmit={onSubmit} className="space-y-3">
      <Alert tone="warning" role="status">{why}</Alert>
      <ErrorAlert>{message}</ErrorAlert>
      <Button type="submit" variant="outline" aria-disabled={pending}>Make a new code</Button>
    </form>
  );
}

function Scan({ profile: { url, expires_at }, again }: { profile: PhoneProfile; again: () => Promise<void> }) {
  const [over, setOver] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setOver(true), Math.max(new Date(expires_at).getTime() - Date.now(), 0));
    return () => clearTimeout(timer);
  }, [expires_at]);
  if (over) return <Again text="The code worked for ten minutes, and they are over. If the iPhone has the settings already, go on below." again={again} />;
  return (
    <>
      {/* Nobody can scan the screen of the phone with the phone itself. */}
      <div className="hidden space-y-2 pointer-coarse:block">
        <p>You read this on the iPhone itself? Copy the app password first, and then:</p>
        <a href={url} className={buttonLook({ variant: "outline", size: "lg", className: "w-full" })}><Smartphone aria-hidden />Load the settings on this iPhone</a>
      </div>
      <p>Point the camera of the iPhone at this code, and press the link that appears.</p>
      {/* Scanners need dark on light, whatever the theme is. */}
      <div className="flex justify-center rounded-xl border bg-white p-4"><QRCodeSVG value={url} size={200} title="QR code with the settings for an iPhone" /></div>
      <p className="text-muted-foreground">It works until {dateTime(expires_at)}, and has no password in it.</p>
    </>
  );
}

function Android({ made, done }: { made: CreatedAppPassword; done: () => void }) {
  const { phones } = made.state;
  const others = withoutExchange(phones);
  return (
    <Step title="Set up your Android phone" hint="Step 2 of 2. The names of the buttons differ a little from phone to phone.">
      <Password made={made} hint="Enter this one where the phone asks for a password, not that of your mailbox." />
      <Section title="Add the account">
        {/* One account is enough, so the longer way waits behind it. */}
        <AndroidByHand phones={phones.active_sync ? { ...phones, mail: {}, calendars: null, contacts: null } : phones} />
      </Section>
      {phones.active_sync && phonesCan(others) && (
        <Disclosure title="Your phone does not know Exchange?" className="text-sm"><AndroidByHand phones={others} named /></Disclosure>
      )}
      <Finish done={done} />
    </Step>
  );
}

/** Those that use the mailbox by ActiveSync. */
export function MyPhones({ state, go, changed, expired }: Part) {
  const [known, setKnown] = useState<Phones | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [removing, setRemoving] = useState<Phone | null>(null);
  const look = useCallback(() => {
    within(expired, () => ownerCall<Phones>("GET", "/phones")).then((now) => { setKnown(now); setFailed(null); }, (error: unknown) => setFailed(said(error)));
    // Only the first time and by the clock: `expired` is a new function each time.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useEffect(look, [look]);
  const busy = known !== null && phonesBusy(known);
  useEffect(() => {
    if (!busy) return;
    const timer = setInterval(look, 3000);
    return () => clearInterval(timer);
  }, [busy, look]);
  const passwords = state.app_passwords.filter(({ id }) => id);
  return (
    <Step title="Phones with my mailbox" hint="Those with an account of the kind “Exchange”. Phones that were set up in another way are not in this list, but each has its app password." back={() => go("main")}>
      <ErrorAlert>{failed}</ErrorAlert>
      {known ? (
        <>
          {known.items.length > 0 ? <PhoneList items={known.items} remove={setRemoving} /> : known.checked_at && <p className="text-sm">There is none.</p>}
          <p role="status" className="text-sm text-muted-foreground">{phonesAsOf(known)}</p>
        </>
      ) : failed ? (
        <Button variant="outline" onClick={look}>Try again</Button>
      ) : (
        <Loading />
      )}
      {removing && (
        <FormDialog
          title={removePhoneTitle(removing)}
          submit="Remove the phone"
          danger
          close={() => setRemoving(null)}
          action={async (data) => {
            const password = text(data, "app_password");
            const left = await within(expired, () => removed(ownerCall<Phones>("DELETE", `/phones/${encodeURIComponent(removing.id)}`)));
            if (left) setKnown(left);
            if (password) changed(await within(expired, () => ownerCall<State>("DELETE", `/app-passwords/${encodeURIComponent(password)}`)));
            if (!left) look();
          }}
        >
          <PhoneStays />
          {passwords.length > 0 ? (
            <Select label="App password of this phone" name="app_password" defaultValue="" hint="We cannot see which one it uses. Choose it by its name, and it is removed too.">
              <option value="">Remove none</option>
              {passwords.map(({ id, description }) => <option key={id} value={id ?? ""}>{description || "Without a name"}</option>)}
            </Select>
          ) : (
            <p>If you entered the password of your mailbox on the phone, choose a new password here afterwards.</p>
          )}
          <p className="text-muted-foreground">Is the phone lost? Only its maker can lock or empty it from afar, for example with “Find My” of Apple or “Find Hub” of Google.</p>
        </FormDialog>
      )}
    </Step>
  );
}
