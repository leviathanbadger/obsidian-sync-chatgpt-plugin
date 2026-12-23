import { build } from "esbuild";
import { copyFile, readFile } from "node:fs/promises";

// Keep the bundled parser's license notices in the three-file installation.
const notices = await Promise.all(
  [
    "diff/LICENSE",
    "markdown-it/LICENSE",
    "entities/LICENSE",
    "linkify-it/LICENSE",
    "mdurl/LICENSE",
    "punycode.js/LICENSE-MIT.txt",
    "uc.micro/LICENSE.txt",
  ].map(
    async (path) =>
      path + "\n" + (await readFile("node_modules/" + path, "utf8")),
  ),
);
await build({
  entryPoints: ["src/main.ts"],
  bundle: true,
  platform: "node",
  format: "cjs",
  target: "es2022",
  external: [
    "obsidian",
    "electron",
    "@electron/remote",
    "@codemirror/view",
    "@codemirror/state",
  ],
  outfile: "dist/main.js",
  minify: true,
  footer: { js: notices.join("\n").replace(/^/gm, "// ") },
});
for (const file of ["manifest.json", "styles.css"])
  await copyFile(file, "dist/" + file);
