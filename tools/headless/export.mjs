import {
  closeSync, constants, fstatSync, lstatSync, mkdirSync, openSync, readSync, readdirSync, renameSync,
  rmSync, unlinkSync, utimesSync, writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { createHash, randomUUID } from "node:crypto";
import { isUtf8 } from "node:buffer";
import { setImmediate } from "node:timers/promises";

// Match obsidian-fs so the published revision includes only reader-visible files.
export function visibleName(name) {
  if (!name || name.startsWith(".") || /[. ]$|[/:\\*?"<>|\p{Cc}]/u.test(name)) return false;
  const stem = name.split(".", 1)[0].replace(/ +$/, "");
  if (/^(?:con|prn|aux|nul|conin\$|conout\$|clock\$|(?:com|lpt)[0-9¹²³])$/i.test(stem)) return false;
  return Buffer.byteLength(stem) > 8 || !/^.+~[0-9]+$/.test(stem);
}

export function ensureDirectory(path) {
  mkdirSync(path, { recursive: true });
  if (!lstatSync(path).isDirectory()) throw new Error("Expected a directory");
}

export function atomic(path, data, modified) {
  const tmp = join(dirname(path), ".writing-" + randomUUID());
  let written = false;
  try {
    writeFileSync(tmp, data, { flag: "wx", mode: 0o644 });
    written = true;
    if (modified !== undefined) utimesSync(tmp, modified, modified);
    renameSync(tmp, path);
  } catch (error) {
    if (written || error.code !== "EEXIST") rmSync(tmp, { force: true });
    throw error;
  }
}

// Numeric seconds preserve fractional milliseconds. Node treats negative
// numeric timestamps as "now", so use a Date for pre-epoch times.
function modifiedTime(stat) {
  return stat.mtimeMs < 0 ? stat.mtime : stat.mtimeMs / 1000;
}

// Bound each read on the opened descriptor, including comparisons with
// an existing export. Refuse to confirm an incomplete or changing copy.
function readRegular(path, limit) {
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile() || stat.nlink !== 1 || stat.size > limit) return null;
    const data = Buffer.alloc(stat.size + 1);
    let used = 0;
    while (used < data.length) {
      const n = readSync(fd, data, used, data.length - used, null);
      if (!n) break;
      used += n;
    }
    const after = fstatSync(fd);
    if (used !== stat.size || after.size !== stat.size || after.mtimeMs !== stat.mtimeMs ||
        after.ctimeMs !== stat.ctimeMs || after.nlink !== 1) {
      throw new Error("Export file changed during read");
    }
    return { data: data.subarray(0, used), stat };
  } finally {
    closeSync(fd);
  }
}

// Only the worker writes the export. Walk the private replica after ob exits.
// Ignore all dot directories (including .obsidian), symlinks and unrelated files.
// Match the watcher independently of filesystem ordering or modification times.
// Hash each relative UTF-8 path, NUL and exact bytes, then hash sorted digests.
export async function exportNotes(source, target, signal, beforeChange = () => {}, progress = () => {}) {
  const entries = [];
  const checkpoint = async () => {
    await setImmediate(undefined, { signal });
    progress();
  };
  await reconcile(source, target, "", checkpoint, beforeChange, entries);
  const hash = createHash("sha256");
  for (const entry of entries.sort(Buffer.compare)) hash.update(entry);
  return hash.digest("hex");
}

// The Linux worker yields between entries. Anchor both sides of every
// recursion to open directory descriptors across those yields.
async function withDirectory(path, visit) {
  if (process.platform !== "linux") {
    // Standalone tests can also run on the developer's Windows host.
    if (!lstatSync(path).isDirectory()) throw new Error("Expected a directory");
    return visit(path);
  }
  const fd = openSync(path, constants.O_RDONLY | constants.O_DIRECTORY | constants.O_NOFOLLOW);
  try {
    return await visit("/proc/self/fd/" + fd);
  } finally {
    closeSync(fd);
  }
}

// The private replica may contain many core plugin files. Only project the
// two strings consumed by date-based reads. An invalid layout disables those
// reads (JSON null) instead of silently selecting a different note.
function dailyLayout(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const { folder = "", format = "" } = value;
  if (typeof folder !== "string" || typeof format !== "string" ||
      Buffer.byteLength(folder + format) > 4096) return null;
  const dir = folder.replace(/\/+$/, "");
  if ((folder && (!dir || !dir.split("/").every(visibleName))) ||
      !/^[0-9YMD ./_-]*$/.test(format)) return null;
  return { folder, format };
}

async function readLayout(replica, fallback) {
  const settings = join(replica, ".obsidian");
  const dir = lstatSync(settings, { throwIfNoEntry: false });
  if (!dir) return dailyLayout(fallback);
  if (!dir.isDirectory()) return null;
  return withDirectory(settings, root => {
    const path = join(root, "daily-notes.json");
    const stat = lstatSync(path, { throwIfNoEntry: false });
    if (!stat) return dailyLayout(fallback);
    if (!stat.isFile()) return null;
    const file = readRegular(path, 256 * 1024);
    if (!file || !isUtf8(file.data)) return null;
    try {
      return dailyLayout(JSON.parse(file.data.toString().replace(/^\uFEFF/, "")));
    } catch {
      return null;
    }
  });
}

// A killed worker can leave an entire image behind in the pod's export.
// Run only in single-writer export directories, never the private replica
// or shared status directory. Do not follow links or remove other dotfiles.
function discardStaging(root, name) {
  if (/^\.writing-[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(name)) {
    const path = join(root, name);
    if (lstatSync(path, { throwIfNoEntry: false })?.isFile()) unlinkSync(path);
  }
}

export async function exportDailySettings(source, target, fallback = {}, beforeChange = () => {}) {
  const layout = await withDirectory(source, root => readLayout(root, fallback));
  const data = Buffer.from(JSON.stringify(layout));
  const settings = join(target, ".obsidian");
  ensureDirectory(settings);
  await withDirectory(settings, root => {
    for (const name of readdirSync(root)) discardStaging(root, name);
    const path = join(root, "daily-notes.json");
    const old = lstatSync(path, { throwIfNoEntry: false });
    if (old?.isFile() && readRegular(path, data.length)?.data.equals(data)) return;
    beforeChange();
    atomic(path, data);
  });
}

function reconcile(source, target, ...args) {
  return withDirectory(source, from =>
    withDirectory(target, to => reconcileDirectory(from, to, ...args)));
}

async function reconcileDirectory(source, target, prefix, checkpoint, beforeChange, entries) {
  const keep = new Set();
  let processed = 0;
  const previous = readdirSync(target);
  for (const name of previous) {
    if (++processed % 64 === 0) await checkpoint();
    if (name.startsWith(".writing-")) discardStaging(target, name);
  }
  processed = 0;
  for (const entry of readdirSync(source, { withFileTypes: true, encoding: "buffer" })) {
    // Let Node dispatch termination between atomic writes, even on large exports.
    if (processed++ % 64 === 0) await checkpoint();
    if (!isUtf8(entry.name)) continue;
    const name = entry.name.toString();
    if (!visibleName(name) ||
        Buffer.byteLength(prefix) + entry.name.length > 4096) continue;
    const from = join(source, name);
    const to = join(target, name);
    const old = lstatSync(to, { throwIfNoEntry: false });
    if (entry.isDirectory()) {
      if (!old?.isDirectory()) {
        beforeChange();
        if (old) unlinkSync(to);
        mkdirSync(to);
      }
      await reconcile(from, to, prefix + name + "/", checkpoint, beforeChange, entries);
    } else {
      const image = /\.(png|jpe?g|webp|gif)$/i.test(name);
      if (!entry.isFile() || !(image || /\.md$/i.test(name))) continue;
      const limit = image ? 8 * 1024 * 1024 : 256 * 1024;
      const file = readRegular(from, limit);
      if (!file) continue;
      const { stat, data } = file;
      // Only text participates in the reader's required initial search digest.
      if (image) {
        const magic = data.subarray(0, 12).toString("hex");
        const valid = {
          png: /^89504e470d0a1a0a/, jpg: /^ffd8ff/, jpeg: /^ffd8ff/,
          webp: /^52494646.{8}57454250/, gif: /^474946383[79]61/,
        };
        if (!valid[name.split(".").pop().toLowerCase()].test(magic)) continue;
      } else {
        if (data.includes(0) || !isUtf8(data)) continue;
        entries.push(createHash("sha256").update(prefix + name + "\0").update(data).digest());
      }
      const prior = old?.isFile() && old.size === data.length && readRegular(to, limit);
      if (!prior || !data.equals(prior.data)) {
        beforeChange();
        if (old?.isDirectory()) rmSync(to, { recursive: true });
        else if (old && !old.isFile()) unlinkSync(to);
        atomic(to, data, image ? undefined : modifiedTime(stat));
      } else if (!image && Math.abs(old.mtimeMs - stat.mtimeMs) >= (stat.mtimeMs < 0 ? 1 : 0.002)) {
        // Migrate existing exports and propagate timestamp-only changes.
        // The digest covers paths and bytes, so no Sync transition is needed.
        utimesSync(to, old.atime, modifiedTime(stat));
      }
    }
    keep.add(name);
  }
  for (const name of previous) {
    if (processed++ % 64 === 0) await checkpoint();
    if (!name.startsWith(".") && !keep.has(name)) {
      beforeChange();
      rmSync(join(target, name), { recursive: true });
    }
  }
}
