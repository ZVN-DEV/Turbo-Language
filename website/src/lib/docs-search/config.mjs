/**
 * Docs search on turbolang.dev/docs: the search dialog on every docs page
 * searches a Headband index of the docs' titles, headings and body text.
 *
 * The index lives in zvndev's Headband project "Turbo docs", on its main
 * branch. scripts/docs-search-sync.mjs fills it after every production build.
 * The dialog (src/components/docs-search.tsx) searches it with a search-only
 * key and falls back to a title filter when Headband does not answer.
 *
 * Plain JavaScript, no dependencies, so the dialog, the build step and the
 * tests share it.
 */

/** The index uid. Unique among the org's main branches, as every uid must be. */
export const DOCS_SEARCH_INDEX = "turbo-docs";

/** Where the dialog and the build step reach Headband, unless an env var says otherwise. */
export const DOCS_SEARCH_DEFAULT_HOST = "https://api.headband.dev";

/**
 * The index's settings. Searchable attributes are in ranking order: a match
 * in a title beats one in a heading, then the page's title and description,
 * then prose, then code samples. Typo tolerance allows one typo from four
 * letters and two from eight: docs words are short. Ties go to the record
 * that comes first in the docs' reading order (`order`). `version` (the
 * build that wrote a record) is displayed so the sync can read it back.
 */
export const DOCS_SEARCH_SETTINGS = {
  searchableAttributes: ["title", "headings", "pageTitle", "description", "body", "code"],
  displayedAttributes: ["id", "page", "anchor", "title", "pageTitle", "section", "body", "version"],
  rankingRules: ["words", "typo", "proximity", "attribute", "sort", "exactness", "order:asc"],
  typoTolerance: { enabled: true, minWordSizeForTypos: { oneTypo: 4, twoTypos: 8 } },
};
