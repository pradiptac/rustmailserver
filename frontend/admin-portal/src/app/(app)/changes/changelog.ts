type Block = { kind: "text" | "heading"; text: string } | { kind: "list"; items: string[] };
export type Version = { title: string; blocks: Block[] };

/** The versions in CHANGELOG.md. What stands before the first one is for developers. */
export function changes(markdown: string): Version[] {
  return markdown
    .split(/^## /m)
    .slice(1)
    .map((part) => {
      const [title = "", ...lines] = part.split("\n");
      const blocks: Block[] = [];
      let open = false;
      for (const line of lines) {
        const last = blocks.at(-1);
        const item = /^[-*] (.*)/.exec(line)?.[1];
        // A line that is bold as a whole is a heading too.
        const heading = /^(?:### |\*\*(?=[^*]+\*\*$))([^*]+)/.exec(line)?.[1];
        const text = line.trim();
        if (heading) blocks.push({ kind: "heading", text: heading });
        else if (item) {
          if (last?.kind === "list") last.items.push(item);
          else blocks.push({ kind: "list", items: [item] });
        } else if (text && open && last?.kind === "list") last.items.push(`${last.items.pop()} ${text}`);
        else if (text && open && last?.kind === "text") last.text += ` ${text}`;
        else if (text) blocks.push({ kind: "text", text });
        // A line that follows belongs to the same block, one after an empty line does not.
        open = text !== "" && !heading;
      }
      return { title: title.trim(), blocks };
    });
}
