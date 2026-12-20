import { build } from "esbuild";

export async function load(file) {
  const { outputFiles } = await build({
    entryPoints: ["src/" + file + ".ts"],
    platform: "node",
    bundle: true,
    format: "esm",
    write: false,
  });
  return import(
    "data:text/javascript;base64," +
      Buffer.from(outputFiles[0].contents).toString("base64")
  );
}
