/**
 * Build time only: turns the docs pages `next build` rendered into the
 * records the docs search index holds. Never imported by client code
 * (htmlparser2 is a dev dependency).
 *
 * The source is the built HTML of each docs page (found by built-pages.mjs),
 * so the index holds the text a reader sees. The sidebar list
 * (src/lib/docs-nav.mjs) says which pages exist and which section each is in.
 *
 * One record per page top and one per heading anchor: every h2 and h3 with an
 * id inside the docs layout's `[data-docs-content]`. Text belongs to the
 * anchor heading before it, else to the page top. Headings with no id are
 * listed in their record's `headings`.
 */
import { Parser } from "htmlparser2";

/**
 * @typedef {import("../docs-nav.mjs").DocsPage} DocsPage
 *
 * @typedef {{
 *   id: string,
 *   page: string,
 *   anchor: string,
 *   title: string,
 *   pageTitle: string,
 *   section: string,
 *   description: string,
 *   headings: string[],
 *   body: string,
 *   code: string,
 *   order: number,
 * }} DocsSearchRecord
 *
 * `id` is the primary key: the page's slug for a page top, `<slug>__<anchor>`
 * for an anchor. `page` is the slug ("index" for /docs). `anchor` is "" for a
 * page top. `order` is the position in the docs' reading order, for ties.
 */

/** Longest prose and code kept per record. A docs section is far shorter. */
export const MAX_BODY_CHARS = 40_000;
export const MAX_CODE_CHARS = 4_000;

/** The heading levels that start a record of their own when they have an id. */
const ANCHOR_TAGS = new Set(["h2", "h3"]);

/**
 * A record id the engine takes: letters, digits, `-` and `_` only.
 *
 * @param {string} page
 * @param {string} anchor
 */
export function recordId(page, anchor) {
  const raw = anchor ? `${page}__${anchor}` : page;
  return raw.replace(/[^A-Za-z0-9_-]/g, "_");
}

/** Elements whose text a reader does not read as docs: chrome, icons, controls. */
const SKIP_TAGS = new Set(["script", "style", "svg", "button", "nav", "noscript", "template"]);
/** Inline elements: no word break at their edges, so "re<b>index</b>" stays one word. */
const INLINE_TAGS = new Set([
  "a",
  "abbr",
  "b",
  "code",
  "del",
  "em",
  "i",
  "kbd",
  "mark",
  "s",
  "small",
  "span",
  "strong",
  "sub",
  "sup",
  "u",
]);
const HEADING_TAGS = new Set(["h1", "h2", "h3", "h4", "h5", "h6"]);
/** Elements that never have a closing tag, so they never go on the stack. */
const VOID_TAGS = new Set([
  "area",
  "base",
  "br",
  "col",
  "embed",
  "hr",
  "img",
  "input",
  "link",
  "meta",
  "source",
  "track",
  "wbr",
]);

/** @param {string} s */
function collapse(s) {
  return s.replace(/\s+/g, " ").trim();
}

/**
 * @param {string} s
 * @param {number} max
 */
function clip(s, max) {
  if (s.length <= max) return s;
  const cut = s.lastIndexOf(" ", max);
  return s.slice(0, cut > max * 0.8 ? cut : max);
}

/**
 * The records of one built page. Throws when the HTML has no
 * `[data-docs-content]` or no h1 in it, so a change to the docs layout stops
 * the sync instead of filling the index with empty pages.
 *
 * @param {string} html
 * @param {DocsPage} page
 * @param {number} [firstOrder]
 * @returns {DocsSearchRecord[]}
 */
export function extractPageRecords(html, page, firstOrder = 0) {
  /** @type {Map<string, { title: string, headings: string[], body: string[], code: string[] }>} */
  const buckets = new Map();
  /** Anchors in reading order. */
  /** @type {string[]} */
  const anchors = [];
  /** @param {string} id */
  const bucket = (id) => {
    let b = buckets.get(id);
    if (!b) {
      b = { title: "", headings: [], body: [], code: [] };
      buckets.set(id, b);
    }
    return b;
  };
  bucket("");

  let description = "";
  let h1 = "";
  /** @type {{ name: string, skip: boolean }[]} */
  const stack = [];
  let contentDepth = -1;
  let foundContent = false;
  let contentDone = false;
  let skipDepth = 0;
  /** The heading being read: its text, and the anchor it starts, if any. */
  /** @type {{ name: string, text: string[], anchor: string } | null} */
  let heading = null;
  let preDepth = 0;
  /** The anchor the text belongs to: "" for the page top. */
  let current = "";

  /** @param {string} text */
  const push = (text) => bucket(current)[preDepth > 0 ? "code" : "body"].push(text);

  const parser = new Parser(
    {
      onopentag(name, attrs) {
        if (name === "meta" && attrs.name === "description" && !description) {
          description = collapse(attrs.content ?? "");
        }
        if (VOID_TAGS.has(name)) {
          if (contentDepth >= 0 && !contentDone && skipDepth === 0 && heading === null) push(" ");
          return;
        }
        if (contentDone) return;
        if (contentDepth < 0) {
          stack.push({ name, skip: false });
          if ("data-docs-content" in attrs) {
            contentDepth = stack.length - 1;
            foundContent = true;
          }
          return;
        }
        const classes = (attrs.class ?? "").split(/\s+/);
        const skip =
          SKIP_TAGS.has(name) ||
          attrs["aria-hidden"] === "true" ||
          "data-docs-search-skip" in attrs ||
          classes.includes("sr-only");
        stack.push({ name, skip });
        if (skip) {
          skipDepth++;
          return;
        }
        if (skipDepth > 0) return;
        if (name === "pre") preDepth++;
        if (HEADING_TAGS.has(name) && heading === null) {
          const anchor = ANCHOR_TAGS.has(name) && attrs.id ? attrs.id : "";
          if (anchor) {
            current = anchor;
            if (!buckets.has(anchor)) anchors.push(anchor);
            bucket(anchor);
          }
          heading = { name, text: [], anchor };
        } else if (!INLINE_TAGS.has(name)) {
          push(" ");
        }
      },
      ontext(text) {
        if (contentDepth < 0 || contentDone || skipDepth > 0) return;
        if (heading !== null) {
          heading.text.push(text);
          return;
        }
        push(text);
      },
      onclosetag(name) {
        if (VOID_TAGS.has(name) || contentDone) return;
        const frame = stack.pop();
        if (!frame) return;
        if (contentDepth >= 0 && stack.length === contentDepth) {
          contentDone = true;
          return;
        }
        if (contentDepth < 0) return;
        if (frame.skip) {
          skipDepth--;
          return;
        }
        if (skipDepth > 0) return;
        if (name === "pre") preDepth = Math.max(0, preDepth - 1);
        if (heading !== null && name === heading.name) {
          const text = collapse(heading.text.join(""));
          if (heading.anchor) {
            // An anchor's own heading is its record's title.
            const b = bucket(heading.anchor);
            if (!b.title) b.title = text;
          } else if (name === "h1") {
            if (!h1) h1 = text;
          } else if (text) {
            bucket(current).headings.push(text);
          }
          heading = null;
        } else if (!INLINE_TAGS.has(name)) {
          push(" ");
        }
      },
    },
    { decodeEntities: true, lowerCaseTags: true, lowerCaseAttributeNames: true },
  );
  parser.write(html);
  parser.end();

  if (!foundContent) {
    throw new Error(`docs search: no [data-docs-content] in the built page "${page.path}"`);
  }
  if (!h1) throw new Error(`docs search: no h1 in the built page "${page.path}"`);

  /**
   * @param {string} anchor
   * @param {number} order
   * @returns {DocsSearchRecord}
   */
  const toRecord = (anchor, order) => {
    const b = buckets.get(anchor) ?? { title: "", headings: [], body: [], code: [] };
    return {
      id: recordId(page.slug, anchor),
      page: page.slug,
      anchor,
      title: anchor ? b.title || anchor : h1,
      pageTitle: h1,
      section: page.section,
      description: anchor ? "" : description,
      headings: [...new Set(b.headings)],
      body: clip(collapse(b.body.join("")), MAX_BODY_CHARS),
      code: clip(collapse(b.code.join("")), MAX_CODE_CHARS),
      order,
    };
  };

  return [toRecord("", firstOrder), ...anchors.map((a, i) => toRecord(a, firstOrder + i + 1))];
}

/**
 * The pages' records in reading order, given each page's built HTML.
 *
 * @param {DocsPage[]} pages
 * @param {(page: DocsPage) => string} htmlFor
 * @returns {DocsSearchRecord[]}
 */
export function buildDocsRecords(pages, htmlFor) {
  /** @type {DocsSearchRecord[]} */
  const records = [];
  const ids = new Set();
  for (const page of pages) {
    for (const r of extractPageRecords(htmlFor(page), page, records.length)) {
      // Two anchors that sanitize to one id: the first, in reading order, keeps it.
      if (ids.has(r.id)) continue;
      ids.add(r.id);
      records.push(r);
    }
  }
  return records;
}
