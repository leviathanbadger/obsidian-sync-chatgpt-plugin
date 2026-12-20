import { createHash } from "node:crypto";
import type { ImageRef, Match } from "./types";

export function revision(text: string) {
  return "sha256:" + createHash("sha256").update(text).digest("hex");
}

export type Tab = "Comments" | "Images" | "Videos";
export interface Focus {
  tab: Tab;
  id: number | string;
  revision?: string;
  provenance?: Match["match"];
}

export function matchFocus(match: Match): Focus | undefined {
  if (match.comment_id)
    return { tab: "Comments", id: match.comment_id, provenance: match.match };
  if (match.image_index != null)
    return { tab: "Images", id: match.image_index, revision: match.revision };
  if (match.video_index != null)
    return { tab: "Videos", id: match.video_index, revision: match.revision };
}

export function matchLabel(match: Match) {
  switch (match.match?.origin) {
    case "comment_text":
      return "Agent comment";
    case "comment_media_analysis":
      return "Comment · AI " + match.match.media_kind;
    case "comment_video_metadata":
      return "Comment · Video metadata";
    case "note_media_analysis":
      return "AI " + match.match.media_kind;
    case "note_video_metadata":
      return "Video metadata";
    default:
      return matchFocus(match)?.tab ?? "Note";
  }
}

export function findImage(images: ImageRef[], line: number, target: string) {
  const onLine = images.filter((i) => i.start_line === line);
  if (onLine.length === 1) return onLine[0];
  const exact = onLine.filter((i) => i.target === target);
  return exact.length === 1 ? exact[0] : undefined;
}
