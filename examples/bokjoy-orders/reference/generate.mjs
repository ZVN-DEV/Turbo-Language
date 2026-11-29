// Extracted from Bok Joy tasks/seed.mjs. See provenance.json. No database imports.
import {once} from 'node:events';
import {pathToFileURL} from 'node:url';

const STORES = [
  'Brooklyn Heights', 'Park Slope', 'Williamsburg', 'Astoria', 'Harlem', 'Chelsea',
  'Hoboken', 'Jersey City', 'Long Island City', 'Bushwick', 'Tribeca', 'Red Hook',
];
const FIRST_DAY = Date.UTC(2026, 8, 1);
const DAY_MS = 86_400_000;

/** A small seeded random number generator (mulberry32), so seeds repeat. */
export function random(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const pad = (n, width = 2) => String(n).padStart(width, '0');

export function* rawOrders(count, seed) {
  const next = random(seed);
  const pick = list => list[Math.floor(next() * list.length)];
  for (let id = 1; id <= count; id++) {
    const at = new Date(FIRST_DAY + Math.floor(next() * 30 * DAY_MS / 1000) * 1000);
    const f = next();
    const ordered_at = f < 0.6 ? at.toISOString().replace('.000Z', 'Z')
      : f < 0.85 ? `${pad(at.getUTCMonth() + 1)}/${pad(at.getUTCDate())}/${at.getUTCFullYear()} ${pad(at.getUTCHours())}:${pad(at.getUTCMinutes())}`
      : f < 0.985 ? String(Math.floor(at.getTime() / 1000))
      : pick(['', 'yesterday', '2026-13-45T00:00:00Z', '02/31/2026 10:00']);

    const name = pick(STORES);
    const s = next();
    const store = s < 0.5 ? name : s < 0.7 ? name.toUpperCase() : s < 0.9 ? name.toLowerCase() : `  ${name.replace(' ', '  ')} `;

    const skuNumber = Math.floor(400 * next() ** 2) + 1;
    const k = next();
    const sku = k < 0.5 ? `SKU-${pad(skuNumber, 5)}` : k < 0.8 ? `sku ${skuNumber}` : k < 0.995 ? String(skuNumber) : 'SKU-??';

    const q = next();
    const qty = q < 0.99 ? String(1 + Math.floor(next() * 6)) : pick(['0', 'two', '-1']);

    const c = next();
    const currency = c < 0.7 ? 'USD' : c < 0.78 ? 'usd' : c < 0.9 ? 'EUR' : c < 0.99 ? 'GBP' : 'JPY';

    const cents = 299 + (skuNumber * 37) % 4700;
    const a = next();
    const dollars = `${Math.floor(cents / 100)}.${pad(cents % 100)}`;
    const amount = a < 0.01 ? 'N/A'
      : currency === 'EUR' && a < 0.6 ? dollars.replace('.', ',')
      : a < 0.45 ? `$${dollars}` : a < 0.75 ? dollars : `${cents}c`;

    yield {id, ordered_at, store, sku, qty, amount, currency};
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const [countText = '100000', seedText = '42', ...extra] = process.argv.slice(2);
    const count = Number(countText);
    const seed = Number(seedText);
    if (extra.length || !/^\d+$/.test(countText) || !Number.isSafeInteger(count) || count < 1 || count > 2_000_000
      || !/^-?\d+$/.test(seedText) || !Number.isSafeInteger(seed)) {
      throw new Error('usage: node generate.mjs [rows:1..2000000] [integer seed]');
    }
    for (const raw of rawOrders(count, seed)) {
      if (!process.stdout.write(`${JSON.stringify({raw})}\n`)) await once(process.stdout, 'drain');
    }
  } catch (error) {
    process.stderr.write(`${error.message}\n`);
    process.exitCode = 1;
  }
}
