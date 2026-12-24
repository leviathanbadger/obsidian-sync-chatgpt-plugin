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
import { approveAllControl, checkedPreview, eligible } from "./approval-batch";

interface Job {
  row: Pending;
  decision: Decision;
  reviewed?: Detail;
}

export class Approvals {
  private alerts = new ApprovalAlerts(() => this.open());
  private dialog?: Inbox;
  private closed = false;
  private polling?: Promise<void>;
  private timer: number;
  private jobs = new Map<string, Job>();
  rows?: Pending[];
  last?: { id: string; message: string };

  get busy() {
    return this.jobs.size > 0;
  }
  progress(id: string) {
    const job = this.jobs.get(id);
    if (!job) return;
    if (job !== this.jobs.values().next().value) return "Queued…";
    return job.decision === "approve" ? "Approving…" : "Denying…";
  }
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
    this.dialog?.refreshing();
    return (this.polling ??= this.refreshQueue());
  }
  private async refreshQueue() {
    try {
      const rows = await this.author.list();
      if (this.closed || this.busy) return;
      this.bar.setText("Edits · " + rows.length);
      this.bar.toggleClass("vc-pending", !!rows.length);
      this.alerts.update(rows, document.hasFocus());
      this.rows = rows;
      this.dialog?.queue(rows);
    } catch (e) {
      if (this.closed || this.busy) return;
      this.bar.setText("Edits · offline");
      this.dialog?.queue(this.rows ?? [], errorText(e));
    } finally {
      // A dialog opening after delivery needs a new poll, even in the same tick.
      this.polling = undefined;
    }
  }
  decide(detail: Detail, decision: Decision) {
    const { proposal_id, preview_version, status } = detail.receipt;
    const row: Pending = {
      proposal_id,
      preview_version,
      status,
      path: detail.path,
      paths: reviewFiles(detail).map((file) => file.path),
      media_warning: detail.media_warning,
      rebased: detail.receipt.resolution.rebased,
    };
    this.enqueue([{ row, decision, reviewed: detail }]);
  }
  approveAll(rows: Pending[]) {
    if (this.busy || this.polling || rows !== this.rows) return;
    this.enqueue(
      rows.filter(eligible).map((row) => ({ row, decision: "approve" })),
    );
  }
  private enqueue(jobs: Job[]) {
    if (
      this.closed ||
      !jobs.length ||
      jobs.some((j) => this.jobs.has(j.row.proposal_id))
    )
      return;
    const running = this.busy;
    for (const job of jobs) this.jobs.set(job.row.proposal_id, job);
    this.dialog?.started();
    if (!running) void this.processJobs();
  }
  private async processJobs() {
    await this.polling;
    let first = true;
    // The author serializes saves. Keep receiving decisions from the UI
    // while a previous request publishes and waits for reader verification.
    for (const [id, job] of this.jobs) {
      if (this.closed) return;
      let result;
      try {
        const detail =
          job.reviewed && (first || job.decision === "deny")
            ? job.reviewed
            : await checkedPreview(
                this.app,
                this.author,
                job.row,
                !!job.reviewed?.media_warning,
                () => this.closed,
              );
        if (this.closed) return;
        result = await this.author.decide(
          detail.receipt,
          job.decision,
          reviewFiles(detail).map((file) => file.path),
        );
      } catch (e) {
        result = { message: errorText(e), completed: false };
      }
      if (this.closed) return;
      this.jobs.delete(id);
      const blocked = "blocked" in result && result.blocked;
      if (!result.completed && this.busy) {
        result.message += " Stopped. Remaining decisions were not sent.";
        this.jobs.clear();
      }
      this.last = blocked ? undefined : { id, message: result.message };
      if (!this.busy) {
        new Notice(result.message, 12000);
        this.dialog?.finished(
          result.completed,
          blocked && first && job.reviewed ? id : undefined,
        );
        void this.poll();
        return;
      }
      this.rows = this.rows?.filter((row) => row.proposal_id !== id);
      this.dialog?.progress();
      first = false;
    }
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
  private disarm?: () => void;
  private waiting = false;
  private cards?: HTMLElement;
  private reset() {
    this.disarm?.();
    this.disarm = undefined;
    this.cards = undefined;
    this.contentEl.empty();
  }

  constructor(
    private owner: Approvals,
    private closed: () => void,
  ) {
    super(owner.app);
  }
  onOpen() {
    this.modalEl.addClass("vc-inbox");
    this.setTitle("Review edits · " + visible(this.owner.author.vault));
    this.list();
  }
  onClose() {
    this.generation++;
    this.closed();
    this.reset();
  }
  private list() {
    this.generation++;
    this.reviewing = undefined;
    this.listing = true;
    if (this.owner.rows) this.draw(this.owner.rows);
    else this.contentEl.setText("Checking the approval queue…");
    void this.owner.poll();
  }
  refreshing() {
    if (!this.listing || !this.cards) return;
    this.disarm?.();
    this.cards.setAttribute("aria-busy", "true");
    this.cards.toggleClass("vc-refreshing", true);
    this.cards.inert = true;
  }
  started() {
    this.generation++;
    this.reviewing = undefined;
    this.initial = false;
    const rows = this.owner.rows ?? [];
    this.waiting = rows.length <= 1;
    this.listing = !this.waiting;
    if (this.listing) this.draw(rows);
    else {
      this.reset();
      this.contentEl.setText(
        "Waiting for the author. Closing this window will not cancel the decision.",
      );
    }
  }
  progress() {
    if (this.listing) this.draw(this.owner.rows ?? []);
  }
  finished(completed: boolean, resumeId?: string) {
    this.closeIfEmpty = completed;
    if (this.waiting) {
      this.waiting = false;
      this.listing = true;
    }
    if (this.listing) this.resumeId = resumeId;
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
        if (
          row.preview_version !== review.receipt.preview_version ||
          row.status !== review.receipt.status ||
          row.publication_blocker !== review.publication_blocker
        )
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
    this.draw(rows, error);
  }
  private draw(rows: Pending[], error?: string) {
    const generation = ++this.generation;
    const el = this.contentEl;
    const scroll = this.cards ? el.scrollTop : 0;
    this.reset();
    const toolbar = el.createDiv({ cls: "vc-row" });
    toolbar.createEl("strong", { text: "Waiting for review" });
    const actions = toolbar.createDiv({ cls: "vc-row" });
    const refresh = actions.createEl("button", { text: "Refresh" });
    refresh.disabled = this.owner.busy;
    refresh.onclick = () => {
      if (this.generation === generation) void this.owner.poll();
    };
    const count = error || this.owner.busy ? 0 : rows.filter(eligible).length;
    if (rows.length) {
      this.disarm = approveAllControl(actions, count, () => {
        if (this.generation === generation) this.owner.approveAll(rows);
      });
      if (count)
        meta(
          el,
          "Hover for 3 seconds, then click to publish. Warnings and conflicts need individual review.",
        );
    }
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
    if (error) warn(el, error);
    if (rows[0]?.publication_blocker)
      warn(el, blockerMessage(rows[0].publication_blocker));
    const cards = el.createDiv({ cls: "vc-requests" });
    this.cards = cards;
    if (error) {
      cards.inert = true;
      cards.toggleClass("vc-refreshing", true);
    }
    if (!rows.length && !error) meta(cards, "No edits need your attention.");
    for (const row of rows) {
      const item = cards.createDiv({ cls: "vc-card" });
      const header = item.createDiv({ cls: "vc-row" });
      header.createEl("strong", {
        text: visible(row.paths?.join("  +  ") ?? row.path),
      });
      const state = this.owner.progress(row.proposal_id);
      const review = header.createEl("button", { text: state ?? "Review" });
      review.disabled = !!state || !!error;
      if (state) review.addClass("vc-progress");
      review.onclick = () => {
        if (generation === this.generation && !review.disabled && !cards.inert)
          void this.inspect(row);
      };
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
    el.scrollTop = scroll;
  }
  private async inspect(row: Pending) {
    const generation = ++this.generation;
    this.reviewing = undefined;
    this.listing = false;
    const el = this.contentEl;
    this.reset();
    el.createEl("button", { text: "← All requests" }).onclick = () =>
      this.list();
    const content = el.createDiv({ text: "Loading preview…" });
    try {
      // Desktop reads can briefly fail while another decision holds
      // writer.lock. Retry only inspection, and only for this view.
      let data: Detail;
      for (let attempt = 0; ; attempt++) {
        const publishing = this.owner.busy;
        try {
          data = await this.owner.author.inspect(row.proposal_id);
          break;
        } catch (e) {
          if (this.generation !== generation) return;
          if (!publishing || attempt >= 5) throw e;
          content.setText("Processing another decision. Retrying preview…");
          await new Promise((resolve) => window.setTimeout(resolve, 1500));
          if (this.generation !== generation) return;
        }
      }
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
        content.createEl("button", { text: "Reload preview" }).onclick = () =>
          void this.inspect(row);
      }
    }
  }
}
