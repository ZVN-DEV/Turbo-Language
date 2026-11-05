import {once} from 'node:events';
import {readFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
import {convertRow} from './parse.mjs';

export const DEFAULT_RATES = Object.freeze({USD: 1, EUR: 1.08, GBP: 1.27});
const TEXT_FIELDS = ['ordered_at', 'store', 'sku', 'qty', 'amount', 'currency'];
const object = value => value !== null && typeof value === 'object' && !Array.isArray(value);

// Native strings are NUL-free UTF-8; reject these transport violations before
// calling the frozen converter (which intentionally retains its JS coercions).
function validateStrings(value, depth = 0) {
  if (typeof value === 'number' && !Number.isFinite(value)) {
    throw new Error('JSON numbers must be finite');
  } else if (typeof value === 'string') {
    if (value.includes('\0') || /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/u.test(value)) {
      throw new Error('strings must be NUL-free Unicode scalar text');
    }
  } else if (value !== null && typeof value === 'object') {
    if (depth >= 32) throw new Error('request nesting exceeds 32 containers');
    for (const [key, child] of Object.entries(value)) {
      validateStrings(key, depth + 1);
      validateStrings(child, depth + 1);
    }
  }
}

export function convertRequest(request) {
  validateStrings(request);
  if (!object(request) || !object(request.raw)) throw new Error('request.raw must be an object');
  const {raw} = request;
  if (!Number.isSafeInteger(raw.id) || raw.id < 1) throw new Error('raw.id must be a positive safe integer');
  for (const field of TEXT_FIELDS) {
    if (raw[field] !== undefined && raw[field] !== null && typeof raw[field] !== 'string') {
      throw new Error(`raw.${field} must be a string, null, or missing`);
    }
  }
  const rates = Object.hasOwn(request, 'rates') ? request.rates : DEFAULT_RATES;
  if (!object(rates)) throw new Error('rates must be a dictionary');
  for (const rate of Object.values(rates)) {
    if (typeof rate !== 'number' || !Number.isFinite(rate) || rate < 0 || rate > 1000) {
      throw new Error('rates must contain finite numbers in 0..1000');
    }
  }
  const result = convertRow(raw, rates);
  if (result.ok && !Number.isFinite(result.ok.total_usd_cents)) {
    throw new Error('conversion total is outside finite JSON number range');
  }
  return result;
}

export function convertLine(line) {
  if (Buffer.byteLength(line, 'utf8') > 65536) throw new Error('request exceeds 65536 bytes');
  // Validate every lexical string/container, including values later overwritten
  // by duplicate object keys. JSON.parse alone discards those earlier values.
  const string = /"(?:[^"\\]|\\.)*"/gsy;
  const number = /-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/gy;
  let depth = 0;
  for (let index = 0; index < line.length; index++) {
    if (line[index] === '"') {
      string.lastIndex = index;
      const match = string.exec(line);
      if (!match) throw new Error('unterminated JSON string');
      validateStrings(JSON.parse(match[0]));
      index = string.lastIndex - 1;
    } else if (line[index] === '-' || (line[index] >= '0' && line[index] <= '9')) {
      number.lastIndex = index;
      const match = number.exec(line);
      if (match) {
        validateStrings(Number(match[0]));
        index = number.lastIndex - 1;
      }
    } else if (line[index] === '{' || line[index] === '[') {
      if (++depth > 32) throw new Error('request nesting exceeds 32 containers');
    } else if (line[index] === '}' || line[index] === ']') depth--;
  }
  return convertRequest(JSON.parse(line));
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  let lineNumber = 0;
  try {
    if (process.argv.length > 3) throw new Error('usage: node oracle.mjs [input.jsonl|-]');
    const path = process.argv[2];
    const bytes = readFileSync(!path || path === '-' ? 0 : path);
    if (bytes.length > 67108864) throw new Error('batch exceeds 64 MiB');
    const text = new TextDecoder('utf-8', {fatal: true, ignoreBOM: true}).decode(bytes);
    const lines = text.split('\n');
    if (lines.at(-1) === '') lines.pop();
    for (const line of lines) {
      lineNumber++;
      const output = JSON.stringify(convertLine(line));
      if (!process.stdout.write(`${output}\n`)) await once(process.stdout, 'drain');
    }
  } catch (error) {
    process.stderr.write(`oracle: line ${lineNumber}: ${error.message}\n`);
    process.exitCode = 1;
  }
}
