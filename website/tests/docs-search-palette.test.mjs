// Docs search dialog answers (src/lib/docs-search/palette.ts): Headband first, the title filter
// on any failure. Node strips the file's types (Node 22.18 or newer).
// Run: cd website && npm test
import assert from "node:assert/strict";
import { createServer } from "node:http";
import test from "node:test";
import { headband, MIN_SEARCH_TIMEOUT_MS } from "@headband/react";
import {
  docsSearchEntries,
  headbandResults,
  parseHighlighted,
  resultHref,
  searchDocs,
  titleResults,
} from "../src/lib/docs-search/palette.ts";

const ENTRIES = docsSearchEntries();
const HL = (s) => s.replaceAll("[", "").replaceAll("]", "");

test("the title filter's entries are the sidebar: pages and the headings it links to", () => {
  const closures = ENTRIES.find((e) => e.anchor === "closures");
  assert.deepEqual(closures, { page: "functions", anchor: "closures", title: "Closures", pageTitle: "Functions", section: "Language Guide" });
  assert.equal(ENTRIES.filter((e) => !e.anchor).length, 15);
  assert.ok(!ENTRIES.some((e) => e.title === "GitHub"), "external links are not docs");
});

test("an empty query lists the pages alone", () => {
  const results = titleResults(ENTRIES, "  ");
  assert.equal(results.length, 15);
  assert.ok(results.every((r) => r.anchor === ""));
});

test("the title filter matches titles and page titles, inside words", () => {
  assert.deepEqual(
    titleResults(ENTRIES, "CLOSURE").map((r) => [r.key, r.subtitle]),
    [["functions#closures", "Functions"]],
  );
  // A page title match brings the page's sidebar headings too.
  assert.deepEqual(
    titleResults(ENTRIES, "cli ref").map((r) => r.key),
    ["cli", "cli#formatting", "cli#repl", "cli#lsp", "cli#builtins"],
  );
  assert.deepEqual(titleResults(ENTRIES, "zzqxvw"), []);
});

test("result links", () => {
  assert.equal(resultHref({ page: "index", anchor: "" }), "/docs");
  assert.equal(resultHref({ page: "index", anchor: "what-is-turbo" }), "/docs#what-is-turbo");
  assert.equal(resultHref({ page: "cli", anchor: "" }), "/docs/cli");
  assert.equal(resultHref({ page: "cli", anchor: "turbolang-run" }), "/docs/cli#turbolang-run");
});

test("highlight markers become parts; an unpaired one is dropped", () => {
  assert.deepEqual(parseHighlighted(HL("a [b] c")), [
    { text: "a ", hit: false },
    { text: "b", hit: true },
    { text: " c", hit: false },
  ]);
  assert.deepEqual(parseHighlighted(HL("x]y")), [
    { text: "x", hit: false },
    { text: "y", hit: false },
  ]);
  assert.deepEqual(parseHighlighted(""), []);
});

test("Headband hits link only to known docs pages and heading-shaped anchors", () => {
  const results = headbandResults(ENTRIES, [
    {
      id: "cli__turbolang-run",
      page: "cli",
      anchor: "turbolang-run",
      title: "turbolang run",
      _formatted: { title: HL("turbolang [run]"), body: HL("compiles and [runs]") },
    },
    { id: "evil", page: "../../evil", anchor: "", title: "Evil" },
    { id: "cli__x", page: "cli", anchor: "x\" onclick=", title: "Bad anchor" },
    { id: "cli__javascript", page: "cli", anchor: "javascript:alert(1)", title: "Bad anchor" },
    { id: "cli__notitle", page: "cli", anchor: "no-title", title: "" },
    { id: "cli__turbolang-run", page: "cli", anchor: "turbolang-run", title: "dupe" },
    { id: "index", page: "index", anchor: "", title: "", _formatted: { title: "Not the title", body: "no hit" } },
  ]);
  assert.deepEqual(results.map((r) => r.key), ["cli#turbolang-run", "index"]);
  const [run, intro] = results;
  assert.equal(run.title, "turbolang run");
  assert.equal(run.subtitle, "CLI Reference");
  assert.equal(run.docId, "cli__turbolang-run");
  assert.deepEqual(run.titleParts?.filter((p) => p.hit).map((p) => p.text), ["run"]);
  assert.deepEqual(run.snippet?.filter((p) => p.hit).map((p) => p.text), ["runs"]);
  assert.equal(intro.title, "Introduction", "a page top with no title takes the sidebar's");
  assert.equal(intro.subtitle, "Getting Started");
  assert.equal(intro.titleParts, undefined, "a highlight that is not the title is not shown");
  assert.equal(intro.snippet, undefined, "a body with no marked word is not a snippet");
  assert.equal(resultHref(intro), "/docs");
});

const okClient = (hits, extra = {}) => ({ search: async () => ({ hits, ...extra }) });

test("Headband's answer when it has usable hits", async () => {
  const a = await searchDocs({
    query: "channels",
    entries: ENTRIES,
    client: okClient([{ id: "async__channels", page: "async", anchor: "channels", title: "Channels" }], { queryId: "q_1" }),
  });
  assert.equal(a.source, "headband");
  assert.equal(a.queryId, "q_1");
  assert.deepEqual(a.results.map((r) => r.key), ["async#channels"]);
});

test("the search sends the docs index, a limit, and private highlight markers", async () => {
  let seen;
  const client = {
    search: async (index, q, params) => {
      seen = { index, q, params };
      return { hits: [] };
    },
  };
  await searchDocs({ query: "  pattern  ", entries: ENTRIES, client });
  assert.equal(seen.index, "turbo-docs");
  assert.equal(seen.q, "pattern");
  assert.equal(seen.params.limit, 12);
  assert.equal(seen.params.highlightPreTag, "");
  assert.equal(seen.params.highlightPostTag, "");
});

test("the title filter, with its reason, whenever Headband does not answer usefully", async () => {
  const expected = titleResults(ENTRIES, "closure");
  const cases = [
    [null, "no-client"],
    [{ search: async () => Promise.reject(new Error("down")) }, "failed"],
    [{ search: async () => ({ hits: "nope" }) }, "failed"],
    [{ search: async () => null }, "failed"],
    [okClient([]), "no-hits"],
    [okClient([{ page: "gone", anchor: "", title: "Gone" }]), "no-hits"],
  ];
  for (const [client, reason] of cases) {
    const a = await searchDocs({ query: "closure", entries: ENTRIES, client });
    assert.equal(a.source, "titles");
    assert.equal(a.reason, reason);
    assert.deepEqual(a.results, expected);
  }
  const empty = await searchDocs({ query: "", entries: ENTRIES, client: okClient([]) });
  assert.equal(empty.reason, "empty-query");
});

test("the real client: an unreachable host and a 401 both fall back to the title filter", async () => {
  const server = createServer((req, res) => {
    res.writeHead(req.method === "OPTIONS" ? 204 : 401, { "content-type": "application/json" });
    res.end(JSON.stringify({ error: "Invalid API key", code: "invalid_api_key" }));
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  try {
    const port = server.address().port;
    const denied = headband(`http://127.0.0.1:${port}`, "hb_src_test", { timeoutMs: MIN_SEARCH_TIMEOUT_MS });
    const a = await searchDocs({ query: "closure", entries: ENTRIES, client: denied });
    assert.deepEqual([a.source, a.reason], ["titles", "failed"]);
    assert.deepEqual(a.results, titleResults(ENTRIES, "closure"));
  } finally {
    await new Promise((r) => server.close(r));
  }
  const unreachable = headband("http://127.0.0.1:9", "hb_src_test", { timeoutMs: MIN_SEARCH_TIMEOUT_MS });
  const b = await searchDocs({ query: "closure", entries: ENTRIES, client: unreachable });
  assert.deepEqual([b.source, b.reason], ["titles", "failed"]);
});
