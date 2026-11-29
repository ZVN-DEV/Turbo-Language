// Turns one messy point-of-sale export row into a clean order, or a reason it
// cannot be one. Pure functions, so test/parse.test.mjs runs them without a
// database or Bok Joy.

const STORE_SPACES = /\s+/g;
const ISO = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})Z$/;
const US = /^(\d{2})\/(\d{2})\/(\d{4}) (\d{2}):(\d{2})$/;
const EPOCH = /^\d{10}$/;
const SKU = /^(?:sku[\s-]*)?0*(\d{1,5})$/i;
const DOLLARS = /^\$?(\d{1,6})\.(\d{2})$/;
const CENTS = /^(\d{1,8})c$/;
const COMMA = /^(\d{1,6}),(\d{2})$/;

export class Rejected extends Error {
  constructor(reason) {
    super(reason);
    this.reason = reason;
  }
}

/**
 * The UTC instant these fields name exactly. Date.UTC quietly rolls what is
 * out of range into the next unit (February 30 is March 2, 13:99 is 14:39)
 * and reads years 0 to 99 as 1900 to 1999, so a real instant is one whose
 * fields all read back unchanged.
 */
function exactUtc(year, month, day, hour, minute, second) {
  const fields = [year, month, day, hour, minute, second].map(Number);
  const date = new Date(Date.UTC(fields[0], fields[1] - 1, ...fields.slice(2)));
  const back = [date.getUTCFullYear(), date.getUTCMonth() + 1, date.getUTCDate(),
    date.getUTCHours(), date.getUTCMinutes(), date.getUTCSeconds()];
  if (back.some((value, i) => value !== fields[i])) throw new Rejected('bad_date');
  return date;
}

/** A timestamp in any of the three export formats, as an ISO string in UTC. */
export function parseOrderedAt(text) {
  const value = String(text ?? '').trim();
  let match;
  let date;
  if ((match = value.match(ISO))) {
    const [, year, month, day, hour, minute, second] = match;
    date = exactUtc(year, month, day, hour, minute, second);
  } else if ((match = value.match(US))) {
    const [, month, day, year, hour, minute] = match;
    date = exactUtc(year, month, day, hour, minute, 0);
  } else if (EPOCH.test(value)) {
    date = new Date(Number(value) * 1000);
  } else {
    throw new Rejected('bad_date');
  }
  return date.toISOString();
}

/** "  Brooklyn Heights " and "BROOKLYN HEIGHTS" are the store brooklyn-heights. */
export function normalizeStore(text) {
  const slug = String(text ?? '').trim().toLowerCase().replace(STORE_SPACES, '-');
  if (!slug) throw new Rejected('missing_store');
  return slug;
}

/** "SKU-00123", "sku 123" and "123" are the SKU SKU-00123. */
export function normalizeSku(text) {
  const match = String(text ?? '').trim().match(SKU);
  if (!match) throw new Rejected('bad_sku');
  return `SKU-${match[1].padStart(5, '0')}`;
}

export function parseQuantity(text) {
  const value = String(text ?? '').trim();
  if (!/^\d{1,4}$/.test(value)) throw new Rejected('bad_quantity');
  const qty = Number(value);
  if (qty < 1) throw new Rejected('bad_quantity');
  return qty;
}

/** "$12.34", "12.34", "1234c" and "12,34" are all 1234 cents. */
export function parseCents(text) {
  const value = String(text ?? '').trim();
  let match;
  if ((match = value.match(DOLLARS)) || (match = value.match(COMMA))) return Number(match[1]) * 100 + Number(match[2]);
  if ((match = value.match(CENTS))) return Number(match[1]);
  throw new Rejected('bad_amount');
}

export function parseCurrency(text, rates) {
  const code = String(text ?? '').trim().toUpperCase();
  if (!Object.hasOwn(rates, code)) throw new Rejected('unknown_currency');
  return code;
}

/**
 * One raw row to {ok: order} or {rejected: reason}. `rates` maps a currency
 * code to US dollars per unit, from the fx_rates table.
 */
export function convertRow(raw, rates) {
  try {
    const currency = parseCurrency(raw.currency, rates);
    const qty = parseQuantity(raw.qty);
    const unitCents = parseCents(raw.amount);
    return {
      ok: {
        raw_id: raw.id,
        ordered_at: parseOrderedAt(raw.ordered_at),
        store: normalizeStore(raw.store),
        sku: normalizeSku(raw.sku),
        qty,
        unit_cents: unitCents,
        currency,
        total_usd_cents: Math.round(qty * unitCents * rates[currency]),
      },
    };
  } catch (error) {
    if (error instanceof Rejected) return {rejected: error.reason};
    throw error;
  }
}
