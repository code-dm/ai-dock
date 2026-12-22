// CI 用：在本机用 HTTPS 提供发布目录，模拟正式的下载服务器（响应头与 deploy/shared/nginx.conf.template 一致）。
// 用法：node release-server.mjs <目录>；目录里有 scripts/、release/、server.crt、server.key
import { createReadStream, readFileSync, statSync } from "node:fs";
import { createServer } from "node:https";
import { join, normalize } from "node:path";

const root = process.argv[2];
const tls = { cert: readFileSync(join(root, "server.crt")), key: readFileSync(join(root, "server.key")) };
createServer(tls, (req, res) => {
  const host = (req.headers.host ?? "").split(":")[0];
  const path = normalize(new URL(req.url, "https://x").pathname);
  let file = null;
  if (host.startsWith("get.")) file = join(root, "scripts", path);
  if (host.startsWith("dl.") && path.replaceAll("\\", "/").startsWith("/aidock/")) file = join(root, "release", path.slice(7));
  let size;
  try {
    const s = statSync(file);
    size = s.isFile() ? s.size : undefined;
  } catch {}
  console.log(`${size === undefined ? 404 : 200} ${host}${req.url}`);
  if (size === undefined) return res.writeHead(404).end("not found");
  const text = host.startsWith("get.");
  res.writeHead(200, { "content-type": text ? "text/plain; charset=utf-8" : "application/octet-stream", "content-length": size });
  createReadStream(file).pipe(res);
}).listen(443, () => console.log("已启动"));
