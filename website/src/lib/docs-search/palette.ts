/**
 * What the docs search dialog shows for a query: Headband's full-text answer
 * when Headband answers, and a title filter over the docs sidebar when it
 * does not (no key in this build, a network error, a timeout, an error
 * status, or an answer with nothing usable). The dialog is never empty
 * because Headband is unreachable.
 *
 * Plain module, safe in client code, with relative imports only so the tests
 * (website/tests) load it with plain Node. The dialog
 * (src/components/docs-search.tsx) is its only caller.
 */
import { headband, MIN_SEARCH_TIMEOUT_MS, type HeadbandClient } from "@headband/react";
import { DOCS_SECTIONS, docsPathOf, docsSlugOf } from "../docs-nav.mjs";
import { DOCS_SEARCH_DEFAULT_HOST, DOCS_SEARCH_INDEX } from "./config.mjs";

/** One thing the title filter can find: a page top or a heading the sidebar links to. */
export interface DocsSearchEntry {
  /** The page's slug: "index" for /docs, else /docs/<page>. */
  page: string;
  /** The heading's id on that page, or "" for the page top. */
  anchor: string;
  title: string;
  /** The page's own title. */
  pageTitle: string;
  /** The sidebar section. */
  section: string;
}

export interface TextPart {
  text: string;
  hit: boolean;
}

export interface PaletteResult {
  /** Unique in a list: the page, and the anchor when there is one. */
  key: string;
  page: string;
  anchor: string;
  title: string;
  subtitle: string;
  /** The title with Headband's matched words marked. */
  titleParts?: TextPart[];
  /** A few words of body text around a match, from Headband. */
  snippet?: TextPart[];
  /** The document id, for a click event. */
  docId?: string;
}

export interface PaletteAnswer {
  /** `headband`: Headband's hits. `titles`: the title filter, for the reason given. */
  source: "headband" | "titles";
  /**
   * Why the title filter: no client in this build, an empty query, a search
   * that failed (an error, a timeout, an answer it cannot read), or a
   * Headband answer with no usable hits.
   */
  reason?: "no-client" | "empty-query" | "failed" | "no-hits";
  results: PaletteResult[];
  /** The search's id when click feedback is on for the org, for click events. */
  queryId?: string;
}

/** How many results the dialog asks Headband for. */
export const PALETTE_LIMIT = 12;

/** Markers around a matched word. Private-use characters, so no docs text can contain them. */
const HL_PRE = "";
const HL_POST = "";
/** A heading id the docs pages use. Anything else from the index is not linked to. */
const ANCHOR = /^[a-z0-9][a-z0-9-]*$/;

/** The title filter's entries: every docs page, and every heading the sidebar links to. */
export function docsSearchEntries(): DocsSearchEntry[] {
  const pageTitles = new Map<string, string>();
  const entries: DocsSearchEntry[] = [];
  for (const section of DOCS_SECTIONS) {
    for (const link of section.links) {
      if ("external" in link) continue;
      const [path, anchor = ""] = link.href.split("#");
      if (path !== "/docs" && !path.startsWith("/docs/")) continue;
      const page = docsSlugOf(path);
      if (!anchor) pageTitles.set(page, link.label);
      entries.push({ page, anchor, title: link.label, pageTitle: "", section: section.title });
    }
  }
  return entries.map((e) => ({ ...e, pageTitle: pageTitles.get(e.page) ?? e.title }));
}

/** The link to a result. */
export function resultHref(r: Pick<PaletteResult, "page" | "anchor">): string {
  const path = docsPathOf(r.page);
  return r.anchor ? `${path}#${r.anchor}` : path;
}

function keyOf(page: string, anchor: string): string {
  return anchor ? `${page}#${anchor}` : page;
}

/**
 * The title filter: every entry whose title or page title contains the
 * query. An empty query lists the pages alone.
 */
export function titleResults(entries: DocsSearchEntry[], query: string): PaletteResult[] {
  const q = query.trim().toLowerCase();
  const found = q
    ? entries.filter((e) => e.title.toLowerCase().includes(q) || e.pageTitle.toLowerCase().includes(q))
    : entries.filter((e) => !e.anchor);
  return found.map((e) => ({
    key: keyOf(e.page, e.anchor),
    page: e.page,
    anchor: e.anchor,
    title: e.title,
    subtitle: e.anchor ? e.pageTitle : e.section,
  }));
}

/** Text with HL_PRE/HL_POST markers as parts. A marker left unpaired is dropped. */
export function parseHighlighted(text: string): TextPart[] {
  const parts: TextPart[] = [];
  let hit = false;
  let buf = "";
  const flush = () => {
    if (buf) parts.push({ text: buf, hit });
    buf = "";
  };
  for (const ch of text) {
    if (ch === HL_PRE) {
      flush();
      hit = true;
    } else if (ch === HL_POST) {
      flush();
      hit = false;
    } else {
      buf += ch;
    }
  }
  flush();
  return parts;
}

function str(v: unknown): string {
  return typeof v === "string" ? v : "";
}

/**
 * Headband's hits as results. A hit is used only when its page is one the
 * sidebar lists and its anchor looks like a heading id, so every link stays
 * inside /docs. Titles are shown as plain text, never as HTML.
 */
export function headbandResults(entries: DocsSearchEntry[], hits: Record<string, unknown>[]): PaletteResult[] {
  const pages = new Map(entries.filter((e) => !e.anchor).map((e) => [e.page, e]));
  const results: PaletteResult[] = [];
  const seen = new Set<string>();
  for (const hit of hits) {
    const page = pages.get(str(hit.page));
    const anchor = str(hit.anchor);
    if (!page || (anchor && !ANCHOR.test(anchor))) continue;
    const key = keyOf(page.page, anchor);
    if (seen.has(key)) continue;
    const title = str(hit.title).trim() || (anchor ? "" : page.title);
    if (!title) continue;
    seen.add(key);
    const formatted = (hit._formatted ?? {}) as Record<string, unknown>;
    const titleParts = parseHighlighted(str(formatted.title));
    const body = parseHighlighted(str(formatted.body));
    const sameTitle = titleParts.map((p) => p.text).join("") === title;
    results.push({
      key,
      page: page.page,
      anchor,
      title,
      subtitle: anchor ? page.title : page.section,
      ...(sameTitle ? { titleParts } : {}),
      ...(body.some((p) => p.hit) ? { snippet: body } : {}),
      docId: str(hit.id) || undefined,
    });
  }
  return results;
}

/**
 * The dialog's answer for a query. Headband first; the title filter when
 * there is no client, when the search fails in any way, or when Headband
 * finds nothing (the title filter also matches inside words, which a
 * full-text engine does not).
 */
export async function searchDocs(args: {
  query: string;
  entries: DocsSearchEntry[];
  client: Pick<HeadbandClient, "search"> | null;
}): Promise<PaletteAnswer> {
  const q = args.query.trim();
  if (!q) return { source: "titles", reason: "empty-query", results: titleResults(args.entries, q) };
  if (!args.client) return { source: "titles", reason: "no-client", results: titleResults(args.entries, q) };
  let response;
  try {
    response = await args.client.search(DOCS_SEARCH_INDEX, q, {
      limit: PALETTE_LIMIT,
      attributesToRetrieve: ["id", "page", "anchor", "title"],
      attributesToHighlight: ["title", "body"],
      attributesToCrop: ["body"],
      cropLength: 16,
      // Markers no docs text holds, so a highlight is parsed, never rendered as HTML.
      ...({ highlightPreTag: HL_PRE, highlightPostTag: HL_POST } as object),
    });
  } catch {
    return { source: "titles", reason: "failed", results: titleResults(args.entries, q) };
  }
  if (!Array.isArray(response?.hits)) {
    return { source: "titles", reason: "failed", results: titleResults(args.entries, q) };
  }
  const results = headbandResults(args.entries, response.hits as Record<string, unknown>[]);
  if (results.length === 0) return { source: "titles", reason: "no-hits", results: titleResults(args.entries, q) };
  return { source: "headband", results, ...(response.queryId ? { queryId: response.queryId } : {}) };
}

let client: HeadbandClient | null | undefined;

/**
 * The browser's Headband client for docs search, or null when this build has
 * no search key (local dev, previews, CI): then the dialog is the title
 * filter alone. The key is a search key of the "Turbo docs" project, inlined
 * at build time; a search key is meant for browsers. A search waits 3.5 s and
 * retries once (the client's own rule), while the title filter shows.
 */
export function docsSearchClient(): HeadbandClient | null {
  if (client !== undefined) return client;
  const key = process.env.NEXT_PUBLIC_TURBO_DOCS_SEARCH_KEY?.trim() ?? "";
  const host = process.env.NEXT_PUBLIC_TURBO_DOCS_SEARCH_URL?.trim() || DOCS_SEARCH_DEFAULT_HOST;
  client = /^hb_src_\S+$/.test(key) ? headband(host, key, { timeoutMs: MIN_SEARCH_TIMEOUT_MS }) : null;
  return client;
}
