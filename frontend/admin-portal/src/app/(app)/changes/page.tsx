import type { Metadata } from "next";
import { Card, PageHeader } from "@resellermail/portal/components/ui";
import { changes } from "./changelog";

export const metadata: Metadata = { title: "What is new" };

/** Words in backticks look like code. */
const inline = (text: string) =>
  text.split("`").map((part, index) => (index % 2 ? <code key={index} className="font-mono text-sm">{part}</code> : part));

export default function Page() {
  return (
    <>
      <PageHeader title="What is new" hint="Changes in every version. The version you use is at the bottom of the page." />
      {changes(process.env.RESELLERMAIL_CHANGES ?? "").map(({ title, blocks }) => (
        <Card key={title} title={title}>
          <div className="max-w-prose space-y-3">
            {blocks.map((block, index) =>
              block.kind === "heading" ? (
                <h3 key={index} className="font-semibold">{inline(block.text)}</h3>
              ) : block.kind === "list" ? (
                <ul key={index} className="list-disc space-y-1 pl-5">
                  {block.items.map((item) => <li key={item}>{inline(item)}</li>)}
                </ul>
              ) : (
                <p key={index}>{inline(block.text)}</p>
              ),
            )}
          </div>
        </Card>
      ))}
    </>
  );
}
