"use client";

import { useSyncExternalStore } from "react";

import type { Me, SignIn, SupportGrant } from "./api-types";
import { closeCustomer, forgetSupport, grantFor, subscribe, type Opened } from "./support";

export type { Me, SignIn };

/** An error answer of the API, with text that can be shown. */
export class ApiFailure extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly fields: Record<string, string> = {},
    /** Seconds until another attempt makes sense, if the API said so. */
    readonly retryAfter: number | null = null,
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

/** Lists that pages have shown, for "back". They are gone with the sign-in. */
export const shownLists = new Map<string, unknown>();
// Nor may they come from another customer than the one that is open.
subscribe(() => shownLists.clear());

function set(next: Token | null, share = true) {
  if (!next) {
    shownLists.clear();
    forgetSupport();
  }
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

export type Answer = { data?: unknown; page?: { next_cursor?: string | null } };
type Extra = { headers?: Record<string, string>; signal?: AbortSignal };

/** Files go out as they are, everything else as JSON. */
const encoded = (body: unknown) =>
  body === undefined
    ? {}
    : body instanceof Blob
      ? { body, headers: { "Content-Type": body.type } }
      : { body: JSON.stringify(body), headers: { "Content-Type": "application/json" } };

async function fetched(
  method: string,
  path: string,
  body: unknown,
  access?: string,
  extra: Extra = {},
) {
  let response: Response;
  try {
    response = await fetch(path, {
      method,
      body: encoded(body).body,
      headers: {
        ...encoded(body).headers,
        ...extra.headers,
        ...(access ? { Authorization: `Bearer ${access}` } : {}),
      },
      signal: extra.signal,
    });
  } catch (error) {
    if (extra.signal?.aborted) throw error;
    throw new ApiFailure(0, "OFFLINE", "No connection to the server. Try again in a moment.");
  }
  if (response.ok) return response;
  const answer = (await response.json().catch(() => null)) as {
    error?: { code: string; message: string; fields?: Record<string, string> };
  } | null;
  const error = answer?.error;
  throw new ApiFailure(
    response.status,
    error?.code ?? "UNKNOWN",
    error?.message ?? "Something went wrong. Try again.",
    error?.fields,
    Number(response.headers.get("retry-after")) || null,
  );
}

/**
 * The same, inside the customer that a support agent has opened. A refusal can mean
 * that this has ended, which only the list of grants tells.
 */
async function fetchedFor(method: string, path: string, body: unknown, access: string, extra: Extra = {}) {
  const opened = grantFor(method, path);
  if (!opened) return fetched(method, path, body, access, extra);
  try {
    return await fetched(method, path, body, access, { ...extra, headers: { ...extra.headers, "X-Support-Grant": opened.id } });
  } catch (error) {
    if (error instanceof ApiFailure && error.status === 403 && !(await stillOpen(opened, access))) {
      closeCustomer(opened.id, `Your access to ${opened.name} has ended.`);
    }
    throw error;
  }
}

async function stillOpen({ id, customer }: Opened, access: string) {
  try {
    const answer = await send("GET", `/api/v1/support-grants?customer=${customer}`, undefined, access);
    return (answer.data as SupportGrant[]).some((grant) => grant.id === id && grant.open);
  } catch {
    // Not known, so nothing changes: the next request will tell.
    return true;
  }
}

async function send(...request: Parameters<typeof fetched>): Promise<Answer> {
  return answerIn(await fetched(...request));
}
const answerIn = async (response: Response) => ((await response.json().catch(() => null)) as Answer | null) ?? {};

/** For calls before a session exists. `access` is the token of a half-finished sign-in. */
export async function publicCall<T = undefined>(path: string, body: unknown, access?: string) {
  return (await send("POST", path, body, access)).data as T;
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
      const result = (await send("POST", "/api/v1/auth/refresh", undefined)).data as SignIn;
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

/** Sends as the signed-in user, once more with a new token if the old one is refused. */
async function signedInDo<T>(attempt: (access: string) => Promise<T>): Promise<T> {
  const expired = () => new ApiFailure(401, "UNAUTHENTICATED", "Your session has ended.");
  const access = await accessToken();
  if (!access) throw expired();
  try {
    return await attempt(access);
  } catch (error) {
    if (!failedWith(error, "UNAUTHENTICATED")) throw noticed(error);
  }
  const renewed = await accessToken(access);
  if (!renewed) throw expired();
  try {
    return await attempt(renewed);
  } catch (error) {
    throw noticed(error);
  }
}

/** The whole answer: `data`, and `page` for lists. Pages use `api.ts` instead. */
export const answerOf = (method: string, path: string, body?: unknown, extra?: Extra) =>
  signedInDo(async (access) => answerIn(await fetchedFor(method, path, body, access, extra)));

export async function call<T = undefined>(method: string, path: string, body?: unknown) {
  return (await answerOf(method, path, body)).data as T;
}

/** A file from the API, with the name that the API gives it. */
export async function download(path: string) {
  const response = await signedInDo((access) => fetchedFor("GET", path, undefined, access));
  const name = /filename="([^"]+)"/.exec(response.headers.get("content-disposition") ?? "")?.[1];
  const address = URL.createObjectURL(await response.blob());
  const link = document.createElement("a");
  link.href = address;
  link.download = name ?? "download";
  link.click();
  setTimeout(() => URL.revokeObjectURL(address), 60_000);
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
