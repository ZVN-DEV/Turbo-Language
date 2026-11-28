// Docs search records (src/lib/docs-search/records.mjs, built-pages.mjs) and the docs page
// list they are checked against (src/lib/docs-nav.mjs).
// Run: cd website && npm test
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { docsPages, docsPathOf, docsSlugOf } from "../src/lib/docs-nav.mjs";
import { builtHtmlPages, routeOfBuiltHtml } from "../src/lib/docs-search/built-pages.mjs";
import { buildDocsRecords, extractPageRecords, MAX_BODY_CHARS, recordId } from "../src/lib/docs-search/records.mjs";

const PAGE = { slug: "cli", path: "/docs/cli", title: "CLI Reference", section: "Toolchain", order: 0 };

const html = (content, head = '<meta name="description" content="The  turbolang   CLI."/>') => `<!DOCTYPE html>
<html><head><title>CLI Reference — Turbo</title>${head}</head><body>
<header><nav>Docs Playground</nav></header>
<main><div class="flex"><aside><nav aria-label="Docs"><a href="/docs">Introduction</a></nav></aside>
<div class="flex-1"><div data-docs-content class="max-w-3xl">${content}</div></div></div></main>
<footer>Footer text</footer><script>self.__next_f.push([1,"payload"])</script></body></html>`;

test("one record for the page top and one per h2 or h3 with an id", () => {
  const records = extractPageRecords(
    html(`<article>
      <h1 class="text-4xl">CLI Reference</h1>
      <p>The Turbo CLI provides <code>everything</code>.</p>
      <h2 id="commands">Commands</h2>
      <table><tr><td>turbolang run</td><td>Compile and run</td></tr></table>
      <h2 id="turbolang-run">turbolang run</h2>
      <p>Compiles and runs.<br/>Best for development.</p>
      <pre><code>$ turbolang run hello.tb</code></pre>
      <h3 id="flags">Flags &amp; options</h3>
      <p>Use --verbose.</p>
      <h4>Deeper heading</h4>
      <p>More about flags.</p>
    </article>`),
    PAGE,
    10,
  );
  assert.deepEqual(
    records.map((r) => [r.id, r.anchor, r.title, r.order]),
    [
      ["cli", "", "CLI Reference", 10],
      ["cli__commands", "commands", "Commands", 11],
      ["cli__turbolang-run", "turbolang-run", "turbolang run", 12],
      ["cli__flags", "flags", "Flags & options", 13],
    ],
  );
  const [top, commands, run, flags] = records;
  assert.equal(top.description, "The turbolang CLI.");
  assert.equal(top.pageTitle, "CLI Reference");
  assert.equal(top.section, "Toolchain");
  assert.equal(top.body, "The Turbo CLI provides everything.");
  assert.equal(commands.description, "", "only the page top carries the description");
  assert.equal(commands.body, "turbolang run Compile and run");
  assert.equal(run.body, "Compiles and runs. Best for development.");
  assert.equal(run.code, "$ turbolang run hello.tb");
  assert.deepEqual(flags.headings, ["Deeper heading"]);
  assert.equal(flags.body, "Use --verbose. More about flags.");
  for (const r of records) {
    assert.ok(!r.body.includes("Footer") && !r.body.includes("Introduction") && !r.body.includes("payload"), r.id);
  }
});

test("chrome inside the content is skipped: buttons, hidden and sr-only text, svg", () => {
  const [top] = extractPageRecords(
    html(`<h1>CLI</h1><p>Shown <span class="sr-only">hidden</span><span aria-hidden="true">icon</span></p>
      <button>Copy</button><svg><text>svg text</text></svg><div data-docs-search-skip>skipped</div>`),
    PAGE,
  );
  assert.equal(top.body, "Shown");
});

test("a heading with no id is listed, not a record of its own", () => {
  const records = extractPageRecords(html(`<h1>CLI</h1><h2>No id</h2><p>Text</p>`), PAGE);
  assert.equal(records.length, 1);
  assert.deepEqual(records[0].headings, ["No id"]);
  assert.equal(records[0].body, "Text");
});

test("a page with no docs content or no h1 throws, so the sync stops", () => {
  assert.throws(() => extractPageRecords("<html><body><h1>x</h1></body></html>", PAGE), /no \[data-docs-content\]/);
  assert.throws(() => extractPageRecords(html("<p>no title</p>"), PAGE), /no h1/);
});

test("long text is clipped at the cap", () => {
  const [top] = extractPageRecords(html(`<h1>CLI</h1><p>${"word ".repeat(MAX_BODY_CHARS)}</p>`), PAGE);
  assert.ok(top.body.length <= MAX_BODY_CHARS);
});

test("record ids keep to the engine's characters, and duplicates keep the first", () => {
  assert.equal(recordId("cli", ""), "cli");
  assert.equal(recordId("cli", "a.b c"), "cli__a_b_c");
  const pages = [PAGE, { ...PAGE, order: 1 }];
  const records = buildDocsRecords(pages, () => html(`<h1>CLI</h1><h2 id="x">X</h2><p>t</p>`));
  assert.deepEqual(records.map((r) => r.id), ["cli", "cli__x"]);
});

test("the docs page list is the sidebar's links into /docs that name no anchor", () => {
  const pages = docsPages();
  assert.equal(pages.length, 15);
  assert.deepEqual(pages[0], { slug: "index", path: "/docs", title: "Introduction", section: "Getting Started", order: 0 });
  assert.ok(pages.every((p, i) => p.order === i && docsPathOf(p.slug) === p.path && docsSlugOf(p.path) === p.slug));
  assert.equal(new Set(pages.map((p) => p.slug)).size, pages.length);
  // Every docs page in the app has a sidebar link, so none is left out of search.
  const dir = path.join(process.cwd(), "src", "app", "docs");
  const routes = readdirSync(dir, { withFileTypes: true })
    .filter((e) => e.isDirectory())
    .map((e) => e.name)
    .sort();
  assert.deepEqual(
    pages
      .map((p) => p.slug)
      .filter((s) => s !== "index")
      .sort(),
    routes,
  );
});

test("built pages are found in both build layouts, the newer file winning", () => {
  assert.equal(routeOfBuiltHtml("app/docs/cli.html"), "/docs/cli");
  assert.equal(routeOfBuiltHtml("app/docs.html"), "/docs");
  assert.equal(routeOfBuiltHtml("route-cache/APP_PAGE/abc123/$/docs/cli.html"), "/docs/cli");
  assert.equal(routeOfBuiltHtml("app/docs/cli.rsc"), null);
  assert.equal(routeOfBuiltHtml("chunks/x.html"), null);

  const dir = mkdtempSync(path.join(tmpdir(), "docs-search-built-"));
  try {
    mkdirSync(path.join(dir, "app", "docs"), { recursive: true });
    mkdirSync(path.join(dir, "route-cache", "APP_PAGE", "h", "$", "docs"), { recursive: true });
    const plain = path.join(dir, "app", "docs", "cli.html");
    const cached = path.join(dir, "route-cache", "APP_PAGE", "h", "$", "docs", "cli.html");
    writeFileSync(plain, "old");
    writeFileSync(cached, "new");
    writeFileSync(path.join(dir, "app", "docs.html"), "index");
    utimesSync(plain, new Date(1_000_000), new Date(1_000_000));
    const pages = builtHtmlPages(dir);
    assert.equal(pages.get("/docs/cli"), cached);
    assert.equal(pages.get("/docs"), path.join(dir, "app", "docs.html"));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
