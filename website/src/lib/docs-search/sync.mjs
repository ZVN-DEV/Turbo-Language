/**
 * Build time only: brings the docs search index in step with the docs a build
 * just rendered, through Headband's API (scripts/docs-search-sync.mjs runs it
 * after `next build`).
 *
 * Order: create the index if it is missing, apply its settings, read the ids
 * it holds, write every record (a write replaces a document whole), wait for
 * every write batch's task and check it succeeded, then delete the ids the
 * docs no longer have. A search between
 * steps sees the old docs or the new ones, never an empty index. Every
 * request has a timeout; any failure throws and changes nothing further.
 *
 * Two production builds can finish out of order. Every document carries the
 * `version` of the build that wrote it (its commit time), so a sync whose
 * version is older than one the index already holds writes nothing, and a
 * sync never deletes a document a newer build wrote. Two syncs whose few
 * seconds overlap exactly can still leave the older docs; the next production
 * build corrects that.
 */
import { DOCS_SEARCH_DEFAULT_HOST, DOCS_SEARCH_SETTINGS } from "./config.mjs";

/**
 * @typedef {import("./records.mjs").DocsSearchRecord} DocsSearchRecord
 * @typedef {import("../docs-nav.mjs").DocsPage} DocsPage
 *
 * @typedef {{
 *   host: string,
 *   adminKey: string,
 *   index: string,
 *   records: DocsSearchRecord[],
 *   version: number,
 *   timeoutMs?: number,
 *   taskWaitMs?: number,
 * }} SyncOptions
 * `version` is this build's commit time in seconds, written on every
 * document. `timeoutMs` is per request: past the 25 s a request may wait for
 * a sleeping engine to wake. `taskWaitMs` is how long to wait for the engine
 * to finish the write before deleting stale ids.
 *
 * @typedef {{ fetch: typeof fetch, sleep?: (ms: number) => Promise<void> }} SyncDeps
 * @typedef {{ written: number, deleted: number, skipped?: string }} SyncResult
 */

/** Most JSON per write request: half the API's 4 MB request cap. The docs are far smaller. */
const WRITE_BATCH_BYTES = 2 * 1024 * 1024;
/** Ids asked for per page when walking what the index holds. The engine may answer fewer. */
const READ_PAGE = 1000;
/** Most pages a walk reads before it gives up: far past any docs index. */
const MAX_READ_PAGES = 1000;

export class DocsSyncError extends Error {
  /**
   * @param {string} message
   * @param {number} [status]
   */
  constructor(message, status) {
    super(message);
    this.name = "DocsSyncError";
    this.status = status;
  }
}

/**
 * Whether this build syncs the index: a Vercel production build with the
 * admin key, or a run someone asked for with DOCS_SEARCH_SYNC=1. Previews and
 * local builds never touch it, because their docs are not the live docs.
 *
 * @param {Record<string, string | undefined>} env
 * @returns {{ run: true, adminKey: string, host: string } | { run: false, reason: string }}
 */
export function syncPlan(env) {
  const asked = env.DOCS_SEARCH_SYNC === "1";
  if (env.VERCEL_ENV !== "production" && !asked) {
    return { run: false, reason: "not a production build (DOCS_SEARCH_SYNC=1 runs it anyway)" };
  }
  const adminKey = env.TURBO_DOCS_ADMIN_KEY?.trim() ?? "";
  if (!adminKey) return { run: false, reason: "TURBO_DOCS_ADMIN_KEY is not set" };
  if (!/^hb_adm_\S+$/.test(adminKey)) {
    return { run: false, reason: "TURBO_DOCS_ADMIN_KEY is not an admin key" };
  }
  const host = env.TURBO_DOCS_SEARCH_URL?.trim() || DOCS_SEARCH_DEFAULT_HOST;
  return { run: true, adminKey, host };
}

/**
 * Why these records must not replace the index, or null when they look
 * whole. Guards against a layout change or a broken build emptying the live
 * search: every page needs a record, most pages need prose, there are at
 * least as many anchors as pages (each page has several headings), and most
 * anchors have text (text folded into page tops means anchors went missing).
 *
 * @param {DocsSearchRecord[]} records
 * @param {DocsPage[]} pages
 * @returns {string | null}
 */
export function recordsProblem(records, pages) {
  if (pages.length === 0) return "the docs folder has no pages";
  const tops = new Set(records.filter((r) => r.anchor === "").map((r) => r.page));
  const missing = pages.filter((p) => !tops.has(p.slug)).map((p) => p.slug);
  if (missing.length > 0) return `no record for ${missing.length} pages: ${missing.join(", ")}`;
  const pagesWithText = pages.filter((p) =>
    records.some((r) => r.page === p.slug && r.body.length > 0),
  ).length;
  if (pagesWithText < Math.ceil(pages.length * 0.9)) {
    return `only ${pagesWithText} of ${pages.length} pages have any body text`;
  }
  const anchors = records.filter((r) => r.anchor !== "");
  if (anchors.length < pages.length) {
    return `only ${anchors.length} heading anchors for ${pages.length} pages`;
  }
  const anchorsWithText = anchors.filter((r) => r.body.length > 0 || r.code.length > 0).length;
  if (anchors.length > 0 && anchorsWithText < Math.ceil(anchors.length * 0.75)) {
    return `only ${anchorsWithText} of ${anchors.length} anchors have any text`;
  }
  return null;
}

/**
 * The records in order, cut into batches of at most `maxBytes` of JSON (one
 * record at least).
 *
 * @template T
 * @param {T[]} records
 * @param {number} maxBytes
 * @returns {T[][]}
 */
export function byteBatches(records, maxBytes) {
  /** @type {T[][]} */
  const batches = [];
  /** @type {T[]} */
  let batch = [];
  let bytes = 2;
  for (const r of records) {
    const size = new TextEncoder().encode(JSON.stringify(r)).length + 1;
    if (batch.length > 0 && bytes + size > maxBytes) {
      batches.push(batch);
      batch = [];
      bytes = 2;
    }
    batch.push(r);
    bytes += size;
  }
  if (batch.length > 0) batches.push(batch);
  return batches;
}

/**
 * The task an answer names, or "" when it names none.
 *
 * @param {Record<string, unknown>} json
 */
function taskOf(json) {
  const uid = json.taskUid;
  return uid === undefined || uid === null ? "" : String(uid);
}

/**
 * @param {SyncOptions} opts
 * @param {SyncDeps} deps
 * @returns {Promise<SyncResult>}
 */
export async function syncDocsIndex(opts, deps) {
  const base = opts.host.replace(/\/+$/, "");
  const timeoutMs = opts.timeoutMs ?? 40_000;
  const sleep = deps.sleep ?? ((ms) => new Promise((r) => setTimeout(r, ms)));
  const index = encodeURIComponent(opts.index);

  /**
   * @param {"GET" | "POST" | "PATCH" | "DELETE"} method
   * @param {string} path
   * @param {unknown} [body]
   * @returns {Promise<{ status: number, json: Record<string, unknown> }>}
   */
  async function call(method, path, body) {
    let res;
    try {
      res = await deps.fetch(`${base}${path}`, {
        method,
        headers: {
          Authorization: `Bearer ${opts.adminKey}`,
          ...(body === undefined ? {} : { "Content-Type": "application/json" }),
        },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
        signal: AbortSignal.timeout(timeoutMs),
      });
    } catch (err) {
      throw new DocsSyncError(`${method} ${path}: ${err instanceof Error ? err.message : "request failed"}`);
    }
    /** @type {Record<string, unknown>} */
    let json = {};
    try {
      json = /** @type {Record<string, unknown>} */ (await res.json());
    } catch {
      // A body that is not JSON: the status says enough.
    }
    return { status: res.status, json };
  }

  /**
   * @param {string} what
   * @param {{ status: number, json: Record<string, unknown> }} r
   */
  const fail = (what, r) =>
    new DocsSyncError(
      `${what}: ${r.status} ${String(r.json.code ?? "")} ${String(r.json.error ?? "")}`.trim(),
      r.status,
    );

  /**
   * @param {string} what the step, for the error
   * @param {string} taskUid
   */
  async function waitForTask(what, taskUid) {
    const deadline = Date.now() + (opts.taskWaitMs ?? 30_000);
    for (;;) {
      const task = await call("GET", `/v1/tasks/${encodeURIComponent(taskUid)}?index=${index}`);
      if (task.status >= 300) throw fail(`read task ${taskUid}`, task);
      const status = String(task.json.status ?? "");
      if (status === "succeeded") return;
      if (status === "failed" || status === "canceled") {
        const error = /** @type {{ message?: string } | null | undefined} */ (task.json.error);
        throw new DocsSyncError(`${what}: task ${taskUid} ${status}: ${error?.message ?? ""}`);
      }
      if (Date.now() >= deadline) {
        throw new DocsSyncError(`${what}: task ${taskUid} still ${status || "pending"}`);
      }
      await sleep(500);
    }
  }

  // 1. The index, created on its first sync. An index that exists answers 409, which is fine.
  const created = await call("POST", "/v1/indexes", { uid: opts.index, primaryKey: "id" });
  if (created.status >= 300 && created.json.code !== "index_already_exists") {
    throw fail("create index", created);
  }

  // 2. Settings, every time: they are in code, so the code decides them. A
  // settings task that fails stops the sync before any write.
  const settings = await call("PATCH", `/v1/indexes/${index}/settings`, DOCS_SEARCH_SETTINGS);
  if (settings.status >= 300) throw fail("apply settings", settings);
  const settingsTask = taskOf(settings.json);
  if (settingsTask) await waitForTask("apply settings", settingsTask);

  // 3. The ids the index holds now, with the version that wrote each, by a
  // cursor walk that ends only when the answer's nextCursor is null (a page
  // may be shorter than asked). A just-created index may not answer yet: it
  // holds none.
  /** @type {Map<string, number>} */
  const existing = new Map();
  let cursor = "";
  for (let n = 0; ; n++) {
    if (n >= MAX_READ_PAGES) throw new DocsSyncError(`list documents: no end after ${n} pages`);
    const page = await call(
      "GET",
      `/v1/documents?index=${index}&limit=${READ_PAGE}&cursor=${encodeURIComponent(cursor)}&fields=id,version`,
    );
    if (page.status === 404 && n === 0) break;
    if (page.status >= 300) throw fail("list documents", page);
    if (!Array.isArray(page.json.results)) throw fail("list documents: no results in the answer", page);
    for (const doc of /** @type {Record<string, unknown>[]} */ (page.json.results)) {
      if (doc.id === undefined || doc.id === null) continue;
      existing.set(String(doc.id), typeof doc.version === "number" ? doc.version : 0);
    }
    const next = page.json.nextCursor;
    if (next === null) break;
    if (typeof next !== "string" || next === "" || next === cursor) {
      throw fail("list documents: the answer named no next cursor", page);
    }
    cursor = next;
  }
  const newest = Math.max(0, ...existing.values());
  if (newest > opts.version) {
    return {
      written: 0,
      deleted: 0,
      skipped: `a newer build (version ${newest}) already synced; this one is ${opts.version}`,
    };
  }

  // 4. Every record, then wait for every batch's task: one failed batch
  // fails the sync before anything is deleted. A write that names no task
  // cannot be checked, so it fails too.
  const docs = opts.records.map((r) => ({ ...r, version: opts.version }));
  /** @type {string[]} */
  const tasks = [];
  for (const batch of byteBatches(docs, WRITE_BATCH_BYTES)) {
    const write = await call("POST", `/v1/documents?index=${index}&primaryKey=id`, batch);
    if (write.status >= 300) throw fail("write documents", write);
    const taskUid = taskOf(write.json);
    if (!taskUid) throw new DocsSyncError("write documents: the answer named no task to wait for");
    tasks.push(taskUid);
  }
  for (const taskUid of tasks) await waitForTask("write documents", taskUid);

  // 5. The ids the docs no longer have, never one a newer build wrote.
  const current = new Set(opts.records.map((r) => r.id));
  const stale = [...existing]
    .filter(([id, version]) => !current.has(id) && version <= opts.version)
    .map(([id]) => id);
  if (stale.length > 0) {
    const del = await call("DELETE", `/v1/documents?index=${index}`, { ids: stale });
    if (del.status >= 300) throw fail("delete stale documents", del);
    const delTask = taskOf(del.json);
    if (delTask) await waitForTask("delete stale documents", delTask);
  }

  return { written: opts.records.length, deleted: stale.length };
}
