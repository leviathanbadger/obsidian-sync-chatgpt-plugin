import assert from "node:assert/strict";
import {
  existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync,
  rmSync, statSync, unlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { exportNotes } from "../tools/headless/export.mjs";

test("cancelled export leaves the previous file intact", async t => {
  const root = mkdtempSync(join(tmpdir(), "headless-stop-"));
  t.after(() => rmSync(root, { recursive: true }));
  const source = join(root, "private");
  const dest = join(root, "output");
  mkdirSync(source);
  mkdirSync(dest);
  writeFileSync(join(source, "Note.md"), "new");
  writeFileSync(join(dest, "Note.md"), "previous");
  const stop = new AbortController();
  const exporting = exportNotes(source, dest, stop.signal);
  stop.abort();
  await assert.rejects(exporting, { name: "AbortError" });
  assert.equal(readFileSync(join(dest, "Note.md"), "utf8"), "previous");
});

test("export only bounded visible Markdown and reconcile edits, moves and removal", async t => {
  const root = mkdtempSync(join(tmpdir(), "headless-"));
  t.after(() => rmSync(root, { recursive: true }));
  const source = join(root, "private");
  const dest = join(root, "output");
  for (const path of [source, dest]) mkdirSync(join(path, ".obsidian"), { recursive: true });
  writeFileSync(join(source, ".obsidian", "plugin.md"), "hidden");
  writeFileSync(join(source, ".hidden.md"), "hidden");
  writeFileSync(join(source, "large.md"), Buffer.alloc(256 * 1024 + 1, "x"));
  writeFileSync(join(source, "binary.md"), Buffer.from([0x80]));
  writeFileSync(join(source, "null.md"), "\0");
  writeFileSync(join(source, "key.json"), "private");
  const name = "Ünicode.MD";
  const file = join(source, name);
  const copy = join(dest, name);
  writeFileSync(file, "first\r\n");
  await exportNotes(source, dest);
  assert.deepEqual(readdirSync(dest).sort(), [".obsidian", name]);
  assert.deepEqual(readdirSync(join(dest, ".obsidian")), []);
  assert.equal(readFileSync(copy, "utf8"), "first\r\n");
  const old = statSync(copy);
  await exportNotes(source, dest);
  assert.equal(statSync(copy).ino, old.ino);
  writeFileSync(file, "second");
  await exportNotes(source, dest);
  assert.equal(readFileSync(copy, "utf8"), "second");
  mkdirSync(join(source, "Folder"));
  const moved = join(source, "Folder", "Moved.md");
  renameSync(file, moved);
  await exportNotes(source, dest);
  assert.ok(!existsSync(copy));
  assert.equal(readFileSync(join(dest, "Folder", "Moved.md"), "utf8"), "second");
  unlinkSync(moved);
  await exportNotes(source, dest);
  assert.deepEqual(readdirSync(join(dest, "Folder")), []);
});
