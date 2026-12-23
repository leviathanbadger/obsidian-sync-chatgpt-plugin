import { build } from "esbuild";

export async function load(file, options = {}) {
  const { outputFiles } = await build({
    entryPoints: ["src/" + file + ".ts"],
    platform: "node",
    bundle: true,
    format: "esm",
    external: ["electron", "@electron/remote"],
    write: false,
    ...options,
  });
  return import(
    "data:text/javascript;base64," +
      Buffer.from(outputFiles[0].contents).toString("base64")
  );
}
