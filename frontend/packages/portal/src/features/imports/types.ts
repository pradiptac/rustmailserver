/*
 * Types of the import of old mail, written by hand after the outline of the API, because
 * openapi.json does not have these routes yet. When it has them: delete this file, import
 * the same names from `lib/api-types`, and nothing else has to change.
 */
import type {} from "../../lib/api-types";

type Protocol = "imap" | "pop3";
export type ImportServer = { protocol: Protocol; host: string | null; port: number; label: string };
export type ImportProvider = {
  id: string;
  name: string;
  /** The recommended one first. */
  servers: ImportServer[];
  /** People enter the host themselves. */
  enter_server: boolean;
  sign_in: "password" | "app_password" | "microsoft";
  steps: string[];
  help_url: string | null;
  note: string | null;
  daily_bytes: number | null;
  available: boolean;
};

export type MailImportState = "checking" | "running" | "waiting_for_mx" | "finishing" | "ended" | "stopped";
export type MailImportCounts = Record<
  | "mailboxes" | "checking" | "ready" | "running" | "ended" | "stopped" | "problems"
  | "found_messages" | "found_bytes" | "copied_messages" | "copied_bytes" | "known_messages" | "held_messages" | "failed_messages",
  number
>;
export type MailImport = {
  id: string;
  customer: string;
  customer_name: string;
  domain: string;
  domain_name: string;
  provider: string;
  protocol: Protocol;
  host: string;
  port: number;
  microsoft_tenant?: string | null;
  recent_mail: "after_switch" | "now";
  include_junk: boolean;
  include_trash: boolean;
  pop3_read: boolean;
  state: MailImportState;
  created_at: string;
  started_at: string | null;
  switched_at: string | null;
  ends_at: string | null;
  ended_at: string | null;
  platform_stopped: boolean;
  counts: MailImportCounts;
};
export type MailImportMailbox = {
  id: string;
  mailbox: string;
  address: string;
  source_user: string;
  state: "checking" | "ready" | "running" | "ended" | "stopped";
  problem: string | null;
  certificate_names: string[];
  has_password: boolean;
  checked_at: string | null;
  found_messages: number | null;
  found_bytes: number | null;
  fits: boolean | null;
  copied_messages: number;
  copied_bytes: number;
  known_messages: number;
  held_messages: number;
  failed_messages: number;
  last_round_at: string | null;
  ended_at: string | null;
};
export type MailImportDetail = MailImport & { mailboxes: MailImportMailbox[] };
export type MailImportFailure = {
  id: string;
  mailbox: string;
  address: string;
  folder: string[];
  date: string | null;
  bytes: number;
  kind: "too_big" | "refused";
};
export type MailImportSwitch = {
  stopped: boolean;
  stopped_at: string | null;
  reason: string | null;
  worker_seen_at: string | null;
  worker_runs?: boolean;
};
export type MicrosoftTenant = { id: string; customer: string; tenant: string; consented_at: string };

type NewMailbox = { address: string; source_user?: string; password?: string };
type Mailboxes = { mailboxes?: NewMailbox[]; csv?: string };

/* The rest has the shape that openapi-typescript writes. */
type Answer<S extends number, T> = { responses: { [K in S]: { content: { "application/json": T } } } };
type Asked<Path, Query = never> = { parameters: { path: Path; query?: Query } };
type Simple<Query = never> = { parameters: { path?: never; query?: Query } };
type Sent<T> = { requestBody: { content: { "application/json": T } } };
type List<T> = { data: T[]; page: { next_cursor?: string | null } };
type Id = { id: string };
type Paged = { limit?: number; cursor?: string };

/** A path says of every method whether it has it. */
type Route<T> = T & { [M in Exclude<"get" | "post" | "put" | "patch" | "delete", keyof T>]?: never };

declare module "../../lib/api-types" {
  interface paths {
    "/api/v1/import-providers": Route<{ get: Simple & Answer<200, { data: ImportProvider[] }> }>;
    "/api/v1/imports": Route<{
      get: Simple<Paged & { state?: MailImportState; customer?: string; reseller?: string; domain?: string }> & Answer<200, List<MailImport>>;
      post: Simple & Sent<{
        domain: string;
        provider: string;
        server?: { protocol: Protocol; host: string; port: number };
        microsoft_tenant?: string;
        recent_mail?: "after_switch" | "now";
        include_junk?: boolean;
        include_trash?: boolean;
        pop3_read?: boolean;
      } & Mailboxes> & Answer<202, { data: MailImportDetail }>;
    }>;
    "/api/v1/imports/{id}": Route<{ get: Asked<Id> & Answer<200, { data: MailImportDetail }> }>;
    "/api/v1/imports/{id}/mailboxes": Route<{ post: Asked<Id> & Sent<Mailboxes> & Answer<202, { data: MailImportDetail }> }>;
    "/api/v1/imports/{id}/mailboxes/{mailbox}": Route<{
      patch: Asked<Id & { mailbox: string }> & Sent<{ source_user?: string; password?: string }> & Answer<202, { data: MailImportMailbox }>;
      delete: Asked<Id & { mailbox: string }> & Answer<200, { data: MailImportMailbox }>;
    }>;
    "/api/v1/imports/{id}/check": Route<{ post: Asked<Id> & Answer<202, { data: MailImport }> }>;
    "/api/v1/imports/{id}/start": Route<{ post: Asked<Id> & Sent<{ mailboxes?: "ready" | "all" }> & Answer<202, { data: MailImport }> }>;
    "/api/v1/imports/{id}/finish": Route<{ post: Asked<Id> & Answer<202, { data: MailImport }> }>;
    "/api/v1/imports/{id}/stop": Route<{ post: Asked<Id> & Answer<200, { data: MailImport }> }>;
    "/api/v1/imports/{id}/failures": Route<{ get: Asked<Id, Paged & { mailbox?: string }> & Answer<200, List<MailImportFailure>> }>;
    "/api/v1/microsoft-tenants": Route<{ get: Simple<{ customer?: string }> & Answer<200, { data: MicrosoftTenant[] }> }>;
    "/api/v1/microsoft-tenants/consent": Route<{ post: Simple & Sent<{ customer?: string }> & Answer<201, { data: { url: string; expires_at: string } }> }>;
    "/api/v1/microsoft-tenants/{id}": Route<{ delete: Asked<Id> & { responses: { 204: { content?: never } } } }>;
    "/api/v1/microsoft-tenants/{id}/commands": Route<{ get: Asked<Id, { import?: string }> & Answer<200, { data: { commands: string; note: string | null } }> }>;
    "/api/v1/mail-nodes/{id}/imports": Route<{ get: Asked<Id, Paged> & Answer<200, List<MailImport>> }>;
    "/api/v1/import-switch": Route<{
      get: Simple & Answer<200, { data: MailImportSwitch }>;
      put: Simple & Sent<{ stopped: boolean; reason?: string }> & Answer<200, { data: MailImportSwitch }>;
    }>;
  }
}
