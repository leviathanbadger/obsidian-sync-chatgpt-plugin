import type { Version } from "./approval-client";

interface Taskbar {
  badge(count: number): void;
  flash(on: boolean): void;
}

function windowsTaskbar(): Taskbar | undefined {
  if (process.platform !== "win32") return;
  try {
    // Obsidian versions differ in which Electron facilities they expose.
    const electron = require("electron");
    const remote = electron.remote ?? require("@electron/remote");
    const win = remote.getCurrentWindow();
    return {
      flash: (on) => win.flashFrame(on),
      badge(count) {
        if (!count) {
          win.setOverlayIcon(null, "");
          return;
        }
        const canvas = document.createElement("canvas");
        canvas.width = canvas.height = 64;
        const ctx = canvas.getContext("2d")!;
        ctx.fillStyle = "#bf263f";
        ctx.beginPath();
        ctx.arc(32, 32, 32, 0, 2 * Math.PI);
        ctx.fill();
        ctx.fillStyle = "#fff";
        ctx.font =
          "bold " + (count > 99 ? 29 : count > 9 ? 37 : 46) + "px Segoe UI";
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(count > 99 ? "99+" : String(count), 32, 31);
        const image = (
          remote.nativeImage ?? electron.nativeImage
        ).createFromDataURL(canvas.toDataURL());
        win.setOverlayIcon(image, count + " edits need review");
      },
    };
  } catch {
    return;
  }
}

export class ApprovalAlerts {
  private previous = new Set<string>();
  private toast?: Notification;
  private flashing = false;
  private painted = 0;
  constructor(
    private open: () => void,
    private taskbar = windowsTaskbar(),
  ) {}

  focus() {
    this.toast?.close();
    this.toast = undefined;
    if (this.flashing) {
      try {
        this.taskbar?.flash(false);
      } catch {
        /* Window closed. */
      }
      this.flashing = false;
    }
  }

  update(rows: Version[], focused: boolean) {
    const keys = new Set(
      rows.map((r) => [r.proposal_id, r.preview_version, r.status].join("/")),
    );
    const fresh = Array.from(keys).some((k) => !this.previous.has(k));
    this.previous = keys;
    if (!keys.size || focused) this.focus();
    if (this.taskbar && this.painted !== keys.size) {
      try {
        this.taskbar.badge(keys.size);
        this.painted = keys.size;
      } catch {
        /* Overlay support is optional. */
      }
    }
    if (!fresh || focused) return;
    if (this.taskbar) {
      try {
        this.taskbar.flash(true);
        this.flashing = true;
        return;
      } catch {
        /* Fall through to native notifications. */
      }
    }
    try {
      this.toast?.close();
      const toast = new Notification("Vault Companion", {
        body:
          keys.size === 1
            ? "An edit needs review."
            : keys.size + " edits need review.",
      });
      toast.onclick = () => {
        if (this.toast === toast) {
          window.focus();
          this.open();
        }
      };
      this.toast = toast;
    } catch {
      /* The status bar remains available when notifications are blocked. */
    }
  }
  close() {
    this.update([], true);
  }
}
