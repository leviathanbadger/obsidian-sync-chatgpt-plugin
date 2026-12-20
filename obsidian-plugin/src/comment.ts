import MarkdownIt, { type Token } from "markdown-it";
import type { App, TFile } from "obsidian";

// Agent text is untrusted. Build a passive subset of reading view without
// passing it to Obsidian's installed Markdown postprocessors or HTML parser.
const parser = new MarkdownIt({ html: false, linkify: true });
// A bare filename like Index.md should never turn into an external domain.
parser.linkify.set({ fuzzyLink: false, fuzzyEmail: false });
parser.inline.ruler.before("link", "wikilink", (state, silent) => {
  if (state.linkLevel || !["[", "!"].includes(state.src.charAt(state.pos)))
    return false;
  const match = /^(!?)\[\[([^\[\]|\n]+)(?:\|([^\]\n]*))?\]\]/.exec(
    state.src.slice(state.pos, state.posMax),
  );
  if (!match) return false;
  if (!silent) {
    const token = state.push(match[1] ? "wiki_embed" : "wiki_link", "", 0);
    token.attrSet("href", match[2]!.trim());
    token.content = match[3]?.trim() || match[2]!.trim();
  }
  state.pos += match[0].length;
  return true;
});

type OpenNote = (file: TFile, subpath: string, newTab: boolean) => void;

function reference(
  parent: HTMLElement,
  token: Token,
  app: App,
  source: TFile,
  open: OpenNote,
) {
  const wiki = token.type.startsWith("wiki_");
  const embed = token.type === "image" || token.type === "wiki_embed";
  const raw = String(token.attrGet("src") ?? token.attrGet("href") ?? "");
  const label = token.content || raw;
  function inactive() {
    return parent.createSpan({
      cls: "vc-unresolved",
      text: token.nesting ? "" : label,
      attr: { title: raw },
    });
  }
  if (/^https?:\/\//i.test(raw)) {
    const url = URL.parse(raw);
    if (!url || url.username || url.password) return inactive();
    return parent.createEl("a", {
      cls: "external-link",
      text: token.nesting ? "" : label,
      attr: {
        href: url.href,
        title: url.href,
        rel: "noopener noreferrer",
        target: "_blank",
      },
    });
  }

  // Markdown destinations are URL encoded. Wikilinks are literal vault names.
  let target = raw;
  if (!wiki) {
    try {
      target = decodeURIComponent(raw);
    } catch {
      return inactive();
    }
  }
  const path = target.split("#", 1)[0]!;
  if (!target || /[:\\\x00-\x1f]|^\/\//.test(path)) return inactive();
  const subpath = target.slice(path.length);
  const file = path
    ? app.metadataCache.getFirstLinkpathDest(path, source.path)
    : source;
  if (!file) return inactive();
  if (embed && /^(png|jpe?g|webp|gif|avif|bmp)$/i.test(file.extension)) {
    const image = parent.createEl("img", {
      attr: {
        alt: label,
        loading: "lazy",
        src: app.vault.getResourcePath(file),
      },
    });
    const size = wiki && /^(\d{1,4})(?:x(\d{1,4}))?$/.exec(label);
    if (size) {
      image.width = Number(size[1]);
      if (size[2]) image.height = Number(size[2]);
    }
    return image;
  }
  const link = parent.createEl("a", {
    text: token.nesting ? "" : label,
    attr: {
      role: "link",
      tabindex: "0",
      title: file.path + subpath,
    },
  });
  link.onclick = (event) => {
    event.preventDefault();
    event.stopPropagation();
    open(file, subpath, event.ctrlKey || event.metaKey);
  };
  link.onkeydown = (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      open(file, subpath, event.ctrlKey || event.metaKey);
    }
  };
  return link;
}

export function renderComment(
  card: HTMLElement,
  body: string,
  app: App,
  source: TFile,
  open: OpenNote,
) {
  const root = card.createDiv({ cls: "vc-comment markdown-rendered" });
  const stack: HTMLElement[] = [root];
  function render(tokens: Token[]) {
    for (const token of tokens) {
      if (token.hidden) continue;
      const parent = stack.at(-1)!;
      if (token.nesting === -1) {
        stack.pop();
      } else if (token.type === "inline") {
        render(token.children ?? []);
      } else if (token.type === "link_open") {
        stack.push(reference(parent, token, app, source, open));
      } else if (token.nesting === 1) {
        // Only built-in structural tags. Never copy arbitrary token attributes.
        const child = parent.ownerDocument.createElement(token.tag);
        if (token.tag === "ol")
          child.setAttribute("start", String(token.attrGet("start") ?? 1));
        parent.append(child);
        stack.push(child);
      } else if (
        token.type === "image" ||
        token.type === "wiki_link" ||
        token.type === "wiki_embed"
      ) {
        reference(parent, token, app, source, open);
      } else if (token.type === "code_inline") {
        parent.createEl("code", { text: token.content });
      } else if (token.type === "fence" || token.type === "code_block") {
        parent.createEl("pre").createEl("code", { text: token.content });
      } else if (token.type === "hr") {
        parent.createEl("hr");
      } else if (token.type === "hardbreak" || token.type === "softbreak") {
        parent.createEl("br");
      } else {
        parent.append(token.content);
      }
    }
  }
  try {
    render(parser.parse(body, {}));
  } catch {
    // Keep the rest of the review usable even on malformed Markdown.
    root.setText(body);
  }
}
