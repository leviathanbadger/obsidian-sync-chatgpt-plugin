import type { Match } from "./types";

// Older readers return the winning indexed form for each query term.
// Match those whole words only. Folder names and extensions aren't indexed.
function legacyRanges(text: string, path: boolean, terms: string[] = []) {
  const ranges: [number, number][] = [];
  if (!terms.length) return ranges;
  const start = path ? text.lastIndexOf("/") + 1 : 0;
  const dot = text.lastIndexOf(".");
  const source = text.slice(start, path && dot >= start ? dot : undefined);
  for (const token of source.matchAll(/[\p{L}\p{N}\p{M}]+/gu)) {
    const folded = token[0]
      .normalize("NFKD")
      .replace(/\p{M}/gu, "")
      .toLowerCase();
    if (terms.includes(folded)) {
      const from = start + token.index;
      ranges.push([from, from + token[0].length]);
    }
  }
  return ranges;
}

export function highlight(
  el: HTMLElement,
  match: Match,
  field: "path" | "snippet",
) {
  const text = match[field];
  const ranges = field === "path" ? match.path_ranges : match.snippet_ranges;
  // Server offsets count code points. The legacy regex uses JS UTF-16 offsets.
  const chars = ranges === undefined ? text.split("") : Array.from(text);
  const spans =
    ranges === undefined
      ? legacyRanges(text, field === "path", match.matched_terms)
      : ranges;
  let cursor = 0;
  if (Array.isArray(spans))
    for (const span of spans) {
      if (!Array.isArray(span) || span.length !== 2) continue;
      const [start, end] = span;
      if (
        !Number.isInteger(start) ||
        !Number.isInteger(end) ||
        start < cursor ||
        end <= start ||
        end > chars.length
      )
        continue;
      if (start > cursor) el.append(chars.slice(cursor, start).join(""));
      el.createEl("mark", {
        cls: "search-result-file-matched-text",
        text: chars.slice(start, end).join(""),
      });
      cursor = end;
    }
  if (cursor < chars.length) el.append(chars.slice(cursor).join(""));
}
