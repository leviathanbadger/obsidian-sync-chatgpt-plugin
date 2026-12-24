import { execFile } from "node:child_process";
import { join } from "node:path";
import { homedir } from "node:os";

type Status = "awaiting_approval" | "conflicted";
export type Decision = "approve" | "deny";
type Blocker = "sync_pending" | "recovery_required";

export function blockerMessage(blocker: Blocker) {
  return blocker === "sync_pending"
    ? "Waiting for the reader to verify an earlier save in this vault. Publishing will become available after verification and a fresh preview check."
    : "An earlier save in this vault needs operator recovery before you can publish.";
}

function publicationBlocker(value: unknown): Blocker | undefined {
  if (value == null) return undefined;
  if (value === "sync_pending" || value === "recovery_required") return value;
  throw new Error(unavailable);
}
export interface Version {
  proposal_id: string;
  status: Status;
  preview_version: number;
}
export interface Pending extends Version {
  paths?: string[];
  publication_blocker?: Blocker;
  path: string;
  media_warning: boolean;
  queued_at_unix_ms?: number;
  expires_at_unix?: number;
  rebased: boolean;
}
interface Media {
  subject: {
    kind: string;
    private_network?: boolean;
    path?: string;
    url?: string;
    video_id?: string;
    sha256?: string;
  };
  analysis: {
    status: string;
    description?: string;
    moderation?: string[];
    reason?: string;
    metadata?: {
      format: string;
      width: number;
      height: number;
      size_bytes: number;
      sha256: string;
    };
  };
}
export interface Detail {
  publication_blocker?: Blocker;
  path: string;
  media_warning: boolean;
  receipt: Version & {
    additional_files?: AdditionalFile[];
    origin?: { kind: string };
    expires_at_unix?: number;
    conflicts: { reason: string; operation_id?: string }[];
    resolution: {
      rebased: boolean;
      locations: {
        operation: string;
        original_line: number;
        resolved_line: number;
      }[];
    };
    media_review: Media[];
    screening?: { checked: number; unavailable: boolean; categories: string[] };
    approval_history?: {
      preview_version: number;
      mode: string;
      simulation: boolean;
      would_auto_approve: boolean;
      reasons: string[];
    }[];
    preview: {
      offset: number;
      removed: string;
      inserted: string;
      before_revision: string;
      after_revision: string;
      outcomes: {
        id: string;
        status: string;
        reason?: string;
        line?: number;
        heading_level?: number;
      }[];
    };
  };
}

type AdditionalFile = { path: string } & Pick<
  Detail["receipt"],
  "preview" | "resolution" | "conflicts" | "media_review" | "screening"
>;

// Carry the one proposal identity across every displayed file. Never accept
// an identity, policy decision or lifecycle state from a child diff.
export function reviewFiles(detail: Detail): Detail[] {
  return [
    detail,
    ...(detail.receipt.additional_files ?? []).map((file) => ({
      path: file.path,
      media_warning: detail.media_warning,
      receipt: {
        ...detail.receipt,
        additional_files: undefined,
        approval_history: undefined,
        preview: file.preview,
        resolution: file.resolution,
        conflicts: file.conflicts,
        media_review: file.media_review,
        screening: file.screening,
      },
    })),
  ];
}

const selector = String.raw`jsonpath={range .spec.template.spec.containers[*]}{.name}{"\t"}{.env[?(@.name=="VAULT")].value}{"\n"}{end}`;
const unavailable =
  "Author unavailable. Check Docker Desktop, the writer deployment and vault name.";
const uncertain =
  "Decision outcome unknown. Check the proposal status before taking further action.";
type Run = (
  args: string[],
  input?: string,
  signal?: AbortSignal,
) => Promise<string>;

const run: Run = (args, input, signal) =>
  new Promise((resolve, reject) => {
    // Never search the vault for an executable or use a path from synced settings.
    const exe = join(
      process.env.ProgramFiles || "C:\\Program Files",
      "Docker",
      "Docker",
      "resources",
      "bin",
      "kubectl.exe",
    );
    const child = execFile(
      exe,
      ["--context", "docker-desktop", "--namespace", "mcp", ...args],
      {
        cwd: homedir(),
        windowsHide: true,
        signal,
        timeout: signal ? 15000 : 300000,
        maxBuffer: 8 * 1024 * 1024,
        env: {
          SystemRoot: process.env.SystemRoot,
          USERPROFILE: homedir(),
          TEMP: process.env.TEMP,
          TMP: process.env.TMP,
          LOCALAPPDATA: process.env.LOCALAPPDATA,
          APPDATA: process.env.APPDATA,
        },
        encoding: "utf8",
      },
      (err, stdout) => (err ? reject(new Error(unavailable)) : resolve(stdout)),
    );
    child.stdin?.on("error", () => reject(new Error(unavailable)));
    child.stdin?.end(input);
  });

function isVersion(v: Version) {
  return (
    typeof v?.proposal_id === "string" &&
    /^[0-9a-f]{64}\.[0-9a-f-]{36}$/.test(v.proposal_id) &&
    Number.isSafeInteger(v.preview_version) &&
    v.preview_version > 0 &&
    (v.status === "awaiting_approval" || v.status === "conflicted")
  );
}

// Render invisible control and bidi characters as literals in all review text.
export function visible(value: string) {
  return value.replace(
    /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2066-\u2069\ufeff]/gu,
    (c) => "\\u{" + c.codePointAt(0)!.toString(16) + "}",
  );
}

export function outcome(status: string, transfer?: string) {
  switch (transfer) {
    case "verified":
    case "reconciled":
      return "Published and verified by the reader.";
    case "publishing":
      return "Publishing to Sync. Check progress again shortly. Do not resubmit.";
    case "published":
      return "Published. Independent verification is still pending. Do not resubmit.";
    case "uncertain":
      return "Sync outcome uncertain. Check the author before taking further action.";
  }
  if (status === "denied") return "Proposal denied.";
  if (status === "recovery_required")
    return "Operator recovery required. Do not resubmit.";
  return (
    "Current proposal status: " + visible(status.replaceAll("_", " ")) + "."
  );
}

export class Author {
  private container?: string;
  private lifetime = new AbortController();
  constructor(
    readonly vault: string,
    private execute: Run = run,
  ) {}
  close() {
    this.lifetime.abort();
  }

  private async request(action: { kind: string; [key: string]: unknown }) {
    const signal = this.lifetime.signal;
    let sent = false;
    try {
      if (!this.container) {
        const rows = await this.execute(
          ["get", "deployment", "obsidian-writer-mcp", "-o", selector],
          undefined,
          signal,
        );
        const candidates = rows
          .split(/\r?\n/)
          .map((row) => row.split("\t"))
          .filter(
            ([name, vault]) =>
              /^author-(0|[1-9]\d{0,3})$/.test(name ?? "") &&
              vault?.replaceAll("$$", () => "$") === this.vault,
          );
        if (candidates.length !== 1) throw new Error();
        this.container = candidates[0]![0]!;
      }
      signal.throwIfAborted();
      const decision = action.kind === "decide";
      sent = decision;
      // Once dispatched, let the author finish even if Obsidian closes the modal.
      const raw = await this.execute(
        [
          "exec",
          "-i",
          "deployment/obsidian-writer-mcp",
          "-c",
          this.container,
          "--",
          "obsidian-writer-mcp",
          "desktop-review",
          "/etc/obsidian-mcp/config.yaml",
        ],
        JSON.stringify({ vault: this.vault, action }),
        decision ? undefined : signal,
      );
      const response = JSON.parse(raw);
      if (
        response.vault !== this.vault ||
        (!response.result && typeof response.error !== "string")
      )
        throw new Error();
      return response;
    } catch {
      this.container = undefined;
      throw new Error(sent ? uncertain : unavailable);
    }
  }
  async list(): Promise<Pending[]> {
    const result = (await this.request({ kind: "list" })).result;
    const pending = result?.pending;
    if (
      !Array.isArray(pending) ||
      !pending.every((item) => isVersion(item) && typeof item.path === "string")
    )
      throw new Error(unavailable);
    const blocker = publicationBlocker(result.publication_blocker);
    if (blocker) for (const item of pending) item.publication_blocker = blocker;
    return pending;
  }
  async status(proposal_id: string) {
    const r = (await this.request({ kind: "inspect", proposal_id })).result
      ?.receipt;
    if (r?.proposal_id !== proposal_id || typeof r.status !== "string")
      throw new Error(unavailable);
    return outcome(r.status, r.transfer?.state);
  }
  async inspect(proposal_id: string): Promise<Detail> {
    const data = (await this.request({ kind: "inspect", proposal_id })).result;
    const r = data?.receipt;
    if (!isVersion(r) || r.proposal_id !== proposal_id)
      throw new Error(
        "Proposal is no longer awaiting review. Refresh the queue.",
      );
    if (
      typeof data.path !== "string" ||
      typeof data.media_warning !== "boolean" ||
      typeof r.preview?.removed !== "string" ||
      typeof r.preview?.inserted !== "string" ||
      !Array.isArray(r.media_review) ||
      !Array.isArray(r.preview.outcomes) ||
      !Array.isArray(r.conflicts)
    )
      throw new Error(unavailable);
    const files = r.additional_files;
    if (
      files !== undefined &&
      (!Array.isArray(files) ||
        files.length > 7 ||
        files.some(
          (file: AdditionalFile) =>
            !file ||
            typeof file.path !== "string" ||
            typeof file.preview?.removed !== "string" ||
            typeof file.preview?.inserted !== "string" ||
            !Array.isArray(file.preview.outcomes) ||
            !Array.isArray(file.media_review) ||
            !Array.isArray(file.conflicts) ||
            !file.resolution,
        ) ||
        new Set([data.path, ...files.map((file: AdditionalFile) => file.path)])
          .size !==
          files.length + 1)
    )
      throw new Error(unavailable);
    data.publication_blocker = publicationBlocker(data.publication_blocker);
    return data;
  }
  async decide(version: Version, decision: Decision, reviewedPaths?: string[]) {
    if (
      !isVersion(version) ||
      (decision === "approve" && version.status !== "awaiting_approval")
    )
      throw new Error("This proposal cannot be approved.");
    const { proposal_id, status, preview_version } = version;
    const response = await this.request({
      kind: "decide",
      proposal_id,
      status,
      preview_version,
      decision,
      ...(reviewedPaths && reviewedPaths.length > 1
        ? { reviewed_paths: reviewedPaths }
        : {}),
    });
    // Another publication can start after inspection. Only a definite
    // pre-save rejection permits returning straight to review.
    if (
      decision === "approve" &&
      response.error &&
      (response.error_code === "sync_pending" ||
        response.error === "Resolve pending Headless Sync first")
    )
      return {
        message: "Approval was not recorded. " + blockerMessage("sync_pending"),
        completed: false,
        blocked: true,
      };
    if (response.error)
      throw new Error(
        visible(response.error) + ". Refresh and review the current state.",
      );
    if (typeof response.result?.status !== "string") throw new Error(uncertain);
    const { status: result, transfer } = response.result;
    return {
      message: outcome(result, transfer?.state),
      completed:
        result === "denied" ||
        result === "unchanged" ||
        (result === "saved_locally" &&
          ["published", "verified", "reconciled"].includes(transfer?.state)),
    };
  }
}
