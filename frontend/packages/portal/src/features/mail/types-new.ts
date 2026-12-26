/*
 * Shared mailboxes, lists, second domains and catch-all, until `api-types.ts` has them.
 *
 * To replace: run `scripts/api-types.sh`, delete this file, import the same names from
 * `lib/api-types`, and remove `sent<…>(…)` around bodies and queries. New fields of old
 * types are optional only here.
 */
import type {
  CreateMailbox as OldCreateMailbox, CreatePlan as OldCreatePlan, Domain as OldDomain, DomainDetail as OldDomainDetail,
  Forwarder as OldForwarder, Mailbox as OldMailbox, MailboxStatus, Usage as OldUsage,
} from "../../lib/api-types";

export type MailboxKind = "person" | "shared";
export type Mailbox = OldMailbox & { kind?: MailboxKind; members?: number | null };
export type CreateMailbox = Omit<OldCreateMailbox, "allowed" | "password"> & {
  kind?: MailboxKind;
  password?: string;
  members?: string[];
  allowed?: Partial<OldMailbox["allowed"]>;
};
export type Forwarder = OldForwarder & { kind?: "forwarder" | "list" };

export type GroupMember = {
  id: string;
  address: string;
  display_name?: string | null;
  status: MailboxStatus;
  /** Not while it is suspended or deleted. */
  active: boolean;
};
export type SharedMailboxMembers = { members: GroupMember[]; most: number };
export type ListMembers = SharedMailboxMembers & { everyone: boolean };
type Named = { id: string; address: string };
/** What ends for a mailbox when it is deleted. */
export type Memberships = { shared: Named[]; lists: Named[]; catch_all?: string | null };

export type List = {
  id: string;
  customer: string;
  customer_name: string;
  domain: string;
  address: string;
  /** Every mailbox of the domain gets the mail, also later ones. */
  everyone: boolean;
  internal_only: boolean;
  /** Addresses outside. */
  destinations: string[];
  members: number;
  status: "active" | "deleting";
  pending: boolean;
  moving: boolean;
  customer_sending_blocked_at?: string | null;
  created_at: string;
  last_error?: string | null;
};
type CreateList = { address: string; everyone?: boolean; internal_only?: boolean | null; members?: string[]; destinations?: string[] };
type ChangeList = { everyone?: boolean; internal_only?: boolean; members?: string[]; destinations?: string[] };

export type Domain = OldDomain & {
  /** Set for a second name of that domain. */
  main_domain?: { id: string; name: string } | null;
  mail_arrives?: "here" | "elsewhere" | "split" | null;
  catch_all?: { mailbox: string; address: string; works: boolean } | null;
};
export type DomainDetail = OldDomainDetail & Domain & { second_domains?: { id: string; name: string }[] };

export type WithShared = { shared_mailboxes?: number };
export type CreatePlan = OldCreatePlan & WithShared;
export type Usage = OldUsage & { shared_mailboxes?: number; shared_mailboxes_included?: number };

/** A body or query with fields that the types of the API do not know yet. */
export const sent = <T>(value: T) => value as never;

type Methods = "get" | "put" | "post" | "patch" | "delete";
/** All methods are there, as in the generated types. */
type Path<T> = T & { [M in Exclude<Methods, keyof T>]?: never };
type Answer<T> = { content: { "application/json": T } };
type Of<T> = { parameters: { path: { id: string } }; responses: { 200: Answer<{ data: T }> } };
type Body<B> = { requestBody: { content: { "application/json": B } } };
type Members = { members: string[] };

declare module "../../lib/api-types" {
  interface paths {
    "/api/v1/mailboxes/{id}/members": Path<{ get: Of<SharedMailboxMembers>; put: Of<SharedMailboxMembers> & Body<Members> }>;
    "/api/v1/mailboxes/{id}/memberships": Path<{ get: Of<Memberships> }>;
    "/api/v1/lists": Path<{
      get: {
        parameters: { query?: { limit?: number; cursor?: string; customer?: string; reseller?: string; domain?: string; search?: string } };
        responses: { 200: Answer<{ data: List[]; page: { next_cursor?: string | null } }> };
      };
      post: Body<CreateList> & {
        parameters: { query?: never; path?: never }; responses: { 202: Answer<{ data: List }> } };
    }>;
    "/api/v1/lists/{id}": Path<{ get: Of<List>; patch: Of<List> & Body<ChangeList>; delete: Of<undefined> }>;
    "/api/v1/lists/{id}/members": Path<{ get: Of<ListMembers>; put: Of<ListMembers> & Body<Members> }>;
    "/api/v1/domains/{id}/main": Path<{ put: Of<DomainDetail> & Body<{ main: string }>; delete: Of<DomainDetail> }>;
    "/api/v1/domains/{id}/catch-all": Path<{ put: Of<DomainDetail> & Body<{ mailbox: string }>; delete: Of<DomainDetail> }>;
  }
}
