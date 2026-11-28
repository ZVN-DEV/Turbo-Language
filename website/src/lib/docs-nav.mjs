/**
 * The docs sidebar (src/app/docs/layout.tsx), and with it the list of docs
 * pages. Docs search (src/lib/docs-search) reads the same list: which pages
 * the build must have rendered, each page's section, and what the title
 * filter finds when Headband does not answer.
 *
 * Plain JavaScript, so the build step and the tests load it with plain Node.
 * A new docs page goes here, or it has no sidebar link and no search records.
 */

export const DOCS_SECTIONS = [
  {
    title: "Getting Started",
    links: [
      { href: "/docs", label: "Introduction" },
      { href: "/docs/installation", label: "Installation" },
      { href: "/docs/hello-world", label: "Hello World" },
    ],
  },
  {
    title: "Language Guide",
    links: [
      { href: "/docs/variables-types", label: "Variables & Types" },
      { href: "/docs/functions", label: "Functions" },
      { href: "/docs/control-flow", label: "Control Flow" },
      { href: "/docs/structs-enums", label: "Structs & Enums" },
      { href: "/docs/traits-generics", label: "Traits & Generics" },
      { href: "/docs/control-flow#pattern-matching", label: "Pattern Matching" },
      { href: "/docs/functions#closures", label: "Closures" },
      { href: "/docs/async", label: "Async & Concurrency" },
      { href: "/docs/structs-enums#error-handling", label: "Error Handling" },
      { href: "/docs/variables-types#collections", label: "Collections" },
      { href: "/docs/agents", label: "Agents" },
    ],
  },
  {
    title: "Toolchain",
    links: [
      { href: "/docs/cli", label: "CLI Reference" },
      { href: "/docs/packages", label: "Packages" },
      { href: "/docs/testing", label: "Testing" },
      { href: "/docs/cli#formatting", label: "Formatting" },
      { href: "/docs/cli#repl", label: "REPL" },
      { href: "/docs/cli#lsp", label: "LSP" },
    ],
  },
  {
    title: "Reference",
    links: [
      { href: "/docs/error-codes", label: "Error Codes" },
      { href: "/docs/cli#builtins", label: "Built-in Functions" },
      { href: "/docs/examples", label: "Examples" },
    ],
  },
  {
    title: "Community",
    links: [
      {
        href: "https://github.com/ZVN-DEV/Turbo-Language",
        label: "GitHub",
        external: true,
      },
    ],
  },
];

/**
 * @typedef {{ slug: string, path: string, title: string, section: string, order: number }} DocsPage
 * `slug` is "index" for /docs itself and the last path segment otherwise.
 * `order` is the page's place in sidebar order.
 */

/** @param {string} path a docs page's path, "/docs" or "/docs/<slug>" */
export function docsSlugOf(path) {
  return path === "/docs" ? "index" : path.slice("/docs/".length);
}

/** @param {string} slug */
export function docsPathOf(slug) {
  return slug === "index" ? "/docs" : `/docs/${slug}`;
}

/**
 * Every docs page, in sidebar order: the sidebar's links into /docs that
 * name no anchor.
 *
 * @returns {DocsPage[]}
 */
export function docsPages() {
  /** @type {DocsPage[]} */
  const pages = [];
  for (const section of DOCS_SECTIONS) {
    for (const link of section.links) {
      if ("external" in link || link.href.includes("#")) continue;
      if (link.href !== "/docs" && !link.href.startsWith("/docs/")) continue;
      pages.push({
        slug: docsSlugOf(link.href),
        path: link.href,
        title: link.label,
        section: section.title,
        order: pages.length,
      });
    }
  }
  return pages;
}
