import { App, Modal, Notice, Setting } from "obsidian";
import {
  Author,
  reviewFiles,
  blockerMessage,
  visible,
  type Decision,
  type Detail,
  type Pending,
} from "./approval-client";
import { ApprovalAlerts } from "./approval-alerts";
import { localContext, showDiff, type Context } from "./approval-diff";
import { errorText } from "./client";

export class Approvals {
  private alerts = new ApprovalAlerts(() => this.open());
  private dialog?: Inbox;
  private closed = false;
  private polling?: Promise<void>;
  private timer: number;
  private busy = false;
  last?: { id: string; message: string };

  constructor(
    readonly app: App,
    readonly author: Author,
    private bar: HTMLElement,
  ) {
    bar.show();
    bar.onclick = () => this.open();
    bar.setText("Checking edits…");
    window.addEventListener("focus", this.focus);
    this.timer = window.setInterval(() => void this.poll(), 30000);
    void this.poll();
  }
  private focus = () => {
    this.alerts.focus();
    void this.poll();
  };
  open() {
    if (this.closed || this.dialog) return;
    this.dialog = new Inbox(this, () => {
      this.dialog = undefined;
    });
    this.dialog.open();
  }
  close() {
    this.closed = true;
    window.removeEventListener("focus", this.focus);
    window.clearInterval(this.timer);
    this.dialog?.close();
    this.author.close();
    this.alerts.close();
    this.bar.onclick = null;
    this.bar.hide();
  }
  poll() {
    if (this.closed || this.busy) return;
    return (this.polling ??= this.refreshQueue());
  }
  private async refreshQueue() {
    try {
      const rows = await this.author.list();
      if (this.closed || this.busy) return;
      this.bar.setText("Edits · " + rows.length);
      this.bar.toggleClass("vc-pending", !!rows.length);
      this.alerts.update(rows, document.hasFocus());
      this.dialog?.queue(rows);
    } catch (e) {
      if (this.closed || this.busy) return;
      this.bar.setText("Edits · offline");
      this.dialog?.queue([], errorText(e));
    } finally {
      // A dialog opening after delivery needs a new poll, even in the same tick.
      this.polling = undefined;
    }
  }
  get deciding() {
    return this.busy;
  }
  async decide(detail: Detail, decision: Decision) {
    if (this.busy || this.closed) return;
    this.busy = true;
    this.dialog?.waiting();
    let result;
    try {
      await this.polling;
      result = await this.author.decide(
        detail.receipt,
        decision,
        reviewFiles(detail).map((file) => file.path),
      );
    } catch (e) {
      result = { message: errorText(e), completed: false };
    }
    this.busy = false;
    if (this.closed) return;
    if ("blocked" in result && result.blocked) {
      this.last = undefined;
      new Notice(result.message, 12000);
      if (this.dialog) this.dialog.resumeReview(detail.receipt.proposal_id);
      else void this.poll();
      return;
    }
    this.last = { id: detail.receipt.proposal_id, message: result.message };
    new Notice(result.message, 12000);
    if (this.dialog) this.dialog.finished(result.completed);
    else void this.poll();
  }
}

function warn(el: HTMLElement, text: string) {
  el.createDiv({ cls: "vc-caution", text: visible(text) });
}
function meta(el: HTMLElement, text: string) {
  el.createDiv({ cls: "vc-meta", text: visible(text) });
}

type Assessment = NonNullable<Detail["receipt"]["approval_history"]>[number];

function reviewReason(latest: Assessment) {
  if (latest.would_auto_approve)
    return latest.simulation
      ? "Simulation requires review"
      : "Automatic approval";
  // The writer sorts reasons alphabetically, including rules that allowed
  // the operation. Only the latest assessment explains this review.
  return (
    latest.reasons.find((r) =>
      /^(?:File \d+ - )?Rule \d+ .* \(Manual\)$/.test(r),
    ) ??
    latest.reasons.find((r) => r.endsWith(" default Manual")) ??
    latest.reasons.find(
      (r) =>
        !r.endsWith(" (Automatic)") &&
        !r.endsWith(" default Automatic") &&
        !/^(?:File \d+ - )?Vault mode automatic$/.test(r),
    ) ??
    "Human review required"
  );
}

function assessment(el: HTMLElement, d: Assessment) {
  meta(
    el,
    "Preview " +
      d.preview_version +
      " · " +
      d.mode +
      (d.simulation ? " (simulation)" : "") +
      " · " +
      (d.would_auto_approve
        ? "Would approve automatically"
        : "Human review required"),
  );
  for (const reason of d.reasons) meta(el, reason);
}

function notes(el: HTMLElement, detail: Detail, context: Context) {
  const r = detail.receipt;
  const p = r.preview;
  el.createEl("h3", { text: visible(detail.path) });
  meta(
    el,
    "Preview " +
      r.preview_version +
      " · " +
      (r.expires_at_unix
        ? "Expires " + new Date(r.expires_at_unix * 1000).toLocaleString()
        : "No expiration"),
  );
  if (r.origin) warn(el, "This is a " + r.origin.kind + " proposal.");
  if (r.status === "conflicted")
    warn(
      el,
      "The inputs have changed. Dismiss this conflict or leave it pending for replanning.",
    );
  if (r.resolution.rebased)
    warn(el, "Rebased onto a newer revision. Check the new locations.");
  const decisions = r.approval_history ?? [];
  const latest = decisions.at(-1);
  const policy = latest ? el.createEl("details", { cls: "vc-policy" }) : el;
  if (latest) {
    policy.createEl("summary", {
      text: "Approval policy · " + visible(reviewReason(latest)),
    });
    assessment(policy, latest);
    if (decisions.length > 1) {
      const earlier = policy.createEl("details");
      earlier.createEl("summary", { text: "Earlier assessments" });
      for (const d of decisions.slice(0, -1)) assessment(earlier, d);
    }
  }
  if (r.resolution.rebased) {
    for (const loc of r.resolution.locations)
      meta(
        policy,
        loc.operation +
          " · line " +
          loc.original_line +
          " → " +
          loc.resolved_line,
      );
  }
  if (r.screening) {
    const s = r.screening;
    if (s.checked) meta(policy, "Moderation checks completed: " + s.checked);
    if (s.categories.length) warn(el, "Flagged: " + s.categories.join(", "));
    if (s.unavailable)
      warn(el, "Moderation incomplete. Inspect the content before approving.");
  }
  if (detail.media_warning)
    warn(
      el,
      "Content requires inspection. Check the warnings and the exact changes below.",
    );
  for (const c of r.conflicts)
    warn(el, [c.operation_id, c.reason].filter(Boolean).join(" · "));
  for (const item of p.outcomes) {
    const text = [
      item.id,
      item.status,
      item.line ? "line " + item.line : null,
      item.heading_level ? "H" + item.heading_level : null,
      item.reason,
    ]
      .filter(Boolean)
      .join(" · ");
    if (item.status === "skipped") warn(el, text);
    else meta(policy, text);
  }
  if (context) showDiff(el, context);
  else {
    warn(
      el,
      "Cannot verify this preview against the local note. Check Sync and reload the preview before approving.",
    );
    for (const [title, text, cls] of [
      ["Removed", p.removed, "vc-minus"],
      ["Inserted", p.inserted, "vc-plus"],
    ] as const) {
      if (!text) continue;
      el.createEl("strong", { text: title });
      el.createEl("pre", {
        cls,
        text: visible(text).replaceAll("\n", "↵\n").replaceAll("\t", "⇥   "),
      });
    }
  }
  if (r.media_review.length) {
    el.createEl("h4", { text: "Media review" });
    meta(el, "Descriptions are untrusted. Inspect the media independently.");
    for (const { subject: s, analysis: a } of r.media_review) {
      const card = el.createDiv({ cls: "vc-card" });
      card.createEl("strong", {
        text: visible(
          s.kind.replaceAll("_", " ") +
            " · " +
            (s.path ?? s.url ?? s.video_id ?? s.sha256 ?? ""),
        ),
      });
      if (s.private_network) warn(card, "Private network image");
      if (a.moderation?.length)
        warn(card, "Flagged: " + a.moderation.join(", "));
      const m = a.metadata;
      if (m)
        meta(
          card,
          m.format +
            " · " +
            m.width +
            " × " +
            m.height +
            " · " +
            m.size_bytes +
            " bytes · SHA-256 " +
            m.sha256,
        );
      if (a.status === "ready" && a.description)
        card.createDiv({ text: visible(a.description) });
      else warn(card, a.reason ?? "Analysis unavailable");
    }
  }
  const audit = el.createEl("details");
  audit.createEl("summary", {
    text: "Proposal ID, revision and exact escaped text",
  });
  audit.createEl("pre", {
    text: visible(
      [
        r.proposal_id,
        p.before_revision,
        p.after_revision,
        "Byte offset " + p.offset,
        JSON.stringify(p.removed),
        JSON.stringify(p.inserted),
      ].join("\n"),
    ),
  });
}

class Inbox extends Modal {
  private generation = 0;
  private listing = true;
  private initial = true;
  private closeIfEmpty = false;
  private reviewing?: Detail;
  private resumeId?: string;

  constructor(
    private owner: Approvals,
    private closed: () => void,
  ) {
    super(owner.app);
  }
  onOpen() {
    this.modalEl.addClass("vc-inbox");
    this.setTitle("Review edits · " + visible(this.owner.author.vault));
    if (this.owner.deciding) this.waiting();
    else this.list();
  }
  onClose() {
    this.generation++;
    this.closed();
    this.contentEl.empty();
  }
  private list() {
    this.generation++;
    this.reviewing = undefined;
    this.listing = true;
    this.contentEl.setText("Checking the approval queue…");
    void this.owner.poll();
  }
  waiting() {
    this.generation++;
    this.reviewing = undefined;
    this.initial = false;
    this.listing = false;
    this.contentEl.setText(
      "Waiting for the author. Closing this window will not cancel the decision.",
    );
  }
  finished(completed: boolean) {
    this.closeIfEmpty = completed;
    this.list();
  }
  resumeReview(id: string) {
    this.resumeId = id;
    this.list();
  }
  queue(rows: Pending[], error?: string) {
    if (!this.listing) {
      const review = this.reviewing;
      if (!review || error || review.receipt.status !== "awaiting_approval")
        return;
      const row = rows.find(
        (r) => r.proposal_id === review.receipt.proposal_id,
      );
      if (!row) {
        this.listing = true;
        this.generation++;
        this.reviewing = undefined;
      } else {
        // Never re-enable a stale button or replay a prior decision.
        if (row.publication_blocker !== review.publication_blocker)
          void this.inspect(row);
        return;
      }
    }
    // Only the fresh poll after a successful decision can dismiss the inbox.
    const closeIfEmpty = this.closeIfEmpty;
    this.closeIfEmpty = false;
    if (closeIfEmpty && error === undefined && !rows.length) {
      this.close();
      return;
    }
    const initial = this.initial;
    this.initial = false;
    const resume = rows.find((r) => r.proposal_id === this.resumeId);
    this.resumeId = undefined;
    if (resume && !error) {
      void this.inspect(resume);
      return;
    }
    if (
      initial &&
      !error &&
      rows.length === 1 &&
      rows[0]!.proposal_id !== this.owner.last?.id
    ) {
      void this.inspect(rows[0]!);
      return;
    }
    const el = this.contentEl;
    el.empty();
    new Setting(el)
      .setName("Waiting for review")
      .addButton((b) => b.setButtonText("Refresh").onClick(() => this.list()));
    const last = this.owner.last;
    if (last) {
      const row = el.createDiv({ cls: "vc-result" });
      const text = row.createDiv({ text: last.message });
      const button = row.createEl("button", { text: "Check last decision" });
      button.onclick = async () => {
        button.disabled = true;
        try {
          last.message = await this.owner.author.status(last.id);
          text.setText(last.message);
        } catch (e) {
          text.setText(errorText(e));
        } finally {
          button.disabled = false;
        }
      };
    }
    if (error) {
      warn(el, error);
      return;
    }
    if (!rows.length) meta(el, "No edits need your attention.");
    if (rows[0]?.publication_blocker)
      warn(el, blockerMessage(rows[0].publication_blocker));
    for (const row of rows) {
      const item = el.createDiv({ cls: "vc-card" });
      const header = item.createDiv({ cls: "vc-row" });
      header.createEl("strong", {
        text: visible(row.paths?.join("  +  ") ?? row.path),
      });
      header.createEl("button", { text: "Review" }).onclick = () =>
        void this.inspect(row);
      meta(
        item,
        [
          row.queued_at_unix_ms
            ? new Date(row.queued_at_unix_ms).toLocaleString()
            : null,
          "Version " + row.preview_version,
          row.rebased ? "Rebased" : null,
          row.expires_at_unix
            ? "Expires " + new Date(row.expires_at_unix * 1000).toLocaleString()
            : null,
        ]
          .filter(Boolean)
          .join(" · "),
      );
      if (row.status === "conflicted") warn(item, "Conflict · dismissal only");
      if (row.media_warning) warn(item, "Content warning");
    }
  }
  private async inspect(row: Pending) {
    const generation = ++this.generation;
    this.reviewing = undefined;
    this.listing = false;
    const el = this.contentEl;
    el.empty();
    el.createEl("button", { text: "← All requests" }).onclick = () =>
      this.list();
    const content = el.createDiv({ text: "Loading preview…" });
    try {
      const data = await this.owner.author.inspect(row.proposal_id);
      if (this.generation !== generation) return;
      const files = reviewFiles(data);
      const contexts = await Promise.all(
        files.map((file) => localContext(this.owner.app, file)),
      );
      const context = contexts.every(Boolean);
      if (this.generation !== generation) return;
      this.reviewing = data;
      content.empty();
      if (data.receipt.preview_version !== row.preview_version)
        warn(content, "The preview changed. This is the latest version.");
      if (data.publication_blocker)
        warn(content, blockerMessage(data.publication_blocker));
      if (files.length > 1)
        warn(
          content,
          "One decision covers all " +
            files.length +
            " notes. Sync may deliver them at different times.",
        );
      for (const [index, file] of files.entries())
        notes(content, file, contexts[index]);
      if (!context || data.publication_blocker)
        el.createEl("button", { text: "Reload preview" }).onclick = () =>
          void this.inspect(row);
      const publish =
        context &&
        !data.publication_blocker &&
        data.receipt.status === "awaiting_approval";
      if (publish && data.receipt.approval_history?.at(-1)?.simulation)
        meta(
          el,
          "Only the approval rules are simulated. Publishing sends the edit to Obsidian Sync.",
        );
      const actions = new Setting(el);
      actions.addButton((b) =>
        b
          .setButtonText(
            data.receipt.status === "conflicted" ? "Dismiss conflict" : "Deny",
          )
          .onClick(() => {
            if (this.generation !== generation) return;
            b.setDisabled(true);
            void this.owner.decide(data, "deny");
          }),
      );
      if (publish)
        actions.addButton((b) => {
          if (data.media_warning)
            b.setButtonText("Accept warning and publish").setWarning();
          else
            b.setButtonText(
              files.length > 1
                ? "Approve and publish all " + files.length + " notes"
                : "Approve and publish",
            ).setCta();
          b.onClick(() => {
            if (this.generation !== generation) return;
            b.setDisabled(true);
            void this.owner.decide(data, "approve");
          });
        });
    } catch (e) {
      if (this.generation === generation) {
        content.empty();
        warn(content, errorText(e));
      }
    }
  }
}
