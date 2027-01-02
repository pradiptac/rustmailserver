import { ChevronDown } from "lucide-react";
import type { Metadata } from "next";
import { BrandMark } from "../components/brand";
import { Footer } from "../components/footer";
import { Card, PageHeader } from "../components/ui";
import licences from "../lib/licences.json";

export const licencesMetadata: Metadata = { title: "Licences" };

const { mailServer, webmail, addon, copied, packages } = licences;
const AGPL = "GNU Affero General Public License, version 3";
/** Whoever uses them over a network has the right to exactly this source. */
const PROGRAMS = [
  {
    name: "Stalwart", role: "Mail server", version: mailServer.version, licence: AGPL,
    source: `https://github.com/stalwartlabs/stalwart/tree/${mailServer.commit}`,
    note: `Unchanged, commit ${mailServer.commit.slice(0, 12)}, built without its enterprise part.`,
  },
  {
    name: "Bulwark", role: "Webmail", version: webmail.version, licence: AGPL,
    source: `https://github.com/bulwarkmail/webmail/tree/${webmail.version}`,
    note: "Unchanged, as its project publishes it.",
  },
];

function Text({ name, about, homepage, children }: { name: string; about: string; homepage: string; children: string }) {
  return (
    <li>
      <details className="group slides">
        <summary className="flex list-none items-start gap-3 px-5 py-3 text-sm hover:bg-muted/50 focus-visible:-outline-offset-2">
          <ChevronDown className="mt-0.5 size-4 shrink-0 text-muted-foreground transition-transform group-open:rotate-180" aria-hidden />
          <span className="min-w-0 break-words"><span className="font-medium">{name}</span> <span className="text-muted-foreground">{about}</span></span>
        </summary>
        <div className="space-y-2 pr-5 pb-4 pl-12">
          {homepage && <p className="text-sm break-all text-muted-foreground">{homepage}</p>}
          <pre className="rounded-lg bg-muted p-3 text-xs break-words whitespace-pre-wrap">{children}</pre>
        </div>
      </details>
    </li>
  );
}

/** For everybody, signed in or not: people with a mailbox have no other way here. */
export function LicencesPage({ badge }: { badge?: string }) {
  return (
    <div className="flex min-h-dvh flex-col">
      <main className="mx-auto w-full max-w-4xl flex-1 space-y-6 px-4 py-8 sm:px-8">
        <BrandMark badge={badge} href="/" />
        <PageHeader title="Licences" hint="Free software that this service uses, and where to get its source." />
        <Card title="Mail server and webmail">
          <ul className="space-y-5 text-sm">
            {PROGRAMS.map(({ name, role, version, licence, source, note }) => (
              <li key={name} className="space-y-1">
                <h3 className="font-medium">{role}: {name} {version}</h3>
                <p className="text-muted-foreground">{licence}. {note}</p>
                <p>
                  <a href={source} target="_blank" rel="noopener" className="link break-words">
                    Source of {name} {version}
                  </a>
                </p>
              </li>
            ))}
          </ul>
        </Card>
        <Card flush title="Our add-on for the webmail" hint="It shows the notice about false names. This is its whole source.">
          <ul className="divide-y">
            <Text name="resellermail-warning" about={`Altis Infonet Private Limited · ${AGPL}`} homepage="">{addon}</Text>
          </ul>
        </Card>
        <Card flush title="Design of this portal" hint="The font, and parts whose source we changed for our pages.">
          <ul className="divide-y">
            {copied.map(({ name, role, license, homepage, text }) => (
              <Text key={name} name={name} about={`${role} · ${license}`} homepage={homepage}>{text}</Text>
            ))}
          </ul>
        </Card>
        <Card flush title="Libraries of this portal">
          <ul className="divide-y">
            {packages.map(({ name, versions, license, homepage, text }) => (
              <Text key={name} name={name} about={`${versions.join(", ")} · ${license}`} homepage={homepage}>
                {text || "The package has no text of its own. The licence with this name applies."}
              </Text>
            ))}
          </ul>
        </Card>
      </main>
      <Footer />
    </div>
  );
}
