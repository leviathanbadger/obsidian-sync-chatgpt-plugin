import { build } from "esbuild";
import { copyFile } from "node:fs/promises";
await build({
  entryPoints: ["src/main.ts"],
  bundle: true,
  platform: "node",
  format: "cjs",
  target: "es2022",
  external: ["obsidian", "@codemirror/view", "@codemirror/state"],
  outfile: "dist/main.js",
  minify: true,
});
for (const file of ["manifest.json", "styles.css"])
  await copyFile(file, "dist/" + file);
