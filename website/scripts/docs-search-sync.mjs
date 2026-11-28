/**
 * Runs after `next build` (package.json "build"). Brings the docs search
 * index on Headband in step with the docs this build rendered
 * (src/lib/docs-search).
 *
 * It reads the prerendered docs pages wherever the build left them: under
 * .next/server/app on a plain build, under .next/server/route-cache on
 * Vercel, whose builds run Next's adapter.
 *
 * It syncs only on a Vercel production build with TURBO_DOCS_ADMIN_KEY set
 * (a main-branch admin key of the Headband project "Turbo docs", production
 * env only), or when DOCS_SEARCH_SYNC=1 asks for it. Every other build skips
 * it with one line. A sync that fails warns and never fails the build: the
 * live index then keeps the docs it had, and the search dialog still works.
 *
 *   node scripts/docs-search-sync.mjs --dry-run [--out records.json]
 *     builds the records from .next and checks them, without a key (CI runs this)
 *   node scripts/docs-search-sync.mjs --strict
 *     exits 1 on any failure, for a run by hand
 */
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { docsPages } from "../src/lib/docs-nav.mjs";
import { DOCS_SEARCH_INDEX } from "../src/lib/docs-search/config.mjs";
import { recordsProblem, syncDocsIndex, syncPlan } from "../src/lib/docs-search/sync.mjs";

/** A build's server output: the prerendered docs are somewhere under it (built-pages.mjs). */
const SERVER_DIR = path.join(process.cwd(), ".next", "server");
/** The whole sync, end to end. A build never waits longer than this for it. */
const OVERALL_TIMEOUT_MS = 120_000;

const args = process.argv.slice(2);
const dryRun = args.includes("--dry-run");
const strict = args.includes("--strict") || dryRun;
const outAt = args.indexOf("--out");
const outFile = outAt >= 0 ? args[outAt + 1] : undefined;

/**
 * This build's version: its commit's time, so builds of later commits are
 * newer whatever order they finish in. The build's own clock when git cannot say.
 */
function buildVersion() {
  try {
    const t = Number(
      execFileSync("git", ["log", "-1", "--format=%ct", "HEAD"], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "ignore"],
      }),
    );
    if (Number.isInteger(t) && t > 0) return t;
  } catch {
    // No git in this build: fall back to the clock, and say so.
  }
  log("warning: no commit time from git, so this build's version is the clock");
  return Math.floor(Date.now() / 1000);
}

/** @param {string} msg */
function log(msg) {
  console.log(`[docs-search] ${msg}`);
}

async function main() {
  const plan = syncPlan(process.env);
  if (!dryRun && !plan.run) {
    log(`skipped: ${plan.reason}`);
    return;
  }

  // Loaded only for a sync or a dry run: a skipped build never needs the parser.
  const { buildDocsRecords, MAX_BODY_CHARS } = await import("../src/lib/docs-search/records.mjs");
  const { builtHtmlPages } = await import("../src/lib/docs-search/built-pages.mjs");
  const pages = docsPages();
  const built = builtHtmlPages(SERVER_DIR);
  const records = buildDocsRecords(pages, (page) => {
    const file = built.get(page.path);
    if (!file) throw new Error(`no built page for ${page.path} under .next/server`);
    return readFileSync(file, "utf8");
  });
  const problem = recordsProblem(records, pages);
  const withBody = records.filter((r) => r.body.length > 0).length;
  log(`${records.length} records from ${pages.length} pages, ${withBody} with body text`);
  // A record at the cap lost the end of its text: say so, so the cap can grow before it matters.
  const clipped = records.filter((r) => r.body.length >= MAX_BODY_CHARS * 0.8).map((r) => r.id);
  if (clipped.length > 0) log(`warning: ${clipped.length} records at or near the body cap: ${clipped.join(", ")}`);
  if (outFile) writeFileSync(outFile, JSON.stringify(records, null, 2));
  if (problem) throw new Error(`the built docs do not look whole, so the index is left as it is: ${problem}`);
  if (dryRun || !plan.run) return;

  const version = buildVersion();
  const result = await syncDocsIndex(
    { host: plan.host, adminKey: plan.adminKey, index: DOCS_SEARCH_INDEX, records, version },
    { fetch },
  );
  if (result.skipped) {
    log(`index ${DOCS_SEARCH_INDEX} left as it is: ${result.skipped}`);
    return;
  }
  log(`index ${DOCS_SEARCH_INDEX} at version ${version}: ${result.written} written, ${result.deleted} stale removed`);
}

const timeout = new Promise((_, reject) => {
  const t = setTimeout(() => reject(new Error(`gave up after ${OVERALL_TIMEOUT_MS / 1000} s`)), OVERALL_TIMEOUT_MS);
  t.unref();
});

Promise.race([main(), timeout]).then(
  () => process.exit(0),
  (err) => {
    const msg = err instanceof Error ? err.message : String(err);
    if (strict) {
      console.error(`[docs-search] failed: ${msg}`);
      process.exit(1);
    }
    console.warn(`[docs-search] warning: the docs search index was not updated: ${msg}`);
    process.exit(0);
  },
);
