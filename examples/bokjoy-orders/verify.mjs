// Full-row correctness gate. No database, packages, or production service calls.
import assert from 'node:assert/strict';
import {createReadStream, openSync, closeSync, writeSync, mkdtempSync, readFileSync, writeFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {spawnSync} from 'node:child_process';
import {rawOrders} from './reference/generate.mjs';
import {convertLine} from './reference/oracle.mjs';

const directory = fileURLToPath(new URL('.', import.meta.url));
const root = resolve(directory, '../..');
const compiler = resolve(process.argv[2] ?? join(root, 'turbo/target/release/turbolang'));
if (process.argv.length > 3) throw new Error('usage: node verify.mjs [compiler-path]');
const temporary = mkdtempSync(join(tmpdir(), 'bokjoy-orders-verify-'));
const main = join(directory, 'main.tb');
const native = join(temporary, 'orders');
let assertions = 0;

function command(program, args, output, success = true) {
  const fd = output ? openSync(output, 'w') : undefined;
  let result;
  try {
    result = spawnSync(program, args, {
      cwd: root, stdio: ['ignore', fd ?? 'pipe', 'pipe'], encoding: 'utf8',
      timeout: 300_000, maxBuffer: 2 * 1024 * 1024,
    });
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
  if (result.error) throw result.error;
  if (success) assert.equal(result.status, 0, `${program} ${args.join(' ')}\n${result.stderr}`);
  else {
    assert.notEqual(result.status, 0, `invalid request unexpectedly succeeded: ${args.join(' ')}`);
    assert.ok(result.stderr.length > 0, 'operational failure must diagnose on stderr');
  }
  assertions++;
  return result;
}

function generated(count, seed) {
  const path = join(temporary, `seed-${seed}-${count}.jsonl`);
  const fd = openSync(path, 'w');
  try {
    let chunk = '';
    let size = 0;
    for (const raw of rawOrders(count, seed)) {
      chunk += JSON.stringify({raw}) + '\n';
      if (++size % 1000 === 0) { writeSync(fd, chunk); chunk = ''; }
    }
    if (chunk) writeSync(fd, chunk);
  } finally { closeSync(fd); }
  return path;
}

async function* lines(path) {
  // NDJSON frames on LF only. readline can also treat Unicode line separators
  // as boundaries even though U+2028 is legal inside a JSON string.
  const input = createReadStream(path, {encoding: 'utf8'});
  let pending = '';
  try {
    for await (const chunk of input) {
      pending += chunk;
      let end;
      while ((end = pending.indexOf('\n')) >= 0) {
        yield pending.slice(0, end);
        pending = pending.slice(end + 1);
      }
    }
    if (pending !== '') yield pending;
  } finally { input.destroy(); }
}

async function compare(input, output, goldenPath) {
  const actual = lines(output)[Symbol.asyncIterator]();
  const golden = goldenPath ? lines(goldenPath)[Symbol.asyncIterator]() : null;
  const totals = {rows: 0, orders: 0, rejects: 0, units: 0, cents: 0};
  for await (const line of lines(input)) {
    const expected = convertLine(line);
    const next = await actual.next();
    assert.equal(next.done, false, `missing output row ${totals.rows + 1}`);
    assert.deepEqual(JSON.parse(next.value), expected, `output row ${totals.rows + 1}`);
    if (golden) {
      const frozen = await golden.next();
      assert.equal(frozen.done, false);
      assert.deepEqual(expected, JSON.parse(frozen.value), `frozen edge row ${totals.rows + 1}`);
    }
    totals.rows++;
    if (expected.ok) {
      totals.orders++;
      totals.units += expected.ok.qty;
      totals.cents += expected.ok.total_usd_cents;
    } else totals.rejects++;
  }
  assert.equal((await actual.next()).done, true, 'extra output rows');
  if (golden) assert.equal((await golden.next()).done, true);
  assertions += totals.rows;
  return totals;
}

try {
  command(compiler, ['--edition', '2027', 'build', main, '-o', native]);
  const edges = join(directory, 'fixtures/edges.jsonl');
  const frozen = join(directory, 'fixtures/edges.expected.jsonl');
  const output = join(temporary, 'output.jsonl');
  const summaries = [];
  for (const [name, input, golden] of [
    ['edges', edges, frozen], ['seed42-1000', generated(1000, 42), undefined],
  ]) {
    command(compiler, ['--edition', '2027', 'run', main, input], output);
    summaries.push({mode: 'JIT', name, ...await compare(input, output, golden)});
  }
  for (const [name, input, golden] of [
    ['edges', edges, frozen], ['seed42-100000', generated(100000, 42), undefined],
    ['seed7-1000', generated(1000, 7), undefined], ['seed8-1000', generated(1000, 8), undefined],
  ]) {
    command(native, [input], output);
    const totals = await compare(input, output, golden);
    if (name === 'seed42-100000') assert.deepEqual(totals, {rows: 100000, orders: 94938, rejects: 5062, units: 332611, cents: 730814283});
    summaries.push({mode: 'AOT', name, ...totals});
  }
  const invalid = readFileSync(join(directory, 'fixtures/invalid-transport.jsonl'), 'utf8').trimEnd().split('\n').map(JSON.parse);
  const sample = readFileSync(edges, 'utf8').split('\n')[0];
  let nested = '0';
  for (let i = 0; i < 32; i++) nested = `[${nested}]`;
  invalid.push(
    {case: 'raw-NUL', input: sample + '\0'},
    {case: 'invalid-UTF8', input: Buffer.from([0xff, 0x0a])},
    {case: 'trailing-garbage', input: sample + ' garbage'},
    {case: 'oversize-line', input: sample + ' '.repeat(65537)},
    {case: 'overdeep-container', input: sample.slice(0, -1) + ',"ignored":' + nested + '}'},
    {case: 'overwritten-NUL', input: sample.slice(0, -1) + ',"ignored":"\\u0000","ignored":"safe"}'},
    {case: 'overwritten-surrogate', input: sample.slice(0, -1) + ',"ignored":"\\ud800","ignored":"safe"}'},
    {case: 'overwritten-overdepth', input: sample.slice(0, -1) + ',"ignored":' + nested + ',"ignored":0}'},
    {case: 'ignored-infinite', input: sample.slice(0, -1) + ',"ignored":1e309}'},
    {case: 'overwritten-infinite', input: sample.slice(0, -1) + ',"ignored":1e309,"ignored":0}'},
  );
  const invalidPath = join(temporary, 'invalid.jsonl');
  for (const row of invalid) {
    writeFileSync(invalidPath, Buffer.isBuffer(row.input) ? row.input : row.input + '\n');
    try { command(native, [invalidPath], output, false); }
    catch (error) { throw new Error(`${row.case}: ${error.message}`, {cause: error}); }
  }
  command(native, [], output, false);
  command(native, [edges, edges], output, false);
  command(native, [join(temporary, 'missing.jsonl')], output, false);
  const empty = join(temporary, 'empty.jsonl');
  writeFileSync(empty, '');
  command(native, [empty], output);
  assert.equal(readFileSync(output, 'utf8'), '');
  const framing = join(temporary, 'framing.jsonl');
  writeFileSync(framing, sample + '\r\n' + sample);
  command(native, [framing], output);
  assert.equal((await compare(framing, output)).rows, 2);
  let atLimit = '0';
  for (let i = 0; i < 31; i++) atLimit = `[${atLimit}]`;
  const depthLimit = sample.slice(0, -1) + ',"ignored":' + atLimit + '}';
  const underflow = sample.slice(0, -1) + ',"rates":\{"USD":1e-400\},"ignored":1e-400}';
  writeFileSync(framing, depthLimit + '\n' + underflow + '\n' + sample + ' '.repeat(65536 - Buffer.byteLength(sample)));
  command(native, [framing], output);
  assert.equal((await compare(framing, output)).rows, 3);
  process.stdout.write(JSON.stringify({status: 'passed', compiler, assertions, malformedCases: invalid.length, summaries}, null, 2) + '\n');
} catch (error) {
  process.stderr.write(`verify: ${error.stack ?? error.message}\n`);
  process.exitCode = 1;
} finally {
  rmSync(temporary, {recursive: true, force: true});
}
