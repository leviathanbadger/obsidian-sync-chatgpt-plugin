import { Notice, Setting, type ToggleComponent } from "obsidian";
import type Companion from "./main";
import { errorText } from "./client";
import { matchFocus, matchLabel } from "./selection";
import { highlight } from "./highlight";
import type { Match } from "./types";

// Core Search has no plugin slot. Keep its input, results and settings intact.
// Reattach only our controls if Obsidian replaces the pane.
export class SearchPane {
  private toggle?: ToggleComponent;
  private setting?: Setting;
  private results?: HTMLElement;
  private request?: AbortController;
  private timer?: number;
  private query?: string;
  private observer: MutationObserver;
  constructor(
    private root: HTMLElement,
    private plugin: Companion,
  ) {
    this.observer = new MutationObserver(() => this.update());
    this.observer.observe(root, { childList: true, subtree: true });
    root.addEventListener("input", this.update);
    this.update();
  }
  update = () => {
    const settings = this.root.querySelector<HTMLElement>(".search-params");
    const input = this.root.querySelector<HTMLInputElement>(
      ".global-search-input-container input",
    );
    if (!settings || !input) return;
    if (this.setting?.settingEl.parentElement !== settings) {
      this.setting?.settingEl.remove();
      this.setting = new Setting(settings)
        .setName("Search MCP notes and media")
        .addToggle((toggle) => {
          this.toggle = toggle;
          toggle
            .setValue(this.plugin.options.search)
            .onChange((value) => this.plugin.enableSearch(value));
        });
      this.setting.settingEl.addClass("vc-search-setting");
    }
    const enabled = this.plugin.options.search;
    if (this.toggle?.getValue() !== enabled) this.toggle?.setValue(enabled);
    const query = enabled ? input.value.trim() : "";
    if (
      this.query === query &&
      (!query || this.results?.parentElement === settings.parentElement)
    )
      return;
    this.clear();
    this.query = query;
    if (!query) return;
    const region = (this.results = createDiv({ cls: "vc-results" }));
    settings.after(region);
    const label = region.createDiv({ cls: "vc-label", text: "Searching MCP…" });
    const { signal } = (this.request = new AbortController());
    this.timer = window.setTimeout(async () => {
      try {
        const matches = await this.plugin.reader.search(query, signal);
        if (signal.aborted) return;
        label.setText(
          matches.length ? "MCP matches · " + matches.length : "No MCP matches",
        );
        for (const match of matches) this.add(region, match);
      } catch (e) {
        if (!signal.aborted) label.setText(errorText(e));
      }
    }, 350);
  };
  private add(region: HTMLElement, match: Match) {
    const focus = matchFocus(match);
    const row = region.createEl("button", { cls: "vc-match" });
    row.createSpan({ cls: "vc-kind", text: matchLabel(match) });
    highlight(row.createEl("strong"), match, "path");
    highlight(row.createDiv(), match, "snippet");
    row.onclick = async () => {
      const { vault, workspace } = this.plugin.app;
      const file = vault.getFileByPath(match.path);
      if (!file || file.extension !== "md") {
        new Notice("This note isn’t available locally.");
        return;
      }
      try {
        await workspace.getLeaf(false).openFile(file);
        if (focus) this.plugin.review(file, focus);
      } catch {
        new Notice("Couldn’t open this note.");
      }
    };
  }
  refresh() {
    this.query = undefined;
    this.update();
  }
  private clear() {
    window.clearTimeout(this.timer);
    this.request?.abort();
    this.results?.remove();
  }
  destroy() {
    this.observer.disconnect();
    this.root.removeEventListener("input", this.update);
    this.setting?.settingEl.remove();
    this.clear();
  }
}
