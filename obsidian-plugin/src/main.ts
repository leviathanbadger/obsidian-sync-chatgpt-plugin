import {
  MarkdownView,
  Notice,
  Plugin,
  PluginSettingTab,
  Setting,
  setIcon,
  setTooltip,
  type TFile,
} from "obsidian";
import { Reader, validPort, errorText } from "./client";
import { imageActions } from "./images";
import { Review, type Destination } from "./review";
import { SearchPane } from "./search";
import { Author } from "./approval-client";
import { Approvals } from "./approvals";

const APPROVAL_VAULT = "vault-companion:approval-vault";

interface Options {
  port: number;
  vault: string;
  search: boolean;
}
interface Action {
  button: HTMLElement;
  path?: string;
  request?: AbortController;
}

export default class Companion extends Plugin {
  options: Options = { port: 8765, vault: "", search: false };
  reader!: Reader;
  private actions = new Map<MarkdownView, Action>();
  private searches = new Map<HTMLElement, SearchPane>();
  private reviews = new Set<Review>();
  private active = false;
  private approvalBar!: HTMLElement;
  approvals?: Approvals;

  async onload() {
    const saved = await this.loadData();
    if (validPort(saved?.port)) this.options.port = saved.port;
    if (typeof saved?.vault === "string")
      this.options.vault = saved.vault.trim();
    this.options.search = saved?.search === true;
    this.approvalBar = this.addStatusBarItem();
    this.approvalBar.addClass("mod-clickable");
    this.approvalBar.hide();
    this.approvalBar.setAttribute("aria-label", "Review pending edits");
    this.addCommand({
      id: "approve-edits",
      name: "Review pending edits",
      callback: () => {
        if (this.approvals) this.approvals.open();
        else
          new Notice(
            "Enable local edit approvals in Vault Companion settings first.",
          );
      },
    });
    this.connect();
    this.addSettingTab(new Preferences(this));
    this.registerEditorExtension(
      imageActions((file, at) => this.review(file, at)),
    );
    this.addCommand({
      id: "review",
      name: "View note details",
      checkCallback: (checking) => {
        const file = this.app.workspace.getActiveFile();
        if (!file || file.extension !== "md") return false;
        if (!checking) this.review(file);
        return true;
      },
    });
    const { workspace, vault } = this.app;
    this.active = true;
    workspace.onLayoutReady(() => {
      if (this.active) this.sync();
    });
    const sync = () => this.sync();
    this.registerEvent(workspace.on("layout-change", sync));
    this.registerEvent(workspace.on("file-open", sync));
    this.registerEvent(workspace.on("active-leaf-change", sync));
    this.registerEvent(vault.on("rename", sync));
    this.registerInterval(window.setInterval(() => this.sync(true), 60000));
    // Core Search also changes its input programmatically, without input events.
    this.registerInterval(
      window.setInterval(() => {
        if (this.options.search)
          for (const pane of this.searches.values()) pane.update();
      }, 500),
    );
  }
  onunload() {
    this.active = false;
    this.disconnect();
  }
  private disconnect() {
    this.approvals?.close();
    this.approvals = undefined;
    for (const modal of this.reviews) modal.close();
    this.reader?.close();
    for (const pane of this.searches.values()) pane.destroy();
    this.searches.clear();
    for (const action of this.actions.values()) {
      action.request?.abort();
      action.button.remove();
    }
    this.actions.clear();
  }
  connect() {
    this.disconnect();
    this.reader = new Reader(
      this.options.port,
      this.options.vault || this.app.vault.getName(),
    );
    this.startApprovals();
    if (this.active) this.sync();
  }
  private startApprovals() {
    this.approvals?.close();
    this.approvals = undefined;
    if (
      process.platform === "win32" &&
      this.app.loadLocalStorage(APPROVAL_VAULT) === this.reader.vault
    )
      this.approvals = new Approvals(
        this.app,
        new Author(this.reader.vault),
        this.approvalBar,
      );
  }
  enableApprovals(enabled: boolean) {
    this.app.saveLocalStorage(
      APPROVAL_VAULT,
      enabled ? this.reader.vault : null,
    );
    this.startApprovals();
    this.approvals?.open();
  }
  enableSearch(value: boolean) {
    this.options.search = value;
    for (const pane of this.searches.values()) pane.update();
    void this.saveData(this.options);
  }
  private sync(refresh = false) {
    if (!this.active) return;
    const w = this.app.workspace;
    const views = new Set(
      w
        .getLeavesOfType("markdown")
        .map((l) => l.view)
        .filter((v): v is MarkdownView => v instanceof MarkdownView),
    );
    for (const [view, action] of this.actions) {
      if (!views.has(view) || !view.containerEl.contains(action.button)) {
        action.request?.abort();
        action.button.remove();
        this.actions.delete(view);
      }
    }
    for (const view of views) {
      let action = this.actions.get(view);
      if (!action) {
        const button = view.addAction(
          "notebook-tabs",
          "View note details",
          () => {
            if (view.file) this.review(view.file);
          },
        );
        button.addClass("vc-note");
        action = { button };
        this.actions.set(view, action);
      }
      const path = view.file?.path;
      if (path && (path !== action.path || refresh)) {
        if (path !== action.path) this.badge(action, 0);
        action.path = path;
        action.request?.abort();
        const { signal } = (action.request = new AbortController());
        const current = action;
        this.reader
          .count(path, signal)
          .then((n) => {
            if (!signal.aborted) this.badge(current, n);
          })
          .catch(() => {
            if (!signal.aborted) this.badge(current, undefined);
          });
      }
    }
    const roots = new Set(
      w.getLeavesOfType("search").map((l) => l.view.containerEl),
    );
    for (const [el, pane] of this.searches)
      if (!roots.has(el)) {
        pane.destroy();
        this.searches.delete(el);
      }
    for (const el of roots)
      if (!this.searches.has(el))
        this.searches.set(el, new SearchPane(el, this));
  }
  private badge(action: Action, count: number | undefined) {
    const label =
      "View note details" +
      (count === undefined
        ? " · Comments unavailable"
        : count
          ? " · " + count + " agent comment" + (count === 1 ? "" : "s")
          : "");
    setIcon(action.button, count ? "messages-square" : "notebook-tabs");
    setTooltip(action.button, label);
    action.button.setAttribute("aria-label", label);
    action.button.toggleClass("vc-comments", !!count);
  }
  review(file: TFile, destination?: Destination) {
    const modal = new Review(
      this.app,
      this.reader,
      file,
      destination,
      (n) => {
        for (const action of this.actions.values())
          if (action.path === file.path) {
            action.request?.abort();
            this.badge(action, n);
          }
      },
      () => {
        this.sync(true);
        for (const pane of this.searches.values()) pane.refresh();
      },
      () => this.reviews.delete(modal),
    );
    this.reviews.add(modal);
    modal.open();
  }
}

class Preferences extends PluginSettingTab {
  constructor(private companion: Companion) {
    super(companion.app, companion);
  }
  display() {
    const el = this.containerEl;
    el.empty();
    const plugin = this.companion;
    const { options } = plugin;
    let port = String(options.port),
      vault = options.vault;
    new Setting(el)
      .setName("Local reader port")
      .setDesc("The plugin connects directly to 127.0.0.1 on this computer.")
      .addText((t) =>
        t.setValue(port).onChange((value) => {
          port = value;
        }),
      );
    new Setting(el)
      .setName("Server vault name")
      .setDesc("Leave blank to use the current vault’s name.")
      .addText((t) =>
        t
          .setPlaceholder(this.app.vault.getName())
          .setValue(vault)
          .onChange((value) => {
            vault = value;
          }),
      );
    new Setting(el).setName("Connection").addButton((b) =>
      b.setButtonText("Save and test").onClick(async () => {
        if (!/^\d+$/.test(port) || !validPort(Number(port))) {
          new Notice("Enter a port between 1 and 65535.");
          return;
        }
        options.port = Number(port);
        options.vault = vault.trim();
        plugin.connect();
        this.display();
        try {
          await plugin.saveData(options);
          await plugin.reader.check();
          new Notice("Connected to the configured vault.");
        } catch (e) {
          new Notice(errorText(e));
        }
      }),
    );
    if (process.platform === "win32") {
      new Setting(el)
        .setName("Review edits on this computer")
        .setDesc(
          "Use Docker Desktop kubectl to review and publish edits for " +
            plugin.reader.vault +
            ". Checks every 30 seconds and alerts you in the background. Requires a trusted vault and the updated author.",
        )
        .addToggle((t) =>
          t.setValue(!!plugin.approvals).onChange((enabled) => {
            if (enabled && vault.trim() !== options.vault) {
              new Notice(
                "Save the server vault name before enabling approvals.",
              );
              t.setValue(false);
              return;
            }
            plugin.enableApprovals(enabled);
          }),
        );
    }
    new Setting(el)
      .setName("Search MCP notes and media")
      .setDesc(
        "Send search text to the local reader and show additional matches in Search.",
      )
      .addToggle((t) =>
        t
          .setValue(options.search)
          .onChange((value) => plugin.enableSearch(value)),
      );
  }
}
