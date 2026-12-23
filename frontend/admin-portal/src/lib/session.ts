"use client";

import { useSyncExternalStore } from "react";

export type SignIn = {
  access_token: string;
  expires_in: number;
  stage: "mfa_pending" | "mfa_setup" | "active";
};

export type Me = {
  id: string;
  email: string;
  display_name: string;
  role: string;
  tenant: { kind: "platform" | "master" | "reseller" | "customer"; id: string | null };
  stage: SignIn["stage"];
};

/** An error answer of the API, with text that can be shown. */
export class ApiFailure extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly fields: Record<string, string> = {},
  ) {
    super(message);
  }
}

/** `mfa-setup`: signed in, but first a second factor has to be set up. */
type State = "unknown" | "signed-in" | "mfa-setup" | "signed-out";
type Token = { value: string; expiresAt: number; mfaSetup: boolean };

// The access token lives only in memory. The refresh token is in a cookie that
// scripts cannot read.
let token: Token | null = null;
let state: State = "unknown";
const listeners = new Set<() => void>();
const channel =
  typeof BroadcastChannel === "undefined" ? null : new BroadcastChannel("resellermail-session");

function set(next: Token | null, share = true) {
  token = next;
  state = !next ? "signed-out" : next.mfaSetup ? "mfa-setup" : "signed-in";
  if (share) channel?.postMessage(next);
  for (const listener of listeners) listener();
}

// Other tabs take over a new token and a sign-out.
channel?.addEventListener("message", (event: MessageEvent<Token | null>) => {
  if (state !== "unknown" || event.data) set(event.data, false);
});

export function signedIn(result: SignIn) {
  set({
    value: result.access_token,
    expiresAt: Date.now() + (result.expires_in - 30) * 1000,
    mfaSetup: result.stage === "mfa_setup",
  });
}

/** The API wants a second factor before this session may go on. */
export function mfaSetupNeeded() {
  if (token && !token.mfaSetup) set({ ...token, mfaSetup: true });
}

export function useSessionState(): State {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => state,
    () => "unknown",
  );
}

async function send(method: string, path: string, body: unknown, access?: string) {
  let response: Response;
  try {
    response = await fetch(path, {
      method,
      headers: {
        ...(body === undefined ? {} : { "Content-Type": "application/json" }),
        ...(access ? { Authorization: `Bearer ${access}` } : {}),
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiFailure(0, "OFFLINE", "No connection to the server. Try again in a moment.");
  }
  const answer = (await response.json().catch(() => null)) as {
    data?: unknown;
    error?: { code: string; message: string; fields?: Record<string, string> };
  } | null;
  if (response.ok) return answer?.data;
  const error = answer?.error;
  throw new ApiFailure(
    response.status,
    error?.code ?? "UNKNOWN",
    error?.message ?? "Something went wrong. Try again.",
    error?.fields,
  );
}

/** For calls before a session exists. `access` is the token of a half-finished sign-in. */
export async function publicCall<T = undefined>(path: string, body: unknown, access?: string) {
  return (await send("POST", path, body, access)) as T;
}

const usable = (candidate: Token | null, refused?: string): candidate is Token =>
  candidate !== null && candidate.value !== refused && candidate.expiresAt > Date.now();

/**
 * A valid access token, or null if nobody is signed in. Tabs take turns, and
 * the one that waited finds the token the first one fetched.
 */
async function accessToken(refused?: string): Promise<string | null> {
  if (usable(token, refused)) return token.value;
  return navigator.locks.request("resellermail-refresh", async () => {
    if (usable(token, refused)) return token.value;
    try {
      const result = (await send("POST", "/api/v1/auth/refresh", undefined)) as SignIn;
      signedIn(result);
      return result.access_token;
    } catch (error) {
      if (error instanceof ApiFailure && (error.status === 401 || error.status === 403)) {
        set(null);
        return null;
      }
      throw error;
    }
  });
}

/** Finds out whether the browser still has a session. */
export async function restore() {
  await accessToken();
}

/** Call as the signed-in user. */
export async function call<T = undefined>(method: string, path: string, body?: unknown) {
  const expired = () => new ApiFailure(401, "UNAUTHENTICATED", "Your session has ended.");
  const access = await accessToken();
  if (!access) throw expired();
  try {
    return (await send(method, path, body, access)) as T;
  } catch (error) {
    if (!failedWith(error, "UNAUTHENTICATED")) throw noticed(error);
  }
  const renewed = await accessToken(access);
  if (!renewed) throw expired();
  try {
    return (await send(method, path, body, renewed)) as T;
  } catch (error) {
    throw noticed(error);
  }
}

const failedWith = (error: unknown, code: string) =>
  error instanceof ApiFailure && error.code === code;

/** Someone got a permission that needs a second factor while they were signed in. */
function noticed(error: unknown) {
  if (failedWith(error, "MFA_REQUIRED")) mfaSetupNeeded();
  return error;
}

export async function signOut() {
  try {
    await call("POST", "/api/v1/auth/logout");
  } catch (error) {
    // Already ended is as good; anything else means that we are still signed in.
    if (!(error instanceof ApiFailure && error.status === 401)) throw error;
  }
  set(null);
}

export const errorText = (error: unknown) =>
  error instanceof ApiFailure ? error.message : "Something went wrong. Try again.";
