// Docs search sync (src/lib/docs-search/sync.mjs), against a fake Headband.
// Run: cd website && npm test
import assert from "node:assert/strict";
import test from "node:test";
import { DOCS_SEARCH_SETTINGS } from "../src/lib/docs-search/config.mjs";
import { byteBatches, recordsProblem, syncDocsIndex, syncPlan } from "../src/lib/docs-search/sync.mjs";

const ADMIN = "hb_adm_test_0000";

/** @param {string} page @param {string} anchor @param {string} body */
function rec(page, anchor, body = "text") {
  return {
    id: anchor ? `${page}__${anchor}` : page,
    page,
    anchor,
    title: anchor || page,
    pageTitle: page,
    section: "Language Guide",
    description: "",
    headings: [],
    body,
    code: "",
    order: 0,
  };
}

/**
 * A fake Headband: answers each route from `routes`, records every call.
 * @param {Record<string, (body: any, url: URL) => [number, any]>} routes "METHOD /path"
 */
function fakeHeadband(routes) {
  /** @type {{ method: string, path: string, search: string, body: any, auth: string | null }[]} */
  const calls = [];
  /** @type {typeof fetch} */
  const fetch = async (input, init = {}) => {
    const url = new URL(String(input));
    const method = init.method ?? "GET";
    const body = init.body ? JSON.parse(String(init.body)) : undefined;
    calls.push({ method, path: url.pathname, search: url.search, body, auth: new Headers(init.headers).get("authorization") });
    const route = routes[`${method} ${url.pathname}`];
    if (!route) return new Response(JSON.stringify({ code: "not_found" }), { status: 404 });
    const [status, json] = route(body, url);
    return new Response(JSON.stringify(json), { status });
  };
  return { fetch, calls };
}

const OPTS = { host: "https://hb.test/", adminKey: ADMIN, index: "turbo-docs", version: 200, timeoutMs: 1000, taskWaitMs: 50 };
const sleep = async () => {};

test("only a production build with an admin key syncs, or one asked for", () => {
  assert.equal(syncPlan({}).run, false);
  assert.equal(syncPlan({ VERCEL_ENV: "preview", TURBO_DOCS_ADMIN_KEY: ADMIN }).run, false);
  assert.match(syncPlan({ VERCEL_ENV: "production" }).reason, /not set/);
  assert.match(syncPlan({ VERCEL_ENV: "production", TURBO_DOCS_ADMIN_KEY: "hb_src_abc" }).reason, /not an admin key/);
  assert.deepEqual(syncPlan({ VERCEL_ENV: "production", TURBO_DOCS_ADMIN_KEY: ` ${ADMIN} ` }), {
    run: true,
    adminKey: ADMIN,
    host: "https://api.headband.dev",
  });
  assert.deepEqual(syncPlan({ DOCS_SEARCH_SYNC: "1", TURBO_DOCS_ADMIN_KEY: ADMIN, TURBO_DOCS_SEARCH_URL: "http://localhost:3000" }), {
    run: true,
    adminKey: ADMIN,
    host: "http://localhost:3000",
  });
});

test("records that do not look whole are refused", () => {
  const pages = [{ slug: "a" }, { slug: "b" }].map((p, order) => ({ ...p, path: `/docs/${p.slug}`, title: p.slug, section: "", order }));
  assert.match(recordsProblem([], []), /no pages/);
  assert.match(recordsProblem([rec("a", "")], pages), /no record for 1 pages: b/);
  assert.match(recordsProblem([rec("a", ""), rec("b", "", "")], pages), /only 1 of 2 pages/);
  // Headings that lost their ids: every page's text folds into its top.
  assert.match(recordsProblem([rec("a", ""), rec("b", ""), rec("a", "x")], pages), /only 1 heading anchors for 2 pages/);
  const anchors = [rec("a", ""), rec("b", ""), rec("a", "x", ""), rec("a", "y", ""), rec("b", "z")];
  assert.match(recordsProblem(anchors, pages), /only 1 of 3 anchors/);
  assert.equal(recordsProblem([rec("a", ""), rec("b", ""), rec("a", "x"), rec("a", "w"), rec("b", "v"), rec("b", "y", "")], pages), null);
  // Code alone is text enough for an anchor (a section that is one example).
  const code = { ...rec("a", "x", ""), code: "turbolang run hello.tb" };
  assert.equal(recordsProblem([rec("a", ""), rec("b", ""), code, rec("b", "y")], pages), null);
});

test("byte batches keep order and hold one record at least", () => {
  const items = ["aaaa", "bbbb", "cccc"];
  assert.deepEqual(byteBatches(items, 1_000), [items]);
  assert.deepEqual(byteBatches(items, 12), [["aaaa"], ["bbbb"], ["cccc"]]);
  assert.deepEqual(byteBatches(["x".repeat(100)], 10), [["x".repeat(100)]]);
});

test("a first sync creates the index, applies settings, writes and waits", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [202, { taskUid: 1 }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, { taskUid: 2 }],
    "GET /v1/tasks/2": () => [200, { status: "succeeded" }],
    "POST /v1/documents": () => [202, { taskUid: 3 }],
    "GET /v1/tasks/3": () => [200, { status: "succeeded" }],
  });
  const records = [rec("a", ""), rec("a", "x")];
  const result = await syncDocsIndex({ ...OPTS, records }, { fetch: hb.fetch, sleep });
  assert.deepEqual(result, { written: 2, deleted: 0 });
  assert.deepEqual(
    hb.calls.map((c) => `${c.method} ${c.path}`),
    [
      "POST /v1/indexes",
      "PATCH /v1/indexes/turbo-docs/settings",
      "GET /v1/tasks/2",
      "GET /v1/documents",
      "POST /v1/documents",
      "GET /v1/tasks/3",
    ],
  );
  assert.ok(hb.calls.every((c) => c.auth === `Bearer ${ADMIN}`));
  assert.deepEqual(hb.calls[0].body, { uid: "turbo-docs", primaryKey: "id" });
  assert.deepEqual(hb.calls[1].body, DOCS_SEARCH_SETTINGS);
  assert.ok(hb.calls[0].path.startsWith("/v1/"), "the host's trailing slash is dropped");
  assert.deepEqual(
    hb.calls[4].body.map((d) => [d.id, d.version]),
    [
      ["a", 200],
      ["a__x", 200],
    ],
  );
});

test("a later sync deletes the ids the docs no longer have, never a newer one", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [409, { code: "index_already_exists" }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, {}],
    "GET /v1/documents": () => [200, { results: [{ id: "a", version: 100 }, { id: "old", version: 100 }, { id: "keep", version: 200 }, { id: "nover" }], nextCursor: null }],
    "POST /v1/documents": () => [202, { taskUid: 9 }],
    "GET /v1/tasks/9": () => [200, { status: "succeeded" }],
    "DELETE /v1/documents": () => [202, {}],
  });
  const result = await syncDocsIndex({ ...OPTS, records: [rec("a", "")] }, { fetch: hb.fetch, sleep });
  assert.deepEqual(result, { written: 1, deleted: 3 });
  const del = hb.calls.find((c) => c.method === "DELETE");
  assert.deepEqual(del.body, { ids: ["old", "keep", "nover"] });
  assert.equal(del.search, "?index=turbo-docs");
});

test("the ids are read by cursor until nextCursor is null, short pages or not", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [409, { code: "index_already_exists" }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, {}],
    // A first page far shorter than the limit asked for: the walk goes on.
    "GET /v1/documents": (_, url) =>
      url.searchParams.get("cursor") === ""
        ? [200, { results: [{ id: "a", version: 100 }], nextCursor: "c2" }]
        : [200, { results: [{ id: "old", version: 100 }], nextCursor: null }],
    "POST /v1/documents": () => [202, { taskUid: 9 }],
    "GET /v1/tasks/9": () => [200, { status: "succeeded" }],
    "DELETE /v1/documents": () => [202, { taskUid: 10 }],
    "GET /v1/tasks/10": () => [200, { status: "succeeded" }],
  });
  const result = await syncDocsIndex({ ...OPTS, records: [rec("a", "")] }, { fetch: hb.fetch, sleep });
  assert.deepEqual(result, { written: 1, deleted: 1 });
  const reads = hb.calls.filter((c) => c.method === "GET" && c.path === "/v1/documents");
  assert.deepEqual(
    reads.map((c) => new URL(`https://x${c.search}`).searchParams.get("cursor")),
    ["", "c2"],
  );
  assert.ok(reads.every((c) => !c.search.includes("offset=")));
  assert.equal(hb.calls.at(-1).path, "/v1/tasks/10", "the delete task is waited for");
});

test("a listing with no next cursor fails before any write", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [409, { code: "index_already_exists" }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, {}],
    "GET /v1/documents": () => [200, { results: [{ id: "a", version: 1 }] }],
  });
  await assert.rejects(syncDocsIndex({ ...OPTS, records: [rec("a", "")] }, { fetch: hb.fetch, sleep }), /no next cursor/);
  assert.ok(!hb.calls.some((c) => c.method === "POST" && c.path === "/v1/documents"));
});

test("a failed settings task fails before any write", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [409, { code: "index_already_exists" }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, { taskUid: 7 }],
    "GET /v1/tasks/7": () => [200, { status: "failed", error: { message: "bad setting" } }],
  });
  await assert.rejects(
    syncDocsIndex({ ...OPTS, records: [rec("a", "")] }, { fetch: hb.fetch, sleep }),
    /apply settings: task 7 failed: bad setting/,
  );
  assert.ok(!hb.calls.some((c) => c.method === "POST" && c.path === "/v1/documents"));
});

test("a failed delete task fails the sync", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [409, { code: "index_already_exists" }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, {}],
    "GET /v1/documents": () => [200, { results: [{ id: "old", version: 1 }], nextCursor: null }],
    "POST /v1/documents": () => [202, { taskUid: 9 }],
    "GET /v1/tasks/9": () => [200, { status: "succeeded" }],
    "DELETE /v1/documents": () => [202, { taskUid: 11 }],
    "GET /v1/tasks/11": () => [200, { status: "failed", error: { message: "nope" } }],
  });
  await assert.rejects(
    syncDocsIndex({ ...OPTS, records: [rec("a", "")] }, { fetch: hb.fetch, sleep }),
    /delete stale documents: task 11 failed: nope/,
  );
});

test("an older build than the index holds writes nothing", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [409, { code: "index_already_exists" }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, {}],
    "GET /v1/documents": () => [200, { results: [{ id: "a", version: 300 }], nextCursor: null }],
  });
  const result = await syncDocsIndex({ ...OPTS, records: [rec("a", "")] }, { fetch: hb.fetch, sleep });
  assert.equal(result.written, 0);
  assert.match(result.skipped, /newer build \(version 300\)/);
  assert.ok(!hb.calls.some((c) => c.method === "POST" && c.path === "/v1/documents"));
});

test("a failed step throws and stops", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [401, { code: "invalid_api_key", error: "bad key" }],
  });
  await assert.rejects(syncDocsIndex({ ...OPTS, records: [] }, { fetch: hb.fetch, sleep }), /create index: 401 invalid_api_key bad key/);
  assert.equal(hb.calls.length, 1);
});

test("a failed write task throws before any delete", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [409, { code: "index_already_exists" }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, {}],
    "GET /v1/documents": () => [200, { results: [{ id: "old", version: 1 }], nextCursor: null }],
    "POST /v1/documents": () => [202, { taskUid: 4 }],
    "GET /v1/tasks/4": () => [200, { status: "failed", error: { message: "bad doc" } }],
  });
  await assert.rejects(syncDocsIndex({ ...OPTS, records: [rec("a", "")] }, { fetch: hb.fetch, sleep }), /task 4 failed: bad doc/);
  assert.ok(!hb.calls.some((c) => c.method === "DELETE"));
});

test("every write batch's task is checked: a failed earlier batch stops the sync", async () => {
  let task = 10;
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [409, { code: "index_already_exists" }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, {}],
    "GET /v1/documents": () => [200, { results: [{ id: "old", version: 1 }], nextCursor: null }],
    "POST /v1/documents": () => [202, { taskUid: task++ }],
    // The first batch failed, the last one succeeded.
    "GET /v1/tasks/10": () => [200, { status: "failed", error: { message: "document too large" } }],
    "GET /v1/tasks/11": () => [200, { status: "succeeded" }],
  });
  // Two records far over the batch size: two write batches.
  const big = (id) => ({ ...rec("a", id), body: "x".repeat(1_500_000) });
  await assert.rejects(
    syncDocsIndex({ ...OPTS, records: [big("x"), big("y")] }, { fetch: hb.fetch, sleep }),
    /task 10 failed: document too large/,
  );
  assert.equal(hb.calls.filter((c) => c.method === "POST" && c.path === "/v1/documents").length, 2);
  assert.ok(!hb.calls.some((c) => c.method === "DELETE"));
});

test("a write that names no task fails before any delete", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [409, { code: "index_already_exists" }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, {}],
    "GET /v1/documents": () => [200, { results: [{ id: "old", version: 1 }], nextCursor: null }],
    "POST /v1/documents": () => [202, {}],
  });
  await assert.rejects(syncDocsIndex({ ...OPTS, records: [rec("a", "")] }, { fetch: hb.fetch, sleep }), /named no task/);
  assert.ok(!hb.calls.some((c) => c.method === "DELETE"));
});

test("a write task that never finishes times out before any delete", async () => {
  const hb = fakeHeadband({
    "POST /v1/indexes": () => [409, { code: "index_already_exists" }],
    "PATCH /v1/indexes/turbo-docs/settings": () => [202, {}],
    "GET /v1/documents": () => [404, {}],
    "POST /v1/documents": () => [202, { taskUid: 5 }],
    "GET /v1/tasks/5": () => [200, { status: "processing" }],
  });
  await assert.rejects(
    syncDocsIndex({ ...OPTS, taskWaitMs: 0, records: [rec("a", "")] }, { fetch: hb.fetch, sleep }),
    /task 5 still processing/,
  );
});

test("a network error names the step", async () => {
  const fetch = async () => {
    throw new TypeError("fetch failed");
  };
  await assert.rejects(syncDocsIndex({ ...OPTS, records: [] }, { fetch, sleep }), /POST \/v1\/indexes: fetch failed/);
});
