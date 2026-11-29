import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {spawnSync} from 'node:child_process';
import test from 'node:test';
import {convertRow} from './parse.mjs';
import {rawOrders} from './generate.mjs';
import {convertLine, convertRequest, DEFAULT_RATES} from './oracle.mjs';

const fixture = name => new URL(`../fixtures/${name}`, import.meta.url);
const jsonLines = name => readFileSync(fixture(name), 'utf8').trimEnd().split('\n').map(JSON.parse);
const edges = jsonLines('edges.jsonl');
const expected = jsonLines('edges.expected.jsonl');
const invalid = jsonLines('invalid-transport.jsonl');
const oraclePath = fileURLToPath(new URL('./oracle.mjs', import.meta.url));
const generatePath = fileURLToPath(new URL('./generate.mjs', import.meta.url));
const run = (input, args = []) => spawnSync(process.execPath, [oraclePath, ...args], {input, encoding: 'utf8'});

test('frozen pure converter is byte-identical to the recorded source hash', () => {
  const provenance = JSON.parse(readFileSync(new URL('./provenance.json', import.meta.url)));
  const source = readFileSync(new URL('./parse.mjs', import.meta.url));
  assert.equal(createHash('sha256').update(source).digest('hex'), provenance.sources['examples/orders-etl/tasks/parse.mjs'].sha256);
});

test('all synthetic edge rows match committed exact golden results', () => {
  assert.equal(edges.length, expected.length);
  assert.equal(edges.length, 152);
  for (const [i, request] of edges.entries()) assert.deepEqual(convertRequest(request), expected[i], request.case);
});

test('every business rejection reason keeps the source precedence', () => {
  for (const reason of ['unknown_currency', 'bad_quantity', 'bad_amount', 'bad_date', 'missing_store', 'bad_sku']) {
    const field = {unknown_currency: 'currency', bad_quantity: 'qty', bad_amount: 'amount', bad_date: 'ordered_at', missing_store: 'store', bad_sku: 'sku'}[reason];
    assert.deepEqual(convertRequest(edges.find(row => row.case === `precedence-${field}`)), {rejected: reason});
  }
});

test('JavaScript whitespace differs from Unicode White_Space at BOM and NEL', () => {
  const result = name => convertRequest(edges.find(row => row.case === name));
  assert.equal(result('whitespace-all-0').ok.store, 'red-hook'); // BOM is JS whitespace.
  assert.deepEqual(result('whitespace-all-3'), {rejected: 'unknown_currency'}); // NEL is not.
  assert.equal(result('store-11').ok.store, '\u0085');
  assert.deepEqual(result('store-12'), {rejected: 'missing_store'});
});

test('case conversion retains expansion, final sigma, and supplementary mappings', () => {
  const result = name => convertRequest(edges.find(row => row.case === name)).ok;
  assert.equal(result('store-2').store, 'οδος');
  assert.equal(result('store-4').store, 'οσα');
  assert.equal(result('store-5').store, 'ος\u0301');
  assert.equal(result('store-6').store, 'i\u0307stanbul');
  assert.equal(result('store-17').store, '𐐨');
  assert.equal(result('uppercase-expansion').currency, 'SS');
});

test('rates and JS half-cent rounding use the original floating-point expression', () => {
  const result = name => convertRequest(edges.find(row => row.case === name)).ok.total_usd_cents;
  assert.equal(result('half-cent'), 1);
  assert.equal(result('below-half-cent'), 0);
  assert.equal(result('above-half-cent'), 1);
  assert.equal(result('zero-rate'), 0);
  assert.equal(result('arbitrary-code'), 3704);
  assert.equal(result('large-total'), 999899990001000);
});

test('all malformed transport fixtures throw, not business-reject or coerce', () => {
  assert.equal(invalid.length, 76);
  for (const row of invalid) assert.throws(() => convertLine(row.input), undefined, row.case);
});

test('NDJSON accepts a file or stdin, CRLF, and a final line without newline', () => {
  const golden = readFileSync(fixture('edges.expected.jsonl'), 'utf8');
  const fromFile = run(undefined, [fileURLToPath(fixture('edges.jsonl'))]);
  assert.equal(fromFile.status, 0, fromFile.stderr);
  assert.equal(fromFile.stdout, golden);
  assert.equal(fromFile.stderr, '');
  const stdin = run(edges.slice(0, 2).map(JSON.stringify).join('\r\n'));
  assert.equal(stdin.status, 0, stdin.stderr);
  assert.deepEqual(stdin.stdout.trimEnd().split('\n').map(JSON.parse), expected.slice(0, 2));
});

test('row rejection is successful; malformed transport fails on stderr', () => {
  const row = edges.find(row => row.case === 'empty-rates');
  const rejected = run(JSON.stringify(row));
  assert.equal(rejected.status, 0, rejected.stderr);
  assert.equal(rejected.stdout, '{"rejected":"unknown_currency"}\n');
  const failed = run(JSON.stringify(row) + '\n' + invalid[0].input + '\n' + JSON.stringify(row));
  assert.equal(failed.status, 1);
  assert.equal(failed.stdout, rejected.stdout); // No fabricated output for bad/later rows.
  assert.match(failed.stderr, /^oracle: line 2:/);
  const badBytes = run(Buffer.from([0xff, 0x0a]));
  assert.equal(badBytes.status, 1);
  assert.equal(badBytes.stdout, '');
});

test('missing file and invalid CLI arguments are operational failures', () => {
  assert.equal(run(undefined, ['/this-file-does-not-exist/orders.jsonl']).status, 1);
  assert.equal(run(undefined, ['one', 'two']).status, 1);
  assert.equal(run('').status, 0);
  assert.equal(run('\n').status, 1);
});

test('line and container limits match the native supported transport', () => {
  const request = edges[0];
  const encoded = JSON.stringify(request);
  assert.doesNotThrow(() => convertLine(encoded + ' '.repeat(65536 - Buffer.byteLength(encoded))));
  assert.throws(() => convertLine(encoded + ' '.repeat(65537 - Buffer.byteLength(encoded))));
  let nested = 0;
  for (let i = 0; i < 31; i++) nested = [nested];
  assert.doesNotThrow(() => convertRequest({...request, ignored: nested}));
  assert.throws(() => convertRequest({...request, ignored: [nested]}));
  assert.throws(() => convertLine(encoded.slice(0, -1) + ',"ignored":"\\u0000","ignored":"safe"}'));
  assert.throws(() => convertLine(encoded.slice(0, -1) + ',"ignored":"\\ud800","ignored":"safe"}'));
  assert.doesNotThrow(() => convertLine(encoded.slice(0, -1) + ',"ignored":"\\\\u0000"}'));
  assert.throws(() => convertLine(encoded.slice(0, -1) + ',"ignored":1e309}'));
  assert.throws(() => convertLine(encoded.slice(0, -1) + ',"ignored":1e309,"ignored":0}'));
  assert.doesNotThrow(() => convertLine(encoded.slice(0, -1) + ',"ignored":1e-400}'));
});

test('seeded generator repeats, differs across seeds, and CLI emits envelopes', () => {
  const first = [...rawOrders(2000, 7)];
  assert.deepEqual([...rawOrders(2000, 7)], first);
  assert.notDeepEqual([...rawOrders(2000, 8)], first);
  const result = spawnSync(process.execPath, [generatePath, '3', '42'], {encoding: 'utf8'});
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.stdout.trimEnd().split('\n').map(JSON.parse), [...rawOrders(3, 42)].map(raw => ({raw})));
  assert.equal(spawnSync(process.execPath, [generatePath, '0']).status, 1);
  assert.equal(spawnSync(process.execPath, [generatePath, '2', 'bad']).status, 1);
});

test('100000 seed-42 rows retain the original pinned totals and rejection mix', () => {
  const totals = {orders: 0, rejects: 0, cents: 0, units: 0, reasons: {}};
  for (const raw of rawOrders(100_000, 42)) {
    const result = convertRow(raw, DEFAULT_RATES);
    if (result.ok) {
      totals.orders++;
      totals.cents += result.ok.total_usd_cents;
      totals.units += result.ok.qty;
    } else {
      totals.rejects++;
      totals.reasons[result.rejected] = (totals.reasons[result.rejected] ?? 0) + 1;
    }
  }
  assert.deepEqual(totals, {
    orders: 94938, rejects: 5062, cents: 730814283, units: 332611,
    reasons: {bad_date: 1528, bad_amount: 1025, bad_quantity: 1017, unknown_currency: 985, bad_sku: 507},
  });
});
