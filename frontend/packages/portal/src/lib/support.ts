"use client";

import { useSyncExternalStore } from "react";
import type { Me, Permission, SupportGrant } from "./api-types";

/*
 * The customer that a support agent has opened. It lives in the memory of this tab
 * only: a new tab and a reload begin without one.
 */

/** `until` is by the clock of this computer. */
export type Opened = { id: string; customer: string; name: string; reason: string; until: number };
/** `leaving`: the customer is closed, and the page about it still has to go. */
type State = { opened: Opened | null; ended: string | null; leaving: boolean };
const NOTHING: State = { opened: null, ended: null, leaving: false };

let state = NOTHING;
const listeners = new Set<() => void>();

function set(next: State) {
  state = next;
  for (const listener of listeners) listener();
}

/** Clocks differ, so for a new grant only its length counts. */
export const untilOf = (grant: Pick<SupportGrant, "created_at" | "expires_at">, fresh: boolean, now = Date.now()) =>
  fresh ? now + Date.parse(grant.expires_at) - Date.parse(grant.created_at) : Date.parse(grant.expires_at);

export const openedNow = () => state.opened;

export function openCustomer(grant: SupportGrant, fresh: boolean) {
  set({
    opened: { id: grant.id, customer: grant.customer, name: grant.customer_name, reason: grant.reason, until: untilOf(grant, fresh) },
    ended: null,
    leaving: false,
  });
}

/** `sentence` says why it ended, unless the person did it. */
export function closeCustomer(id: string, sentence: string | null = null) {
  if (state.opened?.id === id) set({ opened: null, ended: sentence, leaving: true });
}

export const left = () => state.leaving && set({ ...state, leaving: false });
export const forgetEnd = () => state.ended && set({ ...state, ended: null });

/** With the sign-in, everything about the customer goes. */
export const forgetSupport = () => state !== NOTHING && set(NOTHING);

export const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};
export const useSupport = () => useSyncExternalStore(subscribe, () => state, () => NOTHING);

/** What the API answers without a customer; it refuses the grant there. */
const OUTSIDE = /^\/api\/v1\/(me|auth|support|support-grants|summary|mail-nodes|service-alerts|monitoring|import-switch)(\/|\?|$)/;

/** The header for one request, if it is about the opened customer. */
export function grantFor(method: string, path: string, opened = state.opened): Opened | null {
  return opened && method === "GET" && path.startsWith("/api/v1/") && !OUTSIDE.test(path) ? opened : null;
}

/** Until the description of the API has it; then the plain word. */
export const MAIL_LOG = "mail-log:read" as string as Permission;

/** What a support agent may do inside a customer: `ForSupport::Opened` in `crates/rbac`. */
const INSIDE: readonly Permission[] = [
  "users:read", "audit:read", "customers:read", "domains:read", "mailboxes:read", "billing:read",
  MAIL_LOG,
];

/** The signed-in person, and the customer that is open. */
export type Viewer = Me & { opened?: Opened };
export const viewer = (me: Me, opened: Opened | null): Viewer =>
  opened ? { ...me, permissions: [...new Set([...me.permissions, ...INSIDE])], opened } : me;

export const isSupport = (me: Me) => me.role === "SUPPORT_AGENT";
