/**
 * Build time only: where `next build` left each prerendered page's HTML. The
 * layout depends on how the build ran:
 *
 * - a plain build: `.next/server/app/docs/cli.html`
 * - a build with a deployment adapter, which is how Vercel builds (Next reads
 *   NEXT_ADAPTER_PATH, and the log says "Running onBuildComplete from Vercel"):
 *   `.next/server/route-cache/APP_PAGE/<hash of the source route>/$/docs/cli.html`
 *
 * Both are read by route path ("/docs/cli"), so the docs search sync works on
 * either.
 */
import { readdirSync, statSync } from "node:fs";
import path from "node:path";

/**
 * The route path a built HTML file serves, or null for a file that is not a page.
 *
 * @param {string} relativePath a path under `.next/server`
 * @returns {string | null}
 */
export function routeOfBuiltHtml(relativePath) {
  const rel = relativePath.split(path.sep).join("/");
  if (!rel.endsWith(".html")) return null;
  const route = rel.slice(0, -".html".length);
  // The adapter layout: everything after the route cache's `$` is the route.
  const cached = route.indexOf("/$/");
  if (cached >= 0) return route.slice(cached + 2);
  if (route.startsWith("app/")) return route.slice("app".length);
  return null;
}

/**
 * Every prerendered page under a build's server directory, by route path.
 * When one route has two files (a stale one beside a new one), the newer
 * file wins.
 *
 * @param {string} serverDir
 * @returns {Map<string, string>} route path to file
 */
export function builtHtmlPages(serverDir) {
  /** @type {Map<string, { file: string, mtime: number }>} */
  const pages = new Map();
  /** @param {string} dir */
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
        continue;
      }
      const route = routeOfBuiltHtml(path.relative(serverDir, full));
      if (!route) continue;
      const mtime = statSync(full).mtimeMs;
      const seen = pages.get(route);
      if (!seen || mtime > seen.mtime) pages.set(route, { file: full, mtime });
    }
  };
  walk(serverDir);
  return new Map([...pages].map(([route, { file }]) => [route, file]));
}
