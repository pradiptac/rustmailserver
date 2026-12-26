import { Check } from "lucide-react";
import Link from "next/link";
import { buttonLook } from "../ui/button";
import { Card } from "./ui";

export type Step = {
  title: string;
  done: boolean;
  text: string;
  /** Where to do it. Without one, only the text is shown. */
  link?: { href: string; label: string; external?: boolean };
};

/** The way of somebody new to the first result. Whoever shows it takes it away at the end. */
export function FirstSteps({ steps, anyOrder }: {
  steps: Step[];
  /** The steps do not build on each other, so each open one has its link. */
  anyOrder?: boolean;
}) {
  const current = steps.findIndex((step) => !step.done);
  return (
    <Card title="First steps">
      <ol className="space-y-5">
        {steps.map(({ title, done, text, link }, index) => (
          <li key={title} className="flex gap-4" aria-current={index === current ? "step" : undefined}>
            <span
              className={`flex size-8 shrink-0 items-center justify-center rounded-full text-sm font-medium ${
                done ? "bg-success/15 text-success-foreground" : index === current ? "bg-primary text-primary-foreground" : "bg-secondary text-secondary-foreground"
              }`}
            >
              {done ? <Check className="size-4" role="img" aria-label="Done" /> : index + 1}
            </span>
            <div className="min-w-0 space-y-2 self-center">
              <p className="font-medium">{title}</p>
              {!done && <p className="text-sm text-muted-foreground">{text}</p>}
              {link && !done && (index === current || anyOrder) && (
                <Go link={link} look={buttonLook({ size: "sm", variant: index === current ? "default" : "outline" })} />
              )}
            </div>
          </li>
        ))}
      </ol>
    </Card>
  );
}

function Go({ link: { href, label, external }, look }: { link: NonNullable<Step["link"]>; look: string }) {
  if (!external) return <Link href={href} className={look}>{label}</Link>;
  return (
    <a href={href} target="_blank" rel="noopener" className={look}>
      {label}
      <span className="sr-only">(opens in a new tab)</span>
    </a>
  );
}
