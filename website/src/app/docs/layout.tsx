import Link from "next/link";
import { DocSearch, DocSearchButton } from "@/components/docs-search";
import { DOCS_SECTIONS } from "@/lib/docs-nav.mjs";

const sections = DOCS_SECTIONS;

export default function DocsLayout({
  children,
}: {
  children: React.ReactNode;
}) {
  return (
    <div className="flex min-h-screen bg-[#0a0a0a]">
      {/* Sidebar */}
      <aside className="hidden md:block w-[250px] shrink-0 border-r border-[#1a1a2e] bg-[#0a0a0a] sticky top-0 h-screen overflow-y-auto">
        <nav aria-label="Docs" className="p-6 pt-8">
          <Link
            href="/docs"
            className="text-[#00ff88] font-bold text-lg font-[family-name:var(--font-geist-sans)] mb-6 block"
          >
            Turbo Docs
          </Link>
          <DocSearchButton className="mb-8" />
          {sections.map((section) => (
            <div key={section.title} className="mb-6">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-400 mb-2 font-[family-name:var(--font-geist-sans)]">
                {section.title}
              </h3>
              <ul className="space-y-1">
                {section.links.map((link) => (
                  <li key={link.href + link.label}>
                    {"external" in link && link.external ? (
                      <a
                        href={link.href}
                        target="_blank"
                        rel="noopener noreferrer"
                        className="block px-3 py-1.5 text-sm text-gray-400 hover:text-[#00ff88] rounded-md transition-colors font-[family-name:var(--font-geist-sans)]"
                      >
                        {link.label}
                        <span className="ml-1 text-xs">&#8599;</span>
                      </a>
                    ) : (
                      <Link
                        href={link.href}
                        className="block px-3 py-1.5 text-sm text-gray-400 hover:text-[#00ff88] hover:bg-[#111118] rounded-md transition-colors font-[family-name:var(--font-geist-sans)]"
                      >
                        {link.label}
                      </Link>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </nav>
      </aside>

      {/* Mobile sidebar */}
      <div className="md:hidden w-full border-b border-[#1a1a2e] bg-[#0a0a0a]">
        <div className="px-4 pt-3">
          <DocSearchButton />
        </div>
        <nav aria-label="Docs (mobile)" className="overflow-x-auto">
          <div className="flex gap-4 px-4 py-3 min-w-max">
            {sections.flatMap((section) =>
              section.links
                .filter((link) => !("external" in link))
                .map((link) => (
                  <Link
                    key={link.href + link.label}
                    href={link.href}
                    className="text-sm text-gray-400 hover:text-[#00ff88] whitespace-nowrap font-[family-name:var(--font-geist-sans)]"
                  >
                    {link.label}
                  </Link>
                ))
            )}
          </div>
        </nav>
      </div>

      {/* Main content */}
      <div className="flex-1 min-w-0">
        <div
          data-docs-content
          className="max-w-3xl mx-auto px-6 md:px-12 py-12 md:py-16"
        >
          {children}
        </div>
      </div>

      <DocSearch />
    </div>
  );
}
