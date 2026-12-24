import { createServer } from "node:http";
import { createHash, createHmac } from "node:crypto";
import { readFileSync, statSync } from "node:fs";

createServer(async (request, response) => {
  try {
    let body = "";
    for await (const chunk of request) body += chunk;
    const sign = prefix => createHmac("sha256", "b".repeat(64)).update(prefix + body).digest("base64");
    const { vault, path, revision, since } = JSON.parse(body);
    const pulled = path === "Plan.md" ? "/tmp/pulled" : "/tmp/pulled-second";
    if (request.headers["x-verification"] === sign("request:") &&
        vault === "Fixture" && ["Plan.md","Second.md"].includes(path) &&
        statSync(pulled).mtimeMs >= (since + 1) * 1000 &&
        revision === "sha256:" + createHash("sha256").update(readFileSync(pulled)).digest("hex")) {
      response.end(sign("confirmed:"));
      return;
    }
  } catch { /* Pull missing */ }
  response.writeHead(409).end();
}).listen(9092, "127.0.0.1");
