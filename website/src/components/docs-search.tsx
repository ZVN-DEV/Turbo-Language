"use client";

import { usePathname, useRouter } from "next/navigation";
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { browserSessionId } from "@headband/react";
import { DOCS_SEARCH_INDEX } from "@/lib/docs-search/config.mjs";
import {
  docsSearchClient,
  docsSearchEntries,
  resultHref,
  searchDocs,
  titleResults,
  type DocsSearchEntry,
  type PaletteAnswer,
  type PaletteResult,
  type TextPart,
} from "@/lib/docs-search/palette";

/** The title filter's entries: every docs page and the headings the sidebar links to. */
const ENTRIES = docsSearchEntries();

/**
 * Docs search: a dialog over every docs page that searches titles, headings
 * and body text on Headband (src/lib/docs-search/palette.ts), with a title
 * filter over the sidebar whenever Headband has not answered: on open, while
 * a slow search runs, when a search fails, and when it finds nothing. Only
 * the answer for exactly the typed query is ever shown.
 *
 *   <DocSearch />         once, in the docs layout: the dialog and its shortcuts
 *   <DocSearchButton />   any number: each opens the dialog
 *
 * Shortcuts: Cmd K or Ctrl K anywhere, and "/" outside a text field.
 */

/** The window event a DocSearchButton sends to open the dialog. */
const OPEN_EVENT = "turbo:docs-search-open";
/** Typing pause before a search is sent. */
const SEARCH_DEBOUNCE_MS = 90;

const noSubscribe = () => () => {};

/** "⌘K" on a Mac, "Ctrl K" elsewhere, nothing before the page runs in a browser. */
function useShortcutLabel(): string | null {
  return useSyncExternalStore(
    noSubscribe,
    () => (/Mac|iPhone|iPad/.test(navigator.platform) ? "⌘K" : "Ctrl K"),
    () => null,
  );
}

function SearchIcon({ className = "" }: { className?: string }) {
  return (
    <svg aria-hidden="true" viewBox="0 0 16 16" className={className} fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round">
      <circle cx="7" cy="7" r="4.5" />
      <path d="m10.5 10.5 3 3" />
    </svg>
  );
}

/** Opens the docs search dialog. Looks like a search field. */
export function DocSearchButton({ className = "" }: { className?: string }) {
  const shortcut = useShortcutLabel();
  return (
    <button
      type="button"
      onClick={() => window.dispatchEvent(new Event(OPEN_EVENT))}
      className={`flex h-9 w-full items-center gap-2 rounded-md border border-[#1a1a2e] bg-[#111118] px-3 text-left text-sm text-gray-400 transition-colors hover:border-[#2a2a44] hover:text-gray-200 font-[family-name:var(--font-geist-sans)] ${className}`}
    >
      <SearchIcon className="h-4 w-4 shrink-0" />
      <span className="min-w-0 flex-1 truncate">Search docs</span>
      {shortcut && (
        <kbd className="shrink-0 rounded border border-[#1a1a2e] px-1.5 py-0.5 text-xs text-gray-500 font-[family-name:var(--font-geist-mono)]">
          {shortcut}
        </kbd>
      )}
    </button>
  );
}

/** Headband's marked words. Plain text parts: nothing from the index is rendered as HTML. */
function Parts({ parts }: { parts: TextPart[] }) {
  return (
    <>
      {parts.map((p, i) =>
        p.hit ? (
          <mark key={i} className="bg-transparent font-medium text-[#00ff88]">
            {p.text}
          </mark>
        ) : (
          <span key={i}>{p.text}</span>
        ),
      )}
    </>
  );
}

interface ShownAnswer extends PaletteAnswer {
  query: string;
}

function isTextField(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName);
}

export function DocSearch() {
  const entries: DocsSearchEntry[] = ENTRIES;
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  // The row the reader moved to (arrow keys or pointer) since they last typed, by key. It stays
  // highlighted when an answer lands with it, so Enter opens what they chose; else the top row.
  const [chosen, setChosen] = useState<string | null>(null);
  // Headband's latest answer, tagged with the query it was for. Shown only while that exact
  // query is typed: an answer for an earlier query is never shown or opened.
  const [answer, setAnswer] = useState<ShownAnswer | null>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const returnFocus = useRef<HTMLElement | null>(null);
  const router = useRouter();
  const pathname = usePathname();
  const client = docsSearchClient();
  const q = query.trim();

  // Open on a button's event and on the shortcuts. Opening starts clean and wakes the engine
  // behind the docs index, so the first search does not wait for it.
  useEffect(() => {
    const show = () => {
      // Where focus goes back to on close: what had it before the dialog, never the dialog's own
      // field (Cmd K pressed again while it is open).
      const active = document.activeElement;
      if (!(active instanceof Element && active.closest("[data-docs-search-dialog]"))) {
        returnFocus.current = active instanceof HTMLElement ? active : null;
      }
      setQuery("");
      setChosen(null);
      setAnswer(null);
      setOpen(true);
      // Already open (Cmd K again): back to the query field. A first open focuses it on mount.
      inputRef.current?.focus();
      client?.warmOnFocus(DOCS_SEARCH_INDEX);
    };
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        show();
      } else if (e.key === "/" && !e.metaKey && !e.ctrlKey && !e.altKey && !isTextField(e.target)) {
        e.preventDefault();
        show();
      }
    };
    window.addEventListener(OPEN_EVENT, show);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener(OPEN_EVENT, show);
      window.removeEventListener("keydown", onKey);
    };
  }, [client]);

  // The page behind does not scroll while the dialog is open.
  useEffect(() => {
    if (!open) return;
    const before = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      document.body.style.overflow = before;
    };
  }, [open]);

  // One search per typing pause. An answer for a query no longer typed is dropped.
  const latest = useRef("");
  useEffect(() => {
    latest.current = q;
    if (!open || !q || !client) return;
    const send = setTimeout(() => {
      void searchDocs({ query: q, entries, client }).then((a) => {
        if (latest.current !== q) return;
        setAnswer({ ...a, query: q });
      });
    }, SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(send);
  }, [open, q, entries, client]);

  const titles = useMemo(() => titleResults(entries, q), [entries, q]);
  // What the list shows: Headband's answer for exactly this query. Otherwise the title filter
  // for this query: no key, an empty query, a search on its way, a failed search, or no hits.
  // An answer for any other query, even one this query extends, is never shown or opened.
  let shown: PaletteResult[] = titles;
  let fromHeadband = false;
  let degraded = false;
  if (client && q && answer?.query === q) {
    shown = answer.results;
    fromHeadband = answer.source === "headband";
    degraded = answer.reason === "failed";
  }
  const activeIndex = chosen ? Math.max(shown.findIndex((r) => r.key === chosen), 0) : 0;
  const moveTo = (i: number) => setChosen(shown[i]?.key ?? null);

  // Keep the active result in view as the arrow keys move it.
  useEffect(() => {
    listRef.current?.querySelector<HTMLElement>(`[data-index="${activeIndex}"]`)?.scrollIntoView({ block: "nearest" });
  }, [activeIndex]);

  const close = () => {
    setOpen(false);
    returnFocus.current?.focus();
  };

  const select = (result: PaletteResult, position: number) => {
    if (client && result.docId && answer?.query === q && answer.queryId) {
      void client
        .trackClick({
          index: DOCS_SEARCH_INDEX,
          docId: result.docId,
          queryId: answer.queryId,
          position,
          sessionId: browserSessionId(),
        })
        .catch(() => undefined);
    }
    setOpen(false);
    const href = resultHref(result);
    const target = result.anchor ? document.getElementById(result.anchor) : null;
    if (pathname === resultHref({ page: result.page, anchor: "" }) && (target || !result.anchor)) {
      // Same page: a history entry (Back returns to where the reader was), then scroll there
      // (scroll padding keeps it clear of the header), even when the address already ends in
      // that anchor. Focus moves to the heading, so the next Tab starts from it.
      window.history.pushState(null, "", href);
      if (target) {
        target.scrollIntoView();
        if (!target.hasAttribute("tabindex")) target.setAttribute("tabindex", "-1");
        target.focus({ preventScroll: true });
      } else {
        window.scrollTo({ top: 0 });
      }
      return;
    }
    router.push(href);
  };

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-[70] flex items-start justify-center px-4 pt-[12vh]"
      role="dialog"
      data-docs-search-dialog
      aria-modal="true"
      aria-label="Search docs"
      onKeyDown={(e) => {
        // The query field is the dialog's only stop: Tab stays in it. Escape closes from anywhere
        // in the dialog, even after a click moved focus off the field.
        if (e.key === "Tab") {
          e.preventDefault();
          inputRef.current?.focus();
        } else if (e.key === "Escape") {
          e.preventDefault();
          close();
        }
      }}
    >
      <div aria-hidden="true" className="absolute inset-0 bg-black/70 backdrop-blur-sm" onClick={close} />
      <div
        className="relative flex max-h-[70vh] w-full max-w-[36rem] flex-col overflow-hidden rounded-xl border border-[#1a1a2e] bg-[#0d0d14] shadow-2xl font-[family-name:var(--font-geist-sans)]"
        // A click anywhere in the panel keeps focus in the query field, so the keys keep working.
        onMouseDown={(e) => {
          if (e.target !== inputRef.current) e.preventDefault();
        }}
      >
        <div className="flex items-center gap-3 border-b border-[#1a1a2e] px-4">
          <SearchIcon className="h-4 w-4 shrink-0 text-gray-500" />
          <input
            ref={inputRef}
            data-docs-search-input
            autoFocus
            type="search"
            role="combobox"
            aria-expanded={shown.length > 0}
            aria-controls="docs-search-results"
            aria-activedescendant={shown.length > 0 ? `docs-search-option-${activeIndex}` : undefined}
            aria-autocomplete="list"
            aria-label="Search docs"
            placeholder="Search docs"
            autoComplete="off"
            spellCheck={false}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setChosen(null);
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown") {
                e.preventDefault();
                moveTo(Math.min(activeIndex + 1, shown.length - 1));
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                moveTo(Math.max(activeIndex - 1, 0));
              } else if (e.key === "Enter" && shown[activeIndex]) {
                e.preventDefault();
                select(shown[activeIndex], activeIndex + 1);
              }
            }}
            className="h-14 min-w-0 flex-1 bg-transparent text-base text-white outline-none placeholder:text-gray-500 [&::-webkit-search-cancel-button]:hidden"
          />
          <kbd className="shrink-0 rounded border border-[#1a1a2e] px-1.5 py-0.5 text-xs text-gray-500 font-[family-name:var(--font-geist-mono)]">
            Esc
          </kbd>
        </div>

        <ul
          ref={listRef}
          id="docs-search-results"
          role="listbox"
          aria-label="Docs search results"
          data-docs-search-client={client ? "on" : "off"}
          data-docs-search-source={fromHeadband ? "headband" : "titles"}
          className="min-h-0 flex-1 overflow-y-auto p-2"
        >
          {shown.map((r, i) => (
            <li
              key={r.key}
              id={`docs-search-option-${i}`}
              role="option"
              aria-selected={i === activeIndex}
              data-index={i}
              data-href={resultHref(r)}
              onMouseMove={() => {
                if (i !== activeIndex) moveTo(i);
              }}
              onClick={() => select(r, i + 1)}
              className="cursor-pointer rounded-md px-3 py-2.5 aria-selected:bg-[#16162a]"
            >
              <span className="block truncate text-[0.9375rem] text-white">
                {r.titleParts ? <Parts parts={r.titleParts} /> : r.title}
              </span>
              <span className="mt-0.5 block truncate text-[0.8125rem] text-gray-500">
                {r.subtitle}
                {r.snippet && (
                  <>
                    <span aria-hidden="true" className="mx-1.5">
                      ·
                    </span>
                    <Parts parts={r.snippet} />
                  </>
                )}
              </span>
            </li>
          ))}
        </ul>

        {shown.length === 0 && (
          <p className="px-5 pb-6 pt-2 text-[0.9375rem] text-gray-400">No docs match &ldquo;{q}&rdquo;.</p>
        )}
        {degraded && (
          <p className="border-t border-[#1a1a2e] px-5 py-2.5 text-[0.8125rem] text-gray-500">
            Full-text search did not answer, so these are titles only.
          </p>
        )}
        <div className="flex items-center gap-4 border-t border-[#1a1a2e] px-5 py-2.5 text-xs text-gray-500">
          <span>
            <kbd className="font-[family-name:var(--font-geist-mono)]">↑↓</kbd> to move, <kbd className="font-[family-name:var(--font-geist-mono)]">Enter</kbd> to open
          </span>
          {fromHeadband && <span className="ml-auto">Search by Headband</span>}
        </div>
      </div>
    </div>
  );
}
