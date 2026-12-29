import type { Confirm } from "./api-types.ts";
import { ApiFailure, CANCELLED, codeOf } from "./failure.ts";

export type { Confirm } from "./api-types.ts";

/*
 * Some changes would open doors for a thief at an open computer. For these the API asks for the
 * own password once more, and then remembers it for ten minutes. So every request goes out as it
 * is, and only if the API says so, a window asks and the same request goes out again.
 */

export type Question = {
  /** What is missing, with a sentence for each field. */
  fields: Record<string, string>;
  /** Sends the request again. Throws what belongs into the window. */
  answer: (confirm: Confirm) => Promise<void>;
  cancel: () => void;
};
type Asked = Question & { place: string; over: Promise<unknown> };

let asked: Asked | null = null;
/** Where a window can appear: the page, and each open window, which would cover one of the page. */
let places: string[] = [];
const listeners = new Set<() => void>();
function put(next: Asked | null) {
  asked = next;
  for (const listener of listeners) listener();
}

export function onQuestion(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
export const currentQuestion = (place: string): Question | null => (asked?.place === place ? asked : null);
export function takePlace(place: string) {
  places = [...places, place];
}
export function leavePlace(place: string) {
  places = places.filter((one) => one !== place);
  if (asked?.place === place) asked.cancel();
}

/** The window can stay for these: nothing was changed, and another try may work. */
const STAYS = ["CONFIRMATION_NEEDED", "RATE_LIMITED", "OFFLINE"];

/** `send` gets the password only if the API wants it. */
export async function confirmed<T>(send: (confirm?: Confirm) => Promise<T>): Promise<T> {
  for (;;) {
    try {
      return await send();
    } catch (error) {
      const place = places.at(-1);
      if (codeOf(error) !== "CONFIRMATION_NEEDED" || !(error instanceof ApiFailure) || !place) throw error;
      if (!asked) return ask(send, error.fields, place);
      // One window at a time. Its answer may be enough for this one as well.
      await asked.over;
    }
  }
}

function ask<T>(send: (confirm: Confirm) => Promise<T>, fields: Record<string, string>, place: string): Promise<T> {
  let question: Omit<Asked, "over"> | undefined;
  const promise = new Promise<T>((resolve, reject) => {
    question = {
      place,
      fields,
      async answer(confirm) {
        try {
          const result = await send(confirm);
          put(null);
          resolve(result);
        } catch (error) {
          if (STAYS.includes(codeOf(error))) throw error;
          put(null);
          reject(error as Error);
        }
      },
      cancel() {
        put(null);
        reject(new ApiFailure(0, CANCELLED, "Nothing was changed."));
      },
    };
  });
  if (question) put({ ...question, over: promise.catch(() => undefined) });
  return promise;
}
