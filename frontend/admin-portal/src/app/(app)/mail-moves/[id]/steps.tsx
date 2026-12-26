import type { Data } from "@resellermail/portal/lib/api";
import { dateTime, number } from "@resellermail/portal/lib/format";
import { Progress } from "@resellermail/portal/ui/progress";
import { Check } from "lucide-react";

type Move = Data<"/api/v1/mail-moves/{id}">;

/** First and last step that each status is at, counted from 0. */
const AT = { planned: [0, 0], copying: [1, 1], closing: [3, 3], redirecting: [4, 5], opened: [7, 7], finished: [8, 8], cancelled: [0, 0] } as const;

function Copied({ move }: { move: Move }) {
  const { messages_found: found, messages_copied: copied } = move;
  if (found === 0) return null;
  return (
    <div className="space-y-1.5 pt-1">
      <Progress value={copied} max={found} aria-label="Messages copied" />
      <p className="tabular-nums">{number(copied)} of {number(found)} messages are copied.</p>
    </div>
  );
}

/** The way of a domain to its new server. */
export function Steps({ move }: { move: Move }) {
  const { source, target } = move;
  // The API knows which of the two it is.
  const exact = move.step && { redirect: 4, compare: 5 }[move.step];
  const [first, last] = exact ? [exact, exact] : AT[move.status];
  const steps = [
    {
      title: `Prepare ${target.name}`,
      text: `The domain is set up there, switched off, with the same passwords and signing keys. This begins two days before the domain is closed.`,
    },
    { title: "Copy the mail", text: "Everything is copied while people go on working, and then again what changed.", progress: true },
    { title: "Close the domain", text: `On ${dateTime(move.closed_at ?? move.close_at)}, or up to half an hour later. Nobody can sign in or send. Mail that arrives is kept.` },
    { title: "Copy the rest", text: "The last new mail, filters, signatures, calendars, contacts and files.", progress: true },
    { title: "Redirect new mail", text: `${target.name} takes the mail for the domain, and ${source.name} passes on what still arrives there. From here on the move cannot be cancelled.` },
    { title: "Compare", text: "Every message, folder and mark on both servers. The domain only opens if all of them agree." },
    { title: `Open on ${target.name}`, text: "Everybody can sign in again with the same password." },
    {
      title: "Delete the old copy",
      text: move.clean_at ? `It stays on ${source.name}, closed, until ${dateTime(move.clean_at)}.` : `It stays on ${source.name}, closed, for seven days.`,
    },
  ];
  return (
    <ol className="text-sm">
      {steps.map(({ title, text, progress }, index) => {
        const done = index < first;
        // Nothing has begun before the first copy.
        const now = !done && index <= last && move.status !== "planned";
        return (
          <li key={title} className="group flex gap-4" aria-current={now ? "step" : undefined}>
            <span className="flex flex-col items-center">
              <span
                className={`grid size-7 shrink-0 place-items-center rounded-full text-xs font-medium ${
                  done ? "bg-success/15 text-success-foreground" : now ? "bg-primary text-primary-foreground" : "bg-secondary text-secondary-foreground"
                }`}
              >
                {done ? <Check className="size-3.5" role="img" aria-label="Done" /> : index + 1}
              </span>
              <span className={`w-px flex-1 group-last:hidden ${done ? "bg-success/30" : "bg-border"}`} aria-hidden />
            </span>
            <div className="min-w-0 flex-1 space-y-1 pt-1 pb-5 group-last:pb-0">
              <p className="font-medium">{title}{now && <span className="font-normal"> ({move.status === "opened" ? "waiting" : "now"})</span>}</p>
              {!done && <p className="text-muted-foreground">{text}</p>}
              {now && progress && <Copied move={move} />}
            </div>
          </li>
        );
      })}
    </ol>
  );
}
