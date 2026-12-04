// A stored release, never a source build. Extract only the members the tests
// need, after checking the signed manifest and archive bytes.
import assert from "node:assert/strict";
import { createHash, createPublicKey, verify } from "node:crypto";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

let extracted;
export function releasedPack(folder = process.env.KUVO_CONFORMANCE_BRIDGE) {
  if (!folder) return null;
  const envelope = JSON.parse(fs.readFileSync(path.join(folder, "boxes.json")));
  const bytes = Buffer.from(envelope.manifest, "base64");
  const key = createPublicKey({ type: "spki", format: "der",
    key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), Buffer.from(envelope.key, "base64url")]) });
  assert.ok(verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), key, Buffer.from(envelope.signature, "base64")), "stored release signature");
  const manifest = JSON.parse(bytes);
  assert.match(manifest.version, /^\d+\.\d+\.\d+(-beta\.\d+)?$/);
  assert.equal(manifest.kuvo, "box/1");
  assert.notEqual(manifest.launch, "rust");
  const name = path.posix.basename(new URL(manifest.pack.url).pathname);
  assert.equal(name, `box-${manifest.version}.tar.gz`);
  const archive = path.join(folder, name);
  const data = fs.readFileSync(archive);
  assert.equal(createHash("sha256").update(data).digest("hex"), manifest.pack.sha256);
  assert.equal(data.length, manifest.pack.size);
  return { archive, manifest };
}
export function releasedFixture(name) {
  assert.ok(["kuvo-link.js", "kuvo-agents.js", "kuvo-start", "kuvo-setsid"].includes(name));
  const folder = process.env.KUVO_CONFORMANCE_BRIDGE;
  if (!folder) return undefined;
  if (!extracted) {
    const { archive } = releasedPack(folder);
    extracted = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-release-fixture-"));
    process.once("exit", () => fs.rmSync(extracted, { recursive: true, force: true }));
    for (const member of ["kuvo-link.js", "kuvo-agents.js", "kuvo-start", "kuvo-setsid"]) {
      const bytes = execFileSync("tar", ["-xOzf", archive, `./bin/${member}`], { maxBuffer: 32 * 1024 * 1024 });
      assert.ok(bytes.length, member);
      fs.writeFileSync(path.join(extracted, member), bytes, { mode: 0o700 });
    }
  }
  return path.join(extracted, name);
}
