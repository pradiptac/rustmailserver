"use client";

import Link from "next/link";
import { Fragment, useEffect, useState, type ReactNode } from "react";
import { Loading } from "../../components/ui";
import { ApiFailure, errorText, publicCall } from "../../lib/session";
import { useLinkToken } from "../../lib/link-token";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Title } from "../title";

/** Pages for owners of mailboxes. They have no account in the portal, so nothing here leads there. */
export const OWNER = { forgot: "/mailbox/forgot", recovery: "/mailbox/recovery", security: "/mailbox/security" };

/** Asks the API what a link is for, before anything is done with it. */
export function Opened<T>({ token, endpoint, title, help, children }: {
  token: string;
  endpoint: string;
  /** As long as nothing is known about the link. */
  title: string;
  /** What to do if it does not work any more. */
  help: ReactNode;
  children: (link: T) => ReactNode;
}) {
  const [answer, setAnswer] = useState<{ link: T } | { error: unknown }>();
  const [round, setRound] = useState(0);
  useEffect(() => {
    let left = false;
    publicCall<T>(endpoint, { token }).then(
      (link) => !left && setAnswer({ link }),
      (error: unknown) => !left && setAnswer({ error }),
    );
    return () => {
      left = true;
    };
  }, [endpoint, token, round]);
  if (answer && "link" in answer) return children(answer.link);
  const useless = answer && answer.error instanceof ApiFailure && answer.error.code === "INVALID_LINK";
  return (
    <>
      <Title>{title}</Title>
      {!answer && <Loading />}
      {answer && (
        <>
          <Alert tone="error" role="alert">{useless ? "This link does not work any more. It was used already, or it is too old." : errorText(answer.error)}</Alert>
          {useless ? (
            <div className="text-sm">{help}</div>
          ) : (
            <Button variant="outline" onClick={() => { setAnswer(undefined); setRound(round + 1); }}>Try again</Button>
          )}
        </>
      )}
    </>
  );
}

/** For a page that makes no sense without a link: `children` get the token. */
export function WithLink({ title, help, children }: { title: string; help: ReactNode; children: (token: string) => ReactNode }) {
  const token = useLinkToken();
  // With a key, another link begins anew.
  if (token) return <Fragment key={token}>{children(token)}</Fragment>;
  return (
    <>
      <Title>{title}</Title>
      {token === undefined ? (
        <Loading />
      ) : (
        <>
          <Alert tone="error">This link is incomplete. Open it from the email again, or copy all of it.</Alert>
          <div className="text-sm">{help}</div>
        </>
      )}
    </>
  );
}

export const ForgotLink = () => <Link href={OWNER.forgot} className="link">Forgot your password?</Link>;
export const SecurityPageLink = ({ children }: { children: ReactNode }) => <Link href={OWNER.security} className="link">{children}</Link>;
export const RecoveryLink = ({ children }: { children: ReactNode }) => <Link href={OWNER.recovery} className="link">{children}</Link>;
