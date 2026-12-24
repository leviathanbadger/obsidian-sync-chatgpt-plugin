import assert from "node:assert/strict";
import {
  existsSync, linkSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync,
  rmSync, statSync, symlinkSync, unlinkSync, utimesSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { atomic, exportDailySettings, exportNotes, visibleName } from "../tools/headless/export.mjs";

test("only the daily layout crosses from the replica, with fallback for missing files", async t => {
  const root = mkdtempSync(join(tmpdir(), "headless-settings-"));
  t.after(() => rmSync(root, { recursive: true }));
  const source = join(root, "private");
  const dest = join(root, "output");
  mkdirSync(source);
  mkdirSync(dest);
  const output = join(dest, ".obsidian", "daily-notes.json");
  const settings = join(source, ".obsidian");
  const input = join(settings, "daily-notes.json");
  const fallback = { folder: "Fallback" };
  const read = () => JSON.parse(readFileSync(output, "utf8"));
  await exportDailySettings(source, dest, fallback);
  assert.deepEqual(read(), { folder: "Fallback", format: "" });
  mkdirSync(join(settings, "plugins"), { recursive: true });
  writeFileSync(join(settings, "plugins", "main.js"), "hidden");
  writeFileSync(join(settings, "workspace.json"), "{}");
  const layout = { folder: "Journal", format: "YYYY/MM/YYYY-MM-DD" };
  writeFileSync(input, "\uFEFF" + JSON.stringify({ ...layout, template: "hidden", extra: true }));
  await exportDailySettings(source, dest, fallback);
  assert.deepEqual(read(), layout);
  assert.deepEqual(readdirSync(join(dest, ".obsidian")), ["daily-notes.json"]);
  await exportDailySettings(source, dest, fallback, () => assert.fail("idle rewrite"));
  for (const invalid of ["{", "null", '{"folder":"../outside"}', '{"folder":{}}',
                         '{"format":"../outside"}', " ".repeat(256 * 1024) + "{}"]) {
    writeFileSync(input, invalid);
    await exportDailySettings(source, dest, fallback);
    assert.equal(read(), null);
  }
  writeFileSync(input, JSON.stringify(layout));
  linkSync(input, join(source, "copy"));
  await exportDailySettings(source, dest);
  assert.equal(read(), null);
  unlinkSync(input);
  await exportDailySettings(source, dest);
  assert.deepEqual(read(), { folder: "", format: "" });
  if (process.platform === "linux") {
    symlinkSync(join(source, "copy"), input);
    await exportDailySettings(source, dest);
    assert.equal(read(), null);
    renameSync(settings, join(source, "other"));
    symlinkSync(join(source, "other"), settings);
    await exportDailySettings(source, dest);
    assert.equal(read(), null);
  }
});

test("single-link files at the size limit survive export and comparison", async t => {
  const root = mkdtempSync(join(tmpdir(), "headless-bounds-"));
  t.after(() => rmSync(root, { recursive: true }));
  const source = join(root, "source");
  const dest = join(root, "dest");
  mkdirSync(source);
  mkdirSync(dest);
  const note = join(source, "Sample.md");
  writeFileSync(note, Buffer.alloc(256 * 1024, "a"));
  writeFileSync(join(source, "Empty.md"), "");
  writeFileSync(join(source, "Sample\u0085Control.md"), "skip");
  writeFileSync(join(dest, "Sample.md"), Buffer.alloc(256 * 1024 + 1, "b"));
  const digest = await exportNotes(source, dest);
  assert.deepEqual(readdirSync(dest).sort(), ["Empty.md", "Sample.md"]);
  assert.deepEqual(readFileSync(join(dest, "Sample.md")), readFileSync(note));
  assert.equal(await exportNotes(source, dest, undefined, () => assert.fail("idle export")), digest);
  linkSync(note, join(source, "Second.md"));
  assert.notEqual(await exportNotes(source, dest), digest);
  assert.deepEqual(readdirSync(dest), ["Empty.md"]);
});

test("recent notes use replica timestamps even when only mtime changes", async t => {
  const root = mkdtempSync(join(tmpdir(), "headless-time-"));
  t.after(() => rmSync(root, { recursive: true }));
  const source = join(root, "private");
  const dest = join(root, "output");
  mkdirSync(source);
  mkdirSync(dest);
  const path = join(source, "Note.md");
  const copy = join(dest, "Note.md");
  writeFileSync(path, "unchanged");
  utimesSync(path, 1600000000, 1600000000);
  const revision = await exportNotes(source, dest);
  assert.equal(statSync(copy).mtimeMs, 1600000000000);
  utimesSync(path, 1600001234, 1600001234);
  assert.equal(await exportNotes(source, dest), revision);
  assert.equal(statSync(copy).mtimeMs, 1600001234000);
  // Two edits can occur within the same millisecond. Date objects round
  // both times to the same value and lose the order used for recent notes.
  for (const seconds of [1600001234.00025, 1600001234.00075, 0]) {
    utimesSync(path, seconds, seconds);
    assert.equal(await exportNotes(source, dest), revision);
    assert.ok(Math.abs(statSync(copy).mtimeMs - statSync(path).mtimeMs) < 0.01);
  }
});

test("export bounded raster images without changing the note digest", async t => {
  const root = mkdtempSync(join(tmpdir(), "headless-image-"));
  t.after(() => rmSync(root, { recursive: true }));
  const source = join(root, "private");
  const dest = join(root, "output");
  mkdirSync(source);
  mkdirSync(dest);
  const initial = await exportNotes(source, dest);
  const png = Buffer.from("89504e470d0a1a0a00", "hex");
  writeFileSync(join(source, "Test.PNG"), png);
  writeFileSync(join(source, ".hidden.png"), png);
  writeFileSync(join(source, "fake.png"), "text");
  writeFileSync(join(source, "over.png"), Buffer.concat([png, Buffer.alloc(8*1024*1024)]));
  assert.equal(await exportNotes(source, dest), initial);
  assert.deepEqual(readdirSync(dest), ["Test.PNG"]);
  assert.deepEqual(readFileSync(join(dest, "Test.PNG")), png);
  unlinkSync(join(source, "Test.PNG"));
  await exportNotes(source, dest);
  assert.deepEqual(readdirSync(dest), []);
});

test("a failed atomic replacement leaves no abandoned copy", t => {
  const root = mkdtempSync(join(tmpdir(), "headless-atomic-"));
  t.after(() => rmSync(root, { recursive: true }));
  const target = join(root, "occupied");
  mkdirSync(target);
  assert.throws(() => atomic(target, "private"));
  assert.deepEqual(readdirSync(root), ["occupied"]);
});

test("a long unchanged export still reports progress while scanning nested notes", async t => {
  const root = mkdtempSync(join(tmpdir(), "headless-progress-"));
  t.after(() => rmSync(root, { recursive: true }));
  const source = join(root, "private");
  const dest = join(root, "output");
  mkdirSync(join(source, "nested"), { recursive: true });
  mkdirSync(dest);
  for (let i = 0; i < 130; i++) writeFileSync(join(source, "nested", i + ".md"), "note");
  const original = await exportNotes(source, dest);
  let progress = 0;
  const same = await exportNotes(source, dest, undefined, () => assert.fail("unexpected write"),
    () => progress++);
  assert.equal(original, same);
  assert.ok(progress >= 3);
});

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
  const first = await exportNotes(source, dest);
  assert.match(first, /^[0-9a-f]{64}$/);
  assert.deepEqual(readdirSync(dest).sort(), [".obsidian", name]);
  assert.deepEqual(readdirSync(join(dest, ".obsidian")), []);
  assert.equal(readFileSync(copy, "utf8"), "first\r\n");
  const old = statSync(copy);
  assert.equal(await exportNotes(source, dest, undefined, () => assert.fail("idle export")), first);
  assert.equal(statSync(copy).ino, old.ino);
  writeFileSync(file, "second");
  const second = await exportNotes(source, dest, undefined, () => {
    assert.equal(readFileSync(copy, "utf8"), "first\r\n");
  });
  assert.notEqual(second, first);
  assert.equal(readFileSync(copy, "utf8"), "second");
  mkdirSync(join(source, "Folder"));
  const moved = join(source, "Folder", "Moved.md");
  renameSync(file, moved);
  const renamed = await exportNotes(source, dest);
  assert.notEqual(renamed, second);
  assert.ok(!existsSync(copy));
  assert.equal(readFileSync(join(dest, "Folder", "Moved.md"), "utf8"), "second");
  unlinkSync(moved);
  await exportNotes(source, dest);
  assert.deepEqual(readdirSync(join(dest, "Folder")), []);
});

test("export and status names match the portable reader policy", () => {
  for (const name of ["", "../other", "C:stream", ".env", "AUX.md", "Folder.", "Folder ",
    "a\\b", "a?b", "a|b", "A\u0085B", "lpt².png", "con .md", "OBSIDI~1"]) {
    assert.equal(visibleName(name), false, name);
  }
  for (const name of ["Résumé.md", "Contents", "COM10", "100% complete.md"]) {
    assert.equal(visibleName(name), true, name);
  }
});

test("Linux export pins directories across yields and skips special names",
  { skip: process.platform !== "linux" }, async t => {
    const root = mkdtempSync(join(tmpdir(), "headless-pinned-"));
    t.after(() => rmSync(root, { recursive: true }));
    const source = join(root, "source");
    const target = join(root, "target");
    const outside = join(root, "outside");
    for (const dir of [source, target, outside]) mkdirSync(dir);
    writeFileSync(join(source, "Note.md"), "inside");
    writeFileSync(join(source, "NUL.md"), "ignored");
    writeFileSync(join(outside, "Note.md"), "outside");
    let swapped = false;
    await exportNotes(source, target, undefined, undefined, () => {
      if (swapped) return;
      swapped = true;
      for (const dir of [source, target]) {
        renameSync(dir, dir + "-old");
        symlinkSync(outside, dir);
      }
    });
    assert.deepEqual(readdirSync(target + "-old"), ["Note.md"]);
    assert.equal(readFileSync(join(target + "-old", "Note.md"), "utf8"), "inside");
    assert.equal(readFileSync(join(outside, "Note.md"), "utf8"), "outside");
    await assert.rejects(exportNotes(source, target + "-old"));
    await assert.rejects(exportNotes(source + "-old", target));
  });

test("reclaim interrupted writes only in the worker-owned export", async t => {
  const root = mkdtempSync(join(tmpdir(), "headless-staging-"));
  t.after(() => rmSync(root, { recursive: true }));
  const source = join(root, "replica");
  const target = join(root, "export");
  const settings = join(target, ".obsidian");
  const name = ".writing-00000000-1234-4abc-8567-0123456789ab";
  for (const dir of [source, target, settings]) {
    mkdirSync(dir);
    writeFileSync(join(dir, name), "unfinished");
    writeFileSync(join(dir, ".writing-other"), "keep");
  }
  await exportDailySettings(source, target);
  await exportNotes(source, target);
  assert.ok(existsSync(join(source, name)));
  for (const dir of [target, settings]) {
    assert.ok(!existsSync(join(dir, name)));
    assert.equal(readFileSync(join(dir, ".writing-other"), "utf8"), "keep");
  }
});
