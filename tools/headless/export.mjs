import {
  closeSync, constants, fstatSync, lstatSync, mkdirSync, openSync, readSync, readdirSync, renameSync,
  rmSync, unlinkSync, utimesSync, writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { createHash, randomUUID } from "node:crypto";
import { isUtf8 } from "node:buffer";
import { setImmediate } from "node:timers/promises";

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

async function reconcile(source, target, prefix, checkpoint, beforeChange, entries) {
  const keep = new Set();
  let processed = 0;
  for (const entry of readdirSync(source, { withFileTypes: true, encoding: "buffer" })) {
    // Let Node dispatch termination between atomic writes, even on large exports.
    if (processed++ % 64 === 0) await checkpoint();
    if (!isUtf8(entry.name)) continue;
    const name = entry.name.toString();
    if (name.startsWith(".") || /[:\\\p{Cc}]/u.test(name) ||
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
  for (const name of readdirSync(target)) {
    if (processed++ % 64 === 0) await checkpoint();
    if (!name.startsWith(".") && !keep.has(name)) {
      beforeChange();
      rmSync(join(target, name), { recursive: true });
    }
  }
}
