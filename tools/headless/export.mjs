import {
  lstatSync, mkdirSync, readFileSync, readdirSync, renameSync,
  rmSync, unlinkSync, writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { randomUUID } from "node:crypto";
import { isUtf8 } from "node:buffer";

export function atomic(path, data) {
  const tmp = join(dirname(path), ".writing-" + randomUUID());
  writeFileSync(tmp, data, { flag: "wx", mode: 0o644 });
  renameSync(tmp, path);
}

// Only the worker writes the export. Walk the private replica after ob exits.
// Ignore all dot directories (including .obsidian), symlinks and non-note files.
export function exportNotes(source, target) {
  const keep = new Set();
  for (const entry of readdirSync(source, { withFileTypes: true })) {
    const name = entry.name;
    if (name.startsWith(".") || /[:\\]/.test(name)) continue;
    const from = join(source, name);
    const to = join(target, name);
    const old = lstatSync(to, { throwIfNoEntry: false });
    if (entry.isDirectory()) {
      if (old && !old.isDirectory()) unlinkSync(to);
      mkdirSync(to, { recursive: true });
      exportNotes(from, to);
    } else {
      if (!entry.isFile() || !/\.md$/i.test(name)) continue;
      const stat = lstatSync(from);
      if (!stat.isFile() || stat.nlink !== 1 || stat.size > 256 * 1024) continue;
      const data = readFileSync(from);
      if (data.includes(0) || !isUtf8(data)) continue;
      if (old?.isDirectory()) rmSync(to, { recursive: true });
      else if (old && !old.isFile()) unlinkSync(to);
      if (!old?.isFile() || !data.equals(readFileSync(to))) atomic(to, data);
    }
    keep.add(name);
  }
  for (const name of readdirSync(target)) {
    if (!name.startsWith(".") && !keep.has(name)) rmSync(join(target, name), { recursive: true });
  }
}
