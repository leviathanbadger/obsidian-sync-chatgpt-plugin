import { Buffer } from "node:buffer";
import { diffLines } from "diff";
import type { App, HeadingCache } from "obsidian";
import { visible, type Detail } from "./approval-client";
import { revision } from "./selection";

type Preview = Detail["receipt"]["preview"];
type Run = {
  sign: " " | "+" | "-";
  oldLine: number;
  newLine: number;
  lines: string[];
};

// The author replaces one range of UTF-8 bytes, even for distant edits.
// Only diff that range. This preserves the exact placement in repeated lists.
export function reviewDiff(before: string, p: Preview): Run[] | undefined {
  if (revision(before) !== p.before_revision) return;
  const bytes = Buffer.from(before);
  const end = p.offset + Buffer.byteLength(p.removed);
  if (
    !Number.isSafeInteger(p.offset) ||
    p.offset < 0 ||
    end > bytes.length ||
    (p.offset > 0 && bytes[p.offset - 1] !== 10) ||
    bytes.toString("utf8", p.offset, end) !== p.removed
  )
    return;
  const prefix = bytes.toString("utf8", 0, p.offset);
  const suffix = bytes.toString("utf8", end);
  if (
    (suffix && [p.removed, p.inserted].some((s) => s && !s.endsWith("\n"))) ||
    revision(prefix + p.inserted + suffix) !== p.after_revision ||
    p.removed === p.inserted
  )
    return;

  const runs: Run[] = [];
  let oldLine = 1,
    newLine = 1;
  function append(sign: Run["sign"], text: string) {
    if (!text) return;
    const lines = text.split(/(?<=\n)/u);
    runs.push({ sign, lines, oldLine, newLine });
    if (sign !== "+") oldLine += lines.length;
    if (sign !== "-") newLine += lines.length;
  }
  append(" ", prefix);
  const changes = diffLines(p.removed, p.inserted, {
    maxEditLength: 1024,
    timeout: 80,
  });
  if (changes) {
    for (const change of changes)
      append(change.added ? "+" : change.removed ? "-" : " ", change.value);
  } else {
    // Bound work on the UI thread without dropping any part of the replacement.
    append("-", p.removed);
    append("+", p.inserted);
  }
  append(" ", suffix);
  return runs;
}

export async function localContext(app: App, detail: Detail) {
  try {
    const file = app.vault.getFileByPath(detail.path);
    // Match the author's 256 KiB note limit before allocating a local preview.
    if (
      !file ||
      file.extension.toLowerCase() !== "md" ||
      file.stat.size > 256 * 1024
    )
      return;
    const before = await app.vault.read(file);
    if (
      file.path !== detail.path ||
      app.vault.getFileByPath(detail.path) !== file
    )
      return;
    const runs = reviewDiff(before, detail.receipt.preview);
    if (!runs) return;
    // Obsidian may still be rebuilding its heading cache after Sync. Only
    // include breadcrumbs whose source lines match the verified text.
    const headings = app.metadataCache.getFileCache(file)?.headings ?? [];
    const lines = before.split(/\r?\n/);
    const matched = headings.every(
      (h) =>
        lines[h.position.start.line]?.trim() ===
        "#".repeat(h.level) + " " + h.heading,
    );
    return { runs, headings: matched ? headings : [] };
  } catch {
    // A deleted or unsynced local note must never supply guessed context.
    return;
  }
}

export type Context = Awaited<ReturnType<typeof localContext>>;

function section(headings: HeadingCache[], line: number) {
  const stack: HeadingCache[] = [];
  for (const h of headings) {
    if (h.position.start.line >= line - 1) break;
    while (stack.length && stack.at(-1)!.level >= h.level) stack.pop();
    stack.push(h);
  }
  return stack.map((h) => visible(h.heading)).join(" › ");
}

function lineText(line: string) {
  return (
    visible(line.replace(/\r?\n$/, "")).replaceAll("\t", "⇥   ") +
    (line.endsWith("\r\n")
      ? " ␍↵"
      : line.endsWith("\n")
        ? " ↵"
        : " [no newline]")
  );
}

function renderRun(el: HTMLElement, run: Run, start: number, end: number) {
  if (start >= end) return;
  const cls =
    run.sign === "+" ? "vc-plus" : run.sign === "-" ? "vc-minus" : "vc-context";
  // Group consecutive lines into a single text node, including for large pastes.
  const lines = run.lines.slice(start, end).map((line, i) => {
    const old = run.sign === "+" ? "" : String(run.oldLine + start + i);
    const next = run.sign === "-" ? "" : String(run.newLine + start + i);
    return (
      old.padStart(6) +
      next.padStart(7) +
      "  " +
      run.sign +
      " " +
      lineText(line)
    );
  });
  el.createEl("pre", { cls, text: lines.join("\n") });
}

export function showDiff(
  el: HTMLElement,
  { runs, headings }: NonNullable<Context>,
) {
  el.createEl("h4", { text: "Changes in context" });
  el.createDiv({
    cls: "vc-meta",
    text: "Line numbers before and after · − removed · + added",
  });
  const diff = el.createDiv({ cls: "vc-diff" });
  runs.forEach((run, index) => {
    const count = run.lines.length;
    if (run.sign !== " ") {
      renderRun(diff, run, 0, count);
      return;
    }
    const box = diff.createDiv();
    const expand = (radius: number) => {
      box.empty();
      const head = index === 0 ? 0 : radius;
      const tail = index === runs.length - 1 ? 0 : radius;
      const hidden = count - head - tail;
      if (hidden <= 0) {
        renderRun(box, run, 0, count);
        return;
      }
      renderRun(box, run, 0, head);
      const button = box.createEl("button", {
        text:
          "Show more context · " +
          hidden +
          (hidden === 1 ? " unchanged line hidden" : " unchanged lines hidden"),
      });
      button.onclick = () => expand(radius + 25);
      if (tail) {
        const name = section(headings, run.oldLine + count - tail);
        if (name)
          box.createDiv({
            cls: "vc-section",
            text: "Original section · " + name,
          });
      }
      renderRun(box, run, count - tail, count);
    };
    expand(5);
  });
}
