import type { App } from "obsidian";
import { reviewFiles, type Author, type Pending } from "./approval-client";
import { localContext } from "./approval-diff";

export function eligible(row: Pending) {
  return (
    row.status === "awaiting_approval" &&
    row.media_warning === false &&
    !row.publication_blocker
  );
}

// A queued click may spend time behind another publication. Poll only the
// read side of the verification gate. Never repeat a decision.
export async function checkedPreview(
  app: App,
  author: Author,
  row: Pending,
  acceptedWarning: boolean,
  closed: () => boolean,
) {
  for (let attempt = 0; ; attempt++) {
    if (closed()) throw new Error("Approval inbox disabled.");
    const data = await author.inspect(row.proposal_id);
    const files = reviewFiles(data);
    const paths = row.paths ?? [row.path];
    if (
      data.receipt.proposal_id !== row.proposal_id ||
      data.receipt.preview_version !== row.preview_version ||
      data.receipt.status !== "awaiting_approval" ||
      data.media_warning !== acceptedWarning ||
      files.length !== paths.length ||
      files.some((file, index) => file.path !== paths[index])
    )
      throw new Error("The request changed. Review it individually.");
    if (data.publication_blocker === "sync_pending" && attempt < 15) {
      await new Promise((resolve) => window.setTimeout(resolve, 2000));
      continue;
    }
    if (data.publication_blocker)
      throw new Error("Publication is blocked. Check the earlier save.");
    for (const file of files)
      if (!(await localContext(app, file)))
        throw new Error(
          "Cannot verify the local note. Review it individually.",
        );
    return data;
  }
}

// Disabled buttons don't consistently receive pointer events in Chromium.
// The wrapper owns the timer, while the button remains natively disabled.
export function approveAllControl(
  parent: HTMLElement,
  count: number,
  approve: () => void,
) {
  const gate = parent.createDiv({ cls: "vc-approve-all" });
  const button = gate.createEl("button", {
    text: "Approve all (" + count + ")",
  });
  button.disabled = true;
  if (!count) return;
  gate.title = "Hover for 3 seconds, then click to publish these requests.";
  let timer: number | undefined;
  function disarm() {
    if (timer !== undefined) window.clearTimeout(timer);
    timer = undefined;
    button.disabled = true;
    gate.toggleClass("vc-arming", false);
    window.removeEventListener("blur", disarm);
  }
  gate.onmouseenter = () => {
    if (!document.hasFocus()) return;
    disarm();
    window.addEventListener("blur", disarm);
    gate.toggleClass("vc-arming", true);
    timer = window.setTimeout(() => {
      if (document.hasFocus()) button.disabled = false;
    }, 3000);
  };
  gate.onmouseleave = disarm;
  button.onclick = () => {
    if (button.disabled || !document.hasFocus()) return;
    disarm();
    approve();
  };
  return () => {
    disarm();
    gate.onmouseenter = gate.onmouseleave = button.onclick = null;
  };
}
