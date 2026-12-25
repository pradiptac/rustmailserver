import type { Metadata } from "next";
import { BrandMark } from "../components/brand";
import { Footer } from "../components/footer";
import { Card, PageHeader } from "../components/ui";
import licences from "../lib/licences.json";

export const licencesMetadata: Metadata = { title: "Licences" };

const { mailServer, webmail, packages } = licences;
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

/** For everybody, signed in or not: people with a mailbox have no other way here. */
export function LicencesPage({ badge }: { badge?: string }) {
  return (
    <div className="flex min-h-dvh flex-col">
      <main className="mx-auto w-full max-w-4xl flex-1 space-y-6 px-4 py-8 sm:px-8">
        <BrandMark badge={badge} href="/" />
        <PageHeader title="Licences" hint="Free software that this service uses, and where to get its source." />
        <Card title="Mail server and webmail">
          <ul className="space-y-5">
            {PROGRAMS.map(({ name, role, version, licence, source, note }) => (
              <li key={name} className="space-y-1">
                <h3 className="font-semibold">{role}: {name} {version}</h3>
                <p>{licence}. {note}</p>
                <p>
                  <a href={source} target="_blank" rel="noopener" className="link break-words">
                    Source of {name} {version}
                  </a>
                </p>
              </li>
            ))}
          </ul>
        </Card>
        <Card title="Libraries of this portal">
          <ul className="space-y-2">
            {packages.map(({ name, versions, license, homepage, text }) => (
              <li key={name}>
                <details>
                  <summary className="cursor-pointer break-words">
                    <span className="font-medium">{name}</span> {versions.join(", ")} · {license}
                  </summary>
                  <div className="space-y-2 py-2 pl-4">
                    {homepage && <p className="text-sm break-all text-base-content/75">{homepage}</p>}
                    <pre className="rounded-box bg-base-200 p-3 text-xs break-words whitespace-pre-wrap">
                      {text || "The package has no text of its own. The licence with this name applies."}
                    </pre>
                  </div>
                </details>
              </li>
            ))}
          </ul>
        </Card>
      </main>
      <Footer />
    </div>
  );
}
