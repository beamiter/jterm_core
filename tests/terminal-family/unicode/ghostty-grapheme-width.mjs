import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";

const [wasmPath, hostedPath] = process.argv.slice(2);
assert.ok(wasmPath && hostedPath, "usage: node ghostty-grapheme-width.mjs WASM PTY_REPLAY");
const wasm = readFileSync(wasmPath);
const digest = createHash("sha256").update(wasm).digest("hex");
assert.equal(digest, "96b619798ad941835cb29326182a46fd68a0aa948ee13c1b16e9bae9d1c84031",
  "expected the release's speed-optimized libghostty-vt 1.0.2 WASM");

const { instance: { exports: ghostty } } = await WebAssembly.instantiate(wasm);
const typesPointer = ghostty.ghostty_type_json();
const memory = Buffer.from(ghostty.memory.buffer);
const { schema, types } = JSON.parse(memory.toString("utf8", typesPointer, memory.indexOf(0, typesPointer)));
assert.equal(schema, 1);
const { CURSOR_X, CURSOR_Y } = types.GhosttyTerminalData.values;
const terminalSlot = ghostty.ghostty_wasm_alloc_opaque();
const scratchSize = 64;
const scratch = ghostty.ghostty_wasm_alloc(scratchSize);
assert.ok(terminalSlot && scratch);

function ghosttyWrite(terminal, bytes) {
  assert.ok(bytes.length <= scratchSize);
  new Uint8Array(ghostty.memory.buffer).set(bytes, scratch);
  ghostty.ghostty_terminal_vt_write(terminal, scratch, bytes.length);
}

function ghosttyCursor(terminal, key) {
  assert.equal(ghostty.ghostty_terminal_get(terminal, key, scratch), 0);
  return new DataView(ghostty.memory.buffer).getUint16(scratch, true);
}

function ghosttyCpr(columns, chunks) {
  assert.equal(ghostty.ghostty_terminal_new(0, terminalSlot, columns, 2), 0);
  const terminal = ghostty.ghostty_wasm_take_opaque(terminalSlot);
  try {
    ghosttyWrite(terminal, Buffer.from("\x1b[?2027h"));
    for (const chunk of chunks) ghosttyWrite(terminal, chunk);
    const row = ghosttyCursor(terminal, CURSOR_Y) + 1;
    const column = ghosttyCursor(terminal, CURSOR_X) + 1;
    return Buffer.from(`\x1b[${row};${column}R`).toString("hex");
  } finally {
    ghostty.ghostty_terminal_free(terminal);
  }
}

function hostedCpr(columns, chunks) {
  const commands = [...chunks, Buffer.from("\x1b[6n")]
    .map((chunk) => `F ${chunk.toString("hex")}\n`).join("");
  const run = spawnSync(hostedPath, ["2", String(columns)], {
    input: commands,
    encoding: "utf8",
    timeout: 5000,
  });
  if (run.error) throw run.error;
  assert.equal(run.status, 0, run.stderr);
  const replies = run.stdout.split("\n");
  assert.equal(replies.length, chunks.length + 2);
  assert.ok(replies.slice(0, chunks.length).every((line) => line === "F "));
  const reply = /^F ([0-9a-f]+)$/.exec(replies[chunks.length]);
  assert.ok(reply, `missing CPR in ${JSON.stringify(run.stdout)}`);
  return reply[1];
}

const cases = [];
const wideClusters = [
  "☝🏻", "☝🏼", "✌🏽", "✍🏾", "⛹🏿\u200d♀\ufe0f",
  "क्ष", "क्\u200dष", "क्ष्ण", "ক্ক", "ക്ഷ", "က္က", "ក្ត", "ꦏ꧀ꦏ",
];

function checkAtEverySplit(columns, text, cpr, context) {
  const bytes = Buffer.from(text);
  const feeds = Array.from({ length: bytes.length + 1 }, (_, cut) =>
    [bytes.subarray(0, cut), bytes.subarray(cut)].filter((chunk) => chunk.length > 0));
  feeds.push(Array.from(bytes, (byte) => Buffer.from([byte])));
  const expected = Buffer.from(cpr).toString("hex");
  for (const [index, chunks] of feeds.entries()) {
    const feed = `${context} at ${columns} columns, feed ${index}`;
    assert.equal(ghosttyCpr(columns, chunks), expected, feed);
    assert.equal(hostedCpr(columns, chunks), expected, feed);
  }
  return { columns, feeds: feeds.length, cpr_hex: expected };
}

try {
  for (const cluster of wideClusters) {
    for (const [columns, prefix] of [[8, "a"], [4, "abc"]]) {
      const cpr = columns === 8 ? "\x1b[1;5R" : "\x1b[2;4R";
      cases.push({ cluster, ...checkAtEverySplit(columns, `${prefix}${cluster}Z`, cpr, cluster) });
    }
  }
  const emoji = "👩\u200d💻";
  const set = "\x1b[?2027h";
  const reset = "\x1b[?2027l";
  for (const [mode, text, cpr] of [
    ["reset", reset + emoji, "\x1b[1;5R"],
    ["set after reset", reset + set + emoji, "\x1b[1;3R"],
    ["restore reset", reset + "\x1b[?2027s" + set + "\x1b[?2027r" + emoji, "\x1b[1;5R"],
    ["reset and set mid-line", emoji + reset + emoji + set + emoji, "\x1b[1;9R"],
  ]) {
    cases.push({ mode, ...checkAtEverySplit(12, text, cpr, mode) });
  }
} finally {
  ghostty.ghostty_wasm_free(scratch, scratchSize);
  ghostty.ghostty_wasm_free_opaque(terminalSlot);
}
console.log(JSON.stringify({ oracle: "libghostty-vt 1.0.2 WASM", sha256: digest, cases }, null, 2));
