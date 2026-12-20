import {
  App,
  Modal,
  Notice,
  Setting,
  TFile,
  setIcon,
  setTooltip,
} from "obsidian";
import { renderComment } from "./comment";
import { Reader, errorText } from "./client";
import type { Comment, Outline, ImageRef, VideoRef } from "./types";
import { findImage, revision, type Focus, type Tab } from "./selection";

export type Destination =
  Focus | { line: number; target: string; source: string };
const tabs: Tab[] = ["Comments", "Images", "Videos"];

function muted(el: HTMLElement, text: string) {
  return el.createDiv({ cls: "vc-muted", text });
}
function prose(el: HTMLElement, text: string) {
  return el.createDiv({ cls: "vc-prose", text });
}
function readable(text: string) {
  return text.replaceAll("_", " ");
}
function duration(value?: string | null) {
  if (!value) return "";
  const match = /^PT(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?$/.exec(value);
  return match
    ? [
        match[1] && match[1] + "h",
        match[2] && match[2] + "m",
        match[3] && match[3] + "s",
      ]
        .filter(Boolean)
        .join(" ")
    : value;
}
function date(value: string) {
  if (/^\d{4}-\d{2}-\d{2}$/.test(value)) return value;
  const time = new Date(value);
  return isNaN(time.getTime()) ? value : time.toLocaleString();
}
function icon(el: HTMLElement, name: string, label: string, click: () => void) {
  const button = el.createEl("button", {
    cls: "clickable-icon",
    attr: { "aria-label": label },
  });
  setIcon(button, name);
  setTooltip(button, label);
  button.onclick = click;
  return button;
}

class ConfirmDelete extends Modal {
  constructor(
    app: App,
    private item: Comment,
    private confirm: () => void,
  ) {
    super(app);
  }
  onOpen() {
    this.setTitle("Delete agent comment?");
    this.contentEl.createEl("p", {
      text: "This permanently removes the comment from the MCP server for everyone. The note stays unchanged.",
    });
    this.contentEl.createEl("strong", { text: this.item.title });
    muted(this.contentEl, this.item.source + " · " + this.item.path);
    new Setting(this.contentEl)
      .addButton((b) => b.setButtonText("Cancel").onClick(() => this.close()))
      .addButton((b) =>
        b
          .setButtonText("Delete comment")
          .setWarning()
          .onClick(() => {
            b.setDisabled(true);
            this.close();
            this.confirm();
          }),
      );
  }
}

export class Review extends Modal {
  private loading = new AbortController();
  private panel!: HTMLElement;
  private warning!: HTMLElement;
  private doc?: Outline;
  private items?: Comment[];
  private errors = new Map<Tab, string>();
  private active: Tab = "Comments";
  private focus?: Focus;
  private confirmation?: ConfirmDelete;

  constructor(
    app: App,
    private reader: Reader,
    private file: TFile,
    private destination: Destination | undefined,
    private count: (n: number) => void,
    private deleted: () => void,
    private closed: () => void,
  ) {
    super(app);
  }
  onOpen() {
    this.modalEl.addClass("vc-review");
    this.setTitle("Note details");
    const header = this.contentEl.createDiv({ cls: "vc-row" });
    header.createEl("strong", { text: this.file.path });
    icon(header, "refresh-cw", "Refresh details", () => void this.load());
    this.warning = this.contentEl.createDiv({ cls: "vc-warning" });
    this.panel = this.contentEl.createDiv({ cls: "vc-panel" });
    void this.load();
  }
  onClose() {
    this.confirmation?.close();
    this.loading.abort();
    this.closed();
  }
  private reset() {
    this.loading.abort();
    this.loading = new AbortController();
    this.panel.empty();
    return this.loading.signal;
  }
  private async load() {
    const signal = this.reset();
    this.warning.empty();
    muted(this.panel, "Loading note details…");
    const path = this.file.path;
    this.contentEl.querySelector(".vc-row strong")?.setText(path);
    const [doc, comments, local] = await Promise.allSettled([
      this.reader.outline(path, signal),
      this.reader.comments(path, signal),
      this.app.vault.read(this.file),
    ]);
    if (signal.aborted) return;
    if (path !== this.file.path) {
      this.panel.setText("Note moved. Refresh to try again.");
      return;
    }
    this.errors.clear();
    this.doc = doc.status === "fulfilled" ? doc.value : undefined;
    this.items = comments.status === "fulfilled" ? comments.value : undefined;
    if (doc.status === "rejected") {
      for (const tab of ["Images", "Videos"] as const)
        this.errors.set(tab, errorText(doc.reason));
    }
    if (comments.status === "rejected")
      this.errors.set("Comments", errorText(comments.reason));
    if (this.items) this.count(this.items.length);
    const dest = this.destination ?? this.focus;
    this.focus = undefined;
    const synced =
      local.status === "fulfilled" &&
      this.doc?.revision === revision(local.value);
    if (this.doc && !synced)
      this.warning.setText(
        "The reader and local file differ. Showing the reader’s copy. Refresh after sync.",
      );
    if (dest && "line" in dest) {
      this.active = "Images";
      const image =
        this.doc && findImage(this.doc.images, dest.line, dest.target);
      if (
        synced &&
        image &&
        local.status === "fulfilled" &&
        local.value.replaceAll("\r\n", "\n") === dest.source
      ) {
        this.focus = {
          tab: "Images",
          id: image.image_index,
          revision: this.doc!.revision,
        };
      } else if (this.doc) {
        this.warning.setText(
          "Couldn’t match this image safely. Showing all indexed images. Reopen the image after sync.",
        );
      }
    } else if (dest) {
      this.active = dest.tab;
      if (dest.revision && dest.revision !== this.doc?.revision)
        this.warning.setText(
          "The note changed since this search. Showing all current entries.",
        );
      else this.focus = dest;
    } else if (this.active === "Comments" && !this.items?.length && this.doc) {
      if (this.doc.images.length) this.active = "Images";
      else if (this.doc.videos.length) this.active = "Videos";
    }
    this.destination = undefined;
    this.show(this.active, this.focus);
  }
  private size(tab: Tab) {
    return tab === "Comments"
      ? this.items?.length
      : tab === "Images"
        ? this.doc?.images.length
        : this.doc?.videos.length;
  }
  private show(tab: Tab, focus?: Focus) {
    const signal = this.reset();
    this.active = tab;
    this.focus = focus;
    const bar = this.panel.createDiv({ cls: "vc-tabs" });
    for (const t of tabs) {
      const btn = bar.createEl("button", {
        text: t + " " + (this.size(t) ?? "–"),
        attr: { "aria-pressed": String(tab === t) },
      });
      btn.onclick = () => this.show(t);
    }
    const list = this.panel.createDiv({ cls: "vc-list" });
    const error = this.errors.get(tab);
    if (error) {
      muted(list, error);
      return;
    }
    if (!this.size(tab)) {
      muted(list, "No " + tab.toLowerCase() + " on this note.");
      return;
    }
    if (tab === "Comments") {
      muted(
        list,
        "Sources are self-reported. Comments are stored separately from this note.",
      );
      const ordered = this.items!.slice();
      const i = ordered.findIndex((c) => c.id === focus?.id);
      if (
        focus &&
        (i < 0 ||
          (focus.provenance?.comment_version &&
            focus.provenance.comment_version !== ordered[i]?.version))
      ) {
        this.warning.setText(
          "The matching comment changed or was removed. Showing current comments.",
        );
        this.focus = undefined;
      }
      if (i > 0) ordered.unshift(...ordered.splice(i, 1));
      for (const item of ordered) this.comment(list, item, signal);
      return;
    }
    const doc = this.doc!;
    const refs = tab === "Images" ? doc.images : doc.videos;
    const selected =
      focus?.revision === doc.revision
        ? refs.find(
            (r) =>
              ("image_index" in r ? r.image_index : r.video_index) === focus.id,
          )
        : undefined;
    if (selected) {
      list.createEl("button", {
        text: "Show all " + tab.toLowerCase(),
      }).onclick = () => this.show(tab);
    }
    const rows = selected ? [selected] : refs;
    let cursor = 0;
    const more = async () => {
      const end = Math.min(cursor + 10, rows.length);
      const jobs = rows.slice(cursor, end).map((ref) => ({
        ref,
        card: list.createDiv({ cls: "vc-card", text: "Loading…" }),
      }));
      cursor = end;
      const worker = async () => {
        while (!signal.aborted && jobs.length) {
          const { ref, card } = jobs.shift()!;
          try {
            if ("image_index" in ref)
              await this.image(card, ref, doc.revision, signal);
            else await this.video(card, ref, doc.revision, signal);
          } catch (e) {
            card.setText("Line " + ref.start_line + " · " + errorText(e));
          }
        }
      };
      await Promise.all([worker(), worker(), worker()]);
      if (!signal.aborted && cursor < rows.length) {
        const button = list.createEl("button", {
          text: "Load more · " + (rows.length - cursor) + " remaining",
        });
        button.onclick = () => {
          button.remove();
          void more();
        };
      }
    };
    void more();
  }
  private async image(
    card: HTMLElement,
    ref: ImageRef,
    rev: string,
    signal: AbortSignal,
  ) {
    const info = await this.reader.image(
      this.file.path,
      rev,
      ref.image_index,
      signal,
    );
    card.empty();
    muted(card, "Image " + (ref.image_index + 1) + " · Line " + ref.start_line);
    card.createEl("strong", { text: ref.target });
    this.description(card, info.description, info.status, info.reason);
  }
  private description(
    card: HTMLElement,
    text?: string | null,
    status?: string,
    reason?: string | null,
  ) {
    card.createDiv({ cls: "vc-label", text: "AI description" });
    if (text) prose(card, text);
    else
      muted(
        card,
        readable([status || "Unavailable", reason].filter(Boolean).join(" · ")),
      );
  }
  private async video(
    card: HTMLElement,
    ref: VideoRef,
    rev: string,
    signal: AbortSignal,
  ) {
    const info = await this.reader.video(
      this.file.path,
      rev,
      ref.video_index,
      signal,
    );
    card.empty();
    muted(
      card,
      ref.provider + " · " + ref.video_id + " · Line " + ref.start_line,
    );
    const meta = info.metadata;
    if (meta) {
      card.createEl("strong", { text: meta.title });
      muted(
        card,
        [meta.channel, duration(meta.duration), date(meta.published_at)]
          .filter(Boolean)
          .join(" · "),
      );
    } else muted(card, "Metadata · " + readable(info.error || info.status));
    this.description(
      card,
      info.analysis?.text,
      info.analysis?.status,
      info.analysis?.reason,
    );
    if (meta) {
      card.createDiv({ cls: "vc-label", text: "Publisher description" });
      prose(card, meta.description || "No description.");
      if (meta.tags?.length) muted(card, meta.tags.join(" · "));
      muted(
        card,
        [
          "Channel ID " + meta.channel_id,
          meta.public_recording == null
            ? ""
            : meta.public_recording
              ? "Public recording"
              : "Not a public recording",
        ]
          .filter(Boolean)
          .join(" · "),
      );
    }
  }
  private comment(list: HTMLElement, item: Comment, signal: AbortSignal) {
    const card = list.createDiv({ cls: "vc-card" });
    const header = card.createDiv({ cls: "vc-row" });
    header.createEl("strong", { text: item.title });
    const button = icon(header, "trash-2", "Delete comment", () => {
      this.confirmation = new ConfirmDelete(this.app, item, () => {
        if (signal.aborted || item.path !== this.file.path) {
          new Notice("Refresh the note before deleting.");
          return;
        }
        button.disabled = true;
        this.reader
          .deleteComment(item)
          .then(() => {
            new Notice("Comment deleted.");
            this.deleted();
            if (this.modalEl.isConnected) void this.load();
          })
          .catch((e) => {
            button.disabled = false;
            new Notice(errorText(e));
          });
      });
      this.confirmation.open();
    });
    muted(
      card,
      item.source +
        " · Created " +
        date(item.created_at) +
        " · Updated " +
        date(item.updated_at),
    );
    renderComment(
      card,
      item.body,
      this.app,
      this.file,
      (file, subpath, newTab) => {
        if (signal.aborted) return;
        if (
          item.path !== this.file.path ||
          this.app.vault.getFileByPath(file.path) !== file
        ) {
          new Notice("Refresh note details before following this link.");
          return;
        }
        this.close();
        this.app.workspace
          .getLeaf(newTab)
          .openFile(file, { eState: { subpath } })
          .catch(() => new Notice("Could not open the linked file."));
      },
    );
    const hit = this.focus?.id === item.id ? this.focus.provenance : undefined;
    if (
      hit?.analysis_offset != null &&
      hit.media_kind &&
      hit.media_index != null
    ) {
      const preview = card.createDiv();
      muted(preview, "Matched " + hit.media_kind + " " + (hit.media_index + 1));
      this.reader
        .commentMedia(item, signal, hit.analysis_offset)
        .then(([match]) => {
          if (signal.aborted) return;
          if (
            match &&
            match.kind === hit.media_kind &&
            match.index === hit.media_index
          ) {
            this.description(
              preview,
              match.description,
              match.status,
              match.reason,
            );
          } else muted(preview, "The matched media is no longer available.");
        })
        .catch((e) => {
          if (!signal.aborted) muted(preview, errorText(e));
        });
    }
    const media = card.createEl("button", { text: "Check attached media" });
    media.onclick = async () => {
      media.disabled = true;
      try {
        const results = await this.reader.commentMedia(item, signal);
        media.remove();
        if (!results.length) muted(card, "No media analysis available.");
        for (const info of results) {
          muted(card, info.kind + " " + (info.index + 1));
          this.description(card, info.description, info.status, info.reason);
        }
      } catch (e) {
        media.disabled = false;
        new Notice(errorText(e));
      }
    };
  }
}
