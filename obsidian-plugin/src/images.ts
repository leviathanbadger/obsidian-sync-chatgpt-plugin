import { EditorView, ViewPlugin } from "@codemirror/view";
import {
  editorInfoField,
  editorLivePreviewField,
  setIcon,
  setTooltip,
  type TFile,
} from "obsidian";

// Obsidian creates this toolbar asynchronously as each image enters the viewport.
// Resolve the current CodeMirror position at click time, never by viewport index.
export function imageActions(
  open: (
    file: TFile,
    at: { line: number; target: string; source: string },
  ) => void,
) {
  return ViewPlugin.fromClass(
    class {
      private observer: MutationObserver;
      constructor(private view: EditorView) {
        this.observer = new MutationObserver((records) => {
          for (const change of records)
            for (const node of change.addedNodes) {
              if (node.nodeType !== 1) continue;
              const el = node as HTMLElement;
              if (el.matches(".edit-block-button")) this.attach(el);
              else
                el.querySelectorAll<HTMLElement>(".edit-block-button").forEach(
                  (button) => this.attach(button),
                );
            }
        });
        this.observer.observe(view.contentDOM, {
          childList: true,
          subtree: true,
        });
        view.contentDOM
          .querySelectorAll<HTMLElement>(".edit-block-button")
          .forEach((button) => this.attach(button));
      }
      private attach(edit: HTMLElement) {
        const toolbar = edit.parentElement;
        const embed = toolbar?.closest<HTMLElement>(".image-embed");
        if (
          !toolbar ||
          !embed ||
          toolbar.querySelector(".vc-image") ||
          embed.closest(".cm-content") !== this.view.contentDOM ||
          embed.closest(".markdown-embed")
        )
          return;
        const button = toolbar.createDiv({
          cls: "embed-action vc-image",
          attr: {
            role: "button",
            tabindex: "0",
            "aria-label": "View AI description",
            contenteditable: "false",
          },
        });
        toolbar.insertBefore(button, edit);
        setIcon(button, "scan-eye");
        setTooltip(button, "View AI description");
        const activate = (event: Event) => {
          event.preventDefault();
          event.stopPropagation();
          const { state } = this.view;
          const file = state.field(editorInfoField, false)?.file;
          if (!file || !state.field(editorLivePreviewField, false)) return;
          const line = state.doc.lineAt(this.view.posAtDOM(embed)).number;
          open(file, {
            line,
            target: embed.getAttribute("src") ?? "",
            source: state.doc.toString(),
          });
        };
        button.onmousedown = (e) => {
          e.preventDefault();
          e.stopPropagation();
        };
        button.onclick = activate;
        button.onkeydown = (e) => {
          if (e.key === "Enter" || e.key === " ") activate(e);
        };
      }
      destroy() {
        this.observer.disconnect();
        this.view.contentDOM
          .querySelectorAll(".vc-image")
          .forEach((el) => el.remove());
      }
    },
  );
}
