// Isolated fixture. Log only the known case to count requests.
const http = require("node:http");
const png = Buffer.from(process.argv[1], "base64");
http.createServer((request, response) => {
  const headers = request.headers;
  if (request.method !== "GET" || headers.host !== "images.test:8080" ||
      headers.authorization || headers.cookie || headers.referer) {
    response.writeHead(403).end();
    return;
  }
  const path = request.url.split("?")[0].slice(1);
  const type = { "Content-Type": "image/png" };
  switch (path) {
    case "ok.png":
    case "ok": response.writeHead(200, type).end(png); break;
    case "missing": response.writeHead(404).end("sensitive"); break;
    case "redirect.png":
    case "redirect": response.writeHead(302, { Location: "/ok" }).end(); break;
    case "fake.png":
    case "fake": response.writeHead(200, type).end(png.subarray(0, 12)); break;
    case "wrong": response.writeHead(200, { "Content-Type": "image/jpeg" }).end(png); break;
    case "big": response.writeHead(200, { ...type, "Content-Length": 9000000 }).end(); break;
    case "stream":
      response.writeHead(200, type);
      response.write(png);
      response.end(Buffer.alloc(8 * 1024 * 1024));
      break;
    default: response.writeHead(404).end(); return;
  }
  console.log(path);
}).listen(8080);
