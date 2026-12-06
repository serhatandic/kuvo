// Signed release media for the update and add scenarios: test signing keys, envelopes, a Linux
// installer's media and the engine feed it names.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { Worker } from "node:worker_threads";
import { gzipSync } from "node:zlib";

import { write } from "./adapter.mjs";

export const keypair = () => {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  return {
    privateKey,
    key: publicKey.export({ type: "spki", format: "der" }).subarray(-32).toString("base64url"),
  };
};
export const digest = bytes => createHash("sha256").update(bytes).digest("hex");
export const encode = body => Buffer.from(JSON.stringify(body));
export const envelope = (body, signer, claimed = signer.key) => ({
  key: claimed,
  manifest: encode(body).toString("base64"),
  signature: sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), encode(body)]), signer.privateKey).toString("base64"),
});

export const targets = {
  "darwin:arm64": "aarch64-apple-darwin",
  "darwin:x64": "x86_64-apple-darwin",
  "linux:arm64": "aarch64-unknown-linux-musl",
  "linux:x64": "x86_64-unknown-linux-musl",
  "win32:arm64": "aarch64-pc-windows-gnullvm",
  "win32:x64": "x86_64-pc-windows-gnullvm",
};
export const target = targets[`${process.platform}:${process.arch}`];

/**
 * The tested program as a release ships it: without its symbols (box/Cargo.toml's release profile).
 * A debug build's symbols alone are over 200 MB, and the updater refuses a pack over 100 MB
 * (`MAX_PACK`), about three times a real one. Elsewhere than on a Mac, build it without them
 * (docs/testing.md).
 */
const stripped = new Map();
export function releaseProgram(binary) {
  if (process.platform !== "darwin" || binary.typescript) return binary.file;
  if (!stripped.has(binary.file)) {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-release-program-"));
    process.once("exit", () => fs.rmSync(folder, { recursive: true, force: true }));
    const file = path.join(folder, "kuvo-box");
    // (The keeper beside it too, where it's built: a release's files are taken from this folder.)
    const keeper = path.join(path.dirname(binary.file), "kuvo-keeper");
    for (const [from, to] of [[binary.file, file], [keeper, path.join(folder, "kuvo-keeper")]]) {
      if (!fs.existsSync(from)) continue;
      execFileSync("/usr/bin/strip", ["-o", to, from], { stdio: ["ignore", "ignore", "pipe"] });
      // (strip keeps only a linker's own signature valid, and a Mac runs no program with a broken one.)
      execFileSync("/usr/bin/codesign", ["--force", "--sign", "-", to], { stdio: ["ignore", "ignore", "pipe"] });
    }
    stripped.set(binary.file, file);
  }
  return stripped.get(binary.file);
}

export async function engineFeed(t, release, fixture, { damageFirst = !fixture, holdDownload = false } = {}) {
  const executable = process.platform === "win32" ? "opencode.exe" : "opencode";
  const source = path.join(release, "engine-source");
  const engine = path.join(source, "package/bin", executable);
  if (fixture) {
    write(engine, fixture, { mode: 0o700 });
  } else if (process.platform === "win32") {
    fs.mkdirSync(path.dirname(engine), { recursive: true });
    fs.copyFileSync(process.execPath, engine);
  } else {
    write(engine, '#!/bin/sh\n[ "$1" = --version ]\n', { mode: 0o700 });
  }
  const archive = path.join(release, "engine.tar.gz");
  const packed = spawnSync("tar", ["czf", archive, "-C", source, "package"], { encoding: "utf8", timeout: 90000 });
  assert.equal(packed.status, 0, packed.stderr);
  const calls = path.join(release, "engine-downloads");
  const feed = new Worker(String.raw`
    const { createServer } = require("node:http");
    const { appendFileSync, createReadStream, existsSync } = require("node:fs");
    const { parentPort, workerData } = require("node:worker_threads");
    let requests = 0;
    let hold = workerData.holdDownload;
    const waiting = [];
    const send = response => createReadStream(workerData.archive).pipe(response);
    parentPort.on("message", message => {
      if (message === "release") {
        hold = false;
        for (const response of waiting.splice(0)) send(response);
      }
    });
    const server = createServer((request, response) => {
      if (request.url !== "/engine.tar.gz") {
        response.writeHead(404).end(); return;
      }
      appendFileSync(workerData.calls, "download\n");
      if (!existsSync(workerData.archive)) { response.writeHead(404).end(); return; }
      if (++requests === 1 && workerData.damageFirst) { response.end("incomplete download"); return; }
      if (hold) waiting.push(response);
      else send(response);
    });
    server.listen(0, "127.0.0.1", () => parentPort.postMessage(server.address().port));
  `, { eval: true, workerData: { archive, calls, damageFirst, holdDownload } });
  t.after(() => feed.terminate());
  const [port] = await once(feed, "message");
  return {
    archive, calls, executable, engine, releaseDownload: () => feed.postMessage("release"),
    build: {
      url: `http://127.0.0.1:${port}/engine.tar.gz`,
      integrity: "sha512-" + createHash("sha512").update(fs.readFileSync(archive)).digest("base64"),
    },
  };
}

export async function linuxInstallMedia(t, binary, root, key, beforeStart = "", engine = `#!/bin/sh\n[ "$1" = --version ] && echo 2.2.6\n`) {
  const media = path.join(root, "media");
  const tree = path.join(media, "files");
  const version = "0.8.0";
  const pin = "2.2.6";
  const starter = fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8")
    .replaceAll("@ENGINE@", pin).replace("#!/bin/sh\n", `#!/bin/sh\n${beforeStart}`);
  const payload = {
    "bin/box-version": Buffer.from(version + "\n"),
    "bin/kuvo-start": Buffer.from(starter),
    "bin/kuvo-box": fs.readFileSync(releaseProgram(binary)),
  };
  for (const [file, bytes] of Object.entries(payload)) write(path.join(tree, file), bytes, { mode: 0o700 });
  write(path.join(tree, "box.json"), encode({ kuvo: "box/1", version, engine: pin, launch: "rust",
    files: Object.fromEntries(Object.entries(payload).map(([file, bytes]) => [file, digest(bytes)])) }));
  const archive = path.join(media, "move.tar");
  const packed = spawnSync("tar", ["cf", archive, "-C", tree, "box.json", "bin"], { encoding: "utf8", timeout: 90000 });
  assert.equal(packed.status, 0, packed.stderr);
  const bytes = gzipSync(fs.readFileSync(archive), { level: 1 });
  write(path.join(media, "move.tar.gz"), bytes);
  const pack = { url: "https://example.invalid/move.tar.gz", sha256: digest(bytes) };
  const feed = await engineFeed(t, media, engine);
  const arch = process.arch === "arm64" ? "aarch64" : "x86_64";
  write(path.join(media, "boxes.json"), encode(envelope({ kuvo: "box/1", version, engine: pin, launch: "rust", spreads: true,
    pack, packs: { [target]: pack }, linux: { [arch]: feed.build } }, key)));
  fs.copyFileSync(new URL("../../box/resources/install/kuvo-install", import.meta.url), path.join(media, "kuvo-install"));
  fs.copyFileSync(binary.file, path.join(media, "kuvo-install-bin"));
  return { media, tree, version, pack, bytes, feed };
}
