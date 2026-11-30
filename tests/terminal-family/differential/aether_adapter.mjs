#!/usr/bin/env node
/**
 * Execute Aether's production pointer-selection adapter against real engine frames.
 *
 * stdin: JSONL {id,frame:{cols,rows:[[ {text,width},... ]],row_wrapped,
 *                       wrap_copy_ends,screen},
 *               selection:{start:[row,col],end:[row,col]}}
 * Bounds are half-open physical-cell coordinates. No text normalization or
 * expected-result substitution is performed here. Native clipboard delivery,
 * WebKit painting and the Rust wire encoder are separate acceptance layers.
 */
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import {pathToFileURL} from 'node:url';

function options(argv) {
  const result = {};
  for (let index = 0; index < argv.length; index++) {
    const arg = argv[index];
    if (arg === '--aether-checkout' && argv[index + 1]) result.checkout = argv[++index];
    else if (arg === '--self-test') result.selfTest = true;
    else if (arg === '--describe') result.describe = true;
    else if (arg === '--help' || arg === '-h') result.help = true;
    else throw new Error(`unknown or incomplete argument: ${arg}`);
  }
  return result;
}

function hash(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

function importedSources(root, entry) {
  const pending = [entry], sources = {};
  while (pending.length) {
    const relative = pending.pop();
    if (Object.hasOwn(sources, relative)) continue;
    const filename = path.resolve(root, relative);
    if (!filename.startsWith(root + path.sep)) throw new Error('import escapes checkout');
    const source = fs.readFileSync(filename);
    sources[relative] = hash(source);
    // The imported production modules use static, relative ESM imports. Record
    // the complete transitive module graph, not only the selectedText owner.
    for (const match of source.toString('utf8').matchAll(
      /(?:\bimport\s+(?:[^'";]+?\s+from\s+)?|\bexport\s+[^'";]+?\s+from\s+)['"](\.[^'"]+)['"]/g,
    )) {
      pending.push(path.relative(root, path.resolve(path.dirname(filename), match[1])));
    }
  }
  return Object.fromEntries(Object.entries(sources).sort(([a], [b]) => a.localeCompare(b)));
}

function frameFromInput(input) {
  if (!input || !Number.isInteger(input.cols) || input.cols < 1) throw new Error('invalid frame cols');
  const rows = Array.isArray(input.rows) ? input.rows : input.cells;
  if (!Array.isArray(rows) || !rows.length) throw new Error('frame rows must be a nonempty cell matrix');
  if (Number.isInteger(input.rows) && input.rows !== rows.length) throw new Error('frame row count mismatch');
  if (rows.length * input.cols > 1048576) throw new Error('frame exceeds adapter cell budget');
  for (const row of rows) {
    if (!Array.isArray(row) || row.length !== input.cols) throw new Error('nonrectangular frame');
    for (let col = 0; col < row.length; col++) {
      const cell = row[col];
      if (!cell || typeof cell.text !== 'string' || !cell.text.length ||
          /[\ud800-\udfff]/u.test(cell.text) || ![0, 1, 2].includes(cell.width)) {
        throw new Error('cell needs unchanged Unicode text and a physical width of 0, 1 or 2');
      }
      if (cell.width === 0 && (col === 0 || row[col - 1].width !== 2)) throw new Error('orphan wide continuation');
      if (cell.width === 2 && (col + 1 === row.length || row[col + 1].width !== 0)) throw new Error('wide lead without continuation');
    }
  }
  const wrapped = input.row_wrapped ?? input.wraps;
  if (!Array.isArray(wrapped) || wrapped.length !== rows.length || wrapped.some(x => typeof x !== 'boolean')) {
    throw new Error('row_wrapped must explicitly describe every input row');
  }
  const ends = input.wrap_copy_ends;
  if (ends != null && (!Array.isArray(ends) || ends.length !== rows.length || ends.some(
    (end, row) => end != null && (!Number.isInteger(end) || end < 0 || end > input.cols || !wrapped[row]),
  ))) throw new Error('invalid wrap_copy_ends');
  if (!['primary', 'alternate'].includes(input.screen)) throw new Error('frame needs an explicit screen');
  return {
    ...input,
    session: input.session ?? 'aether-differential',
    epoch: input.epoch ?? 1,
    layout: input.layout ?? 1,
    revision: input.revision ?? 1,
    rows,
    row_wrapped: wrapped,
  };
}

function halfOpenToDrag(frame, selection) {
  if (!selection || (selection.mode && !['stream', 'normal'].includes(selection.mode))) {
    throw new Error('only stream selections are supported by Aether pointer selection');
  }
  function offset(point) {
    if (!Array.isArray(point) || point.length !== 2 || point.some(x => !Number.isInteger(x))) {
      throw new Error('selection endpoint must be [row,col]');
    }
    const [row, col] = point;
    if (row < 0 || row > frame.rows.length || col < 0 || col > frame.cols ||
        (row === frame.rows.length && col !== 0)) throw new Error('selection endpoint outside frame');
    return row * frame.cols + col;
  }
  const first = offset(selection.start), last = offset(selection.end);
  if (first === last) throw new Error('empty half-open selection has no production pointer drag');
  const low = Math.min(first, last), high = Math.max(first, last) - 1;
  const point = index => [Math.floor(index / frame.cols), index % frame.cols];
  return first < last ? {start: point(low), end: point(high)} : {start: point(high), end: point(low)};
}

function copyThroughProduction(installTerminalSelection, request) {
  const frame = frameFromInput(request.frame);
  const applied = halfOpenToDrag(frame, request.selection);
  const handlers = new Map();
  let pointer = null;
  // Only DOM/event plumbing is supplied. Production code owns hit testing,
  // wide-cell snapping, wrap joining, copy endpoints and byte selection.
  const canvas = {
    addEventListener(name, handler) { handlers.set(name, handler); },
    setPointerCapture(id) { pointer = id; },
    hasPointerCapture(id) { return pointer === id; },
    releasePointerCapture() { pointer = null; },
    getBoundingClientRect() { return {left: 0, top: 0, width: frame.cols * 12, height: frame.rows.length * 24}; },
  };
  const adapter = installTerminalSelection({
    canvas,
    overlay: {replaceChildren() {}},
    document: {createElement: () => ({style: {}})},
    onFrame() {},
    onSelection() {},
  });
  const event = ([row, col], end) => ({
    isPrimary: true, pointerType: 'mouse', pointerId: 1, button: 0,
    clientX: (col + (end ? 0.75 : 0.25)) * 12,
    clientY: (row + 0.5) * 24,
    preventDefault() { this.defaultPrevented = true; },
  });
  adapter.present(frame, 1);
  handlers.get('pointerdown')(event(applied.start, false));
  handlers.get('pointerup')(event(applied.end, true));
  const snapshot = adapter.snapshot();
  if (!snapshot) throw new Error('production adapter did not complete the requested drag');
  const bytes = Buffer.from(snapshot.text, 'utf8');
  return {
    id: request.id,
    status: 'observed',
    copy_hex: bytes.toString('hex'),
    copy_utf8_bytes: bytes.length,
    request_selection: request.selection,
    request_coordinates: 'half-open physical cells',
    applied_selection: applied,
    applied_coordinates: 'inclusive physical pointer cells; production snaps wide continuations',
    scope: 'production Aether JS pointer-selection adapter; supplied engine frame; no native clipboard or wire encoder',
  };
}

function selfTest(installTerminalSelection) {
  const cells = text => [...text].map(text => ({text, width: 1}));
  const base = {cols: 4, rows: [cells('AB  '), cells('CD  ')], row_wrapped: [true, false],
    wrap_copy_ends: [2, null], screen: 'alternate'};
  const fixtures = [
    {name: 'certified-padding-joined', frame: base, selection: {start: [0, 0], end: [1, 2]}, expected: 'ABCD'},
    {name: 'same-row-padding-preserved', frame: base, selection: {start: [0, 0], end: [0, 4]}, expected: 'AB  '},
    {name: 'reverse-half-open', frame: base, selection: {start: [1, 2], end: [0, 0]}, expected: 'ABCD'},
    {name: 'row-boundary-exclusive', frame: base, selection: {start: [0, 0], end: [1, 0]}, expected: 'AB  '},
    {name: 'explicit-spaces-preserved', frame: {...base, wrap_copy_ends: [null, null]},
      selection: {start: [0, 0], end: [1, 2]}, expected: 'AB  CD'},
    {name: 'hard-break-preserved', frame: {...base, row_wrapped: [false, false], wrap_copy_ends: [null, null]},
      selection: {start: [0, 0], end: [1, 2]}, expected: 'AB  \nCD'},
    {name: 'one-cell-space', frame: base, selection: {start: [0, 2], end: [0, 3]}, expected: ' '},
    {name: 'combining-exact-bytes', frame: {...base, rows: [[{text: 'e\u0301', width: 1}, ...cells('   ')], cells('    ')]},
      selection: {start: [0, 0], end: [0, 1]}, expected: 'e\u0301'},
    {name: 'wide-continuation-production-snap', frame: {...base, rows: [[{text: '界', width: 2}, {text: ' ', width: 0}, ...cells('  ')], cells('    ')]},
      selection: {start: [0, 1], end: [0, 2]}, expected: '界'},
  ];
  for (const fixture of fixtures) {
    const result = copyThroughProduction(installTerminalSelection, {...fixture, id: fixture.name});
    assert.equal(result.copy_hex, Buffer.from(fixture.expected).toString('hex'), fixture.name);
  }
  assert.throws(() => copyThroughProduction(installTerminalSelection,
    {id: 'empty', frame: base, selection: {start: [0, 0], end: [0, 0]}}), /empty half-open/);
  return {status: 'passed', tests: fixtures.length + 1,
    scope: 'adapter transport self-test with hand-authored frames; not xterm oracle acceptance'};
}

async function main() {
  const args = options(process.argv.slice(2));
  if (args.help) {
    console.log('Usage: node aether_adapter.mjs --aether-checkout PATH [--describe|--self-test]\nWithout a mode, reads JSONL requests from stdin and writes byte-exact JSONL observations.');
    return;
  }
  if (!args.checkout) throw new Error('--aether-checkout is required');
  const checkout = fs.realpathSync(args.checkout);
  const sources = importedSources(checkout, 'web/terminal-selection.js');
  const provenance = {
    selection_source: 'web/terminal-selection.js',
    selection_source_sha256: sources['web/terminal-selection.js'],
    imported_sources_sha256: hash(JSON.stringify(sources)),
  };
  const {installTerminalSelection} = await import(pathToFileURL(path.join(checkout, 'web/terminal-selection.js')));
  if (typeof installTerminalSelection !== 'function') throw new Error('production selection export is unavailable');
  if (args.describe) {
    console.log(JSON.stringify({adapter: 'aether-production-pointer-selection', ...provenance, sources}));
    return;
  }
  if (args.selfTest) {
    console.log(JSON.stringify({...selfTest(installTerminalSelection), ...provenance, sources}));
    return;
  }
  const input = readline.createInterface({input: process.stdin, crlfDelay: Infinity});
  for await (const line of input) {
    if (!line.trim()) continue;
    let request;
    try {
      request = JSON.parse(line);
      if (request.id === undefined) throw new Error('id is required');
      console.log(JSON.stringify({...copyThroughProduction(installTerminalSelection, request), ...provenance}));
    } catch (error) {
      console.log(JSON.stringify({id: request?.id ?? null, status: 'error', error: error.message, ...provenance}));
      process.exitCode = 1;
    }
  }
}

main().catch(error => { console.error(error.message); process.exitCode = 1; });
