"use client";

import type { paths } from "./api-types";
import { answerOf } from "./session";

/*
 * Calls with the types of the API's own description: a wrong path, parameter or
 * field does not compile. After a change in the API: `scripts/api-types.sh`.
 */

type Method = "get" | "post" | "put" | "patch" | "delete";
type Operation<P extends keyof paths, M extends Method> = NonNullable<paths[P][M]>;
export type PathOf<M extends Method> = {
  [P in keyof paths]: paths[P][M] extends object ? P : never;
}[keyof paths];

type Json<T> = T extends { content: { "application/json": infer Body } } ? Body : never;
type Responses<O> = O extends { responses: infer R } ? R : never;
/** Body of the successful answer. */
export type Result<P extends keyof paths, M extends Method = "get"> = Json<
  Responses<Operation<P, M>>[keyof Responses<Operation<P, M>> & (200 | 201 | 202)]
>;
/** What is in `data` of the successful answer. */
export type Data<P extends keyof paths, M extends Method = "get"> =
  Result<P, M> extends { data: infer D } ? D : undefined;
/** One row of a list. Some lists say more than their rows, which are then in `entries`. */
export type Row<P extends keyof paths> =
  Data<P> extends (infer R)[] ? R : Data<P> extends { entries: (infer R)[] } ? R : never;

type Parameters<O> = O extends { parameters: infer A } ? A : never;
export type Query<P extends keyof paths, M extends Method = "get"> = NonNullable<
  Parameters<Operation<P, M>> extends { query?: infer Q } ? Q : never
>;
type InPath<O> = Parameters<O> extends { path: infer A extends object } ? { path: A } : { path?: never };
type InBody<O> = O extends { requestBody: { content: { "application/json": infer B } } }
  ? { body: B }
  : O extends { requestBody?: { content: { "application/json": infer B } } }
    ? { body?: B }
    : { body?: Blob };
type InQuery<O> = Parameters<O> extends { query: infer Q }
  ? { query: Q }
  : Parameters<O> extends { query?: infer Q }
    ? { query?: Q }
    : { query?: never };
export type Options<P extends keyof paths, M extends Method> = InPath<Operation<P, M>> &
  InBody<Operation<P, M>> &
  InQuery<Operation<P, M>> & {
    /** For orders and money: the same key never does it twice. See `useAttempt`. */
    idempotencyKey?: string;
    signal?: AbortSignal;
  };
/** Options may be left out where nothing in them is mandatory. */
type Rest<T> = object extends T ? [options?: T] : [options: T];

/** Path with its parameters and the query. Empty values are left out. */
export function address(
  path: string,
  options: { path?: object; query?: object } = {},
): string {
  const values = new Map(Object.entries(options.path ?? {}));
  const filled = path.replace(/\{(\w+)\}/g, (_, name: string) => {
    const value = values.get(name) as unknown;
    if (value === undefined || value === "") throw new Error(`${path} needs ${name}`);
    return encodeURIComponent(String(value));
  });
  const query = new URLSearchParams();
  for (const [name, value] of Object.entries(options.query ?? {})) {
    if (value !== undefined && value !== null && value !== "") query.set(name, String(value));
  }
  return query.size > 0 ? `${filled}?${query}` : filled;
}

/** Calls the API and gives the whole answer, for lists with `page`. */
export async function request<M extends Method, P extends PathOf<M>>(
  method: M,
  path: P,
  ...[options]: Rest<Options<P, M>>
): Promise<Result<P, M>> {
  const { body, idempotencyKey, signal, ...where } = (options ?? {}) as {
    path?: object;
    query?: object;
    body?: unknown;
    idempotencyKey?: string;
    signal?: AbortSignal;
  };
  const headers = idempotencyKey ? { "Idempotency-Key": idempotencyKey } : undefined;
  const answer = await answerOf(method.toUpperCase(), address(path, where), body, {
    headers,
    signal,
  });
  return answer as Result<P, M>;
}

/** Like `request`, but only what is in `data`. */
export async function api<M extends Method, P extends PathOf<M>>(
  method: M,
  path: P,
  ...rest: Rest<Options<P, M>>
): Promise<Data<P, M>> {
  const answer = (await request(method, path, ...rest)) as { data?: unknown };
  return answer.data as Data<P, M>;
}
