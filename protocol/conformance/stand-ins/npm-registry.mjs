import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";

/** npm's registry, as far as the boxes ask it: an agent's newest, by dist-tag (`said.latest`,
 * `said.alpha`; `said.fails`: it can't say), and the archives it was given to `publish`. `asked` is
 * every address it was asked for. */
export async function registry(latest, name = "@openai/codex") {
  const said = { latest };
  const asked = [];
  const published = new Map();
  let url;
  const server = http.createServer((ask, answer) => {
    asked.push(ask.url);
    const archive = published.get(ask.url);
    if (archive) {
      answer.writeHead(200, { "content-type": "application/octet-stream" });
      answer.end(archive);
      return;
    }
    const at = ask.url.lastIndexOf("/");
    const [wanted, version] = [decodeURIComponent(ask.url.slice(1, at)), ask.url.slice(at + 1)];
    const packed = published.get(`/-/${encodeURIComponent(wanted)}/${version}.tgz`);
    const found = packed
      ? { version, dist: { tarball: `${url}/-/${encodeURIComponent(wanted)}/${version}.tgz`, integrity: `sha512-${createHash("sha512").update(packed).digest("base64")}` } }
      : wanted === name && typeof said[version] === "string" && { version: said[version] };
    answer.writeHead(said.fails ? 500 : found ? 200 : 404, { "content-type": "application/json" });
    answer.end(found ? JSON.stringify({ name: wanted, ...found }) : "{}");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  url = `http://127.0.0.1:${server.address().port}`;
  return {
    said, asked, url,
    /** `version` of `wanted`, with `files` (what's in each, by its path) as programs, packed in `scratch`. */
    publish(wanted, version, files, scratch) {
      const folder = fs.mkdtempSync(path.join(scratch, "release-"));
      for (const [file, content] of Object.entries(files)) {
        fs.mkdirSync(path.dirname(path.join(folder, file)), { recursive: true });
        fs.writeFileSync(path.join(folder, file), content, { mode: 0o755 });
      }
      const packed = execFileSync("tar", ["-czf", "-", "-C", folder, "package"], { env: { ...process.env, COPYFILE_DISABLE: "1" }, maxBuffer: 1 << 26 });
      published.set(`/-/${encodeURIComponent(wanted)}/${version}.tgz`, packed);
      fs.rmSync(folder, { recursive: true });
    },
    close: () => new Promise((done) => server.close(done)),
  };
}
