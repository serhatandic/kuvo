// The Marketplace list's signing script, on a copy of what it reads with made-up keys pinned.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";

const root = path.resolve(import.meta.dirname, "..");
const keeper = "box/crates/kuvo_keeper/src";
const pair = () => {
  const { privateKey, publicKey } = crypto.generateKeyPairSync("ed25519");
  return { private: privateKey.export({ type: "pkcs8", format: "der" }).toString("base64"), pem: privateKey.export({ type: "pkcs8", format: "pem" }),
    public: Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("base64") };
};

function checkout(t, { own, offline }) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-marketplace-list-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const repo = path.join(home, "repo");
  for (const file of ["scripts/marketplace-list.mjs", "catalog/index.json", `${keeper}/marketplace_key.rs`, `${keeper}/manifest.rs`]) {
    fs.mkdirSync(path.dirname(path.join(repo, file)), { recursive: true });
    fs.copyFileSync(path.join(root, file), path.join(repo, file));
  }
  const pin = (file, name, key) => {
    const text = fs.readFileSync(path.join(repo, keeper, file), "utf8");
    const next = text.replace(new RegExp(`^(pub const ${name}: &str = )".*";$`, "m"), (_, start) => `${start}"${key}";`);
    fs.writeFileSync(path.join(repo, keeper, file), next);
  };
  if (own) pin("marketplace_key.rs", "MARKETPLACE_KEY", own);
  if (offline) pin("manifest.rs", "OFFLINE_UPDATE_KEY", offline);
  const run = (args, env = {}) => {
    const done = spawnSync(process.execPath, [path.join(repo, "scripts/marketplace-list.mjs"), ...args],
      { encoding: "utf8", env: { HOME: home, PATH: process.env.PATH, ...env } });
    return { status: done.status, said: done.stdout + done.stderr };
  };
  return { home, repo, run };
}

test("the list is signed with the pinned key or the offline one, and nothing says the key", t => {
  const own = pair(), offline = pair();
  const { home, repo, run } = checkout(t, { own: own.public, offline: offline.public });
  const out = path.join(home, ".kuvo-code-build/marketplace/signed.json");
  const file = path.join(home, "key.txt");
  fs.writeFileSync(file, `${own.private}\n`);
  for (const [env, key] of [[{ KUVO_MARKETPLACE_KEY: own.private }, own], [{ KUVO_MARKETPLACE_KEY_FILE: file }, own], [{ KUVO_MARKETPLACE_KEY: offline.pem }, offline]]) {
    const signed = run(["sign"], env);
    assert.equal(signed.status, 0, signed.said);
    assert.ok(!signed.said.includes(key.private) && !fs.readFileSync(out, "utf8").includes(key.private));
    const { list, signature, key: named } = JSON.parse(fs.readFileSync(out, "utf8"));
    const bytes = fs.readFileSync(path.join(repo, "catalog/index.json"));
    assert.ok(Buffer.from(list, "base64").equals(bytes));
    assert.equal(Buffer.from(named, "base64url").toString("base64"), key.public);
    const half = crypto.createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: named }, format: "jwk" });
    assert.ok(crypto.verify(null, Buffer.concat([Buffer.from("kuvo-marketplace v1\n"), bytes]), half, Buffer.from(signature, "base64")));
    assert.equal(run(["verify", out]).status, 0);
    assert.equal(run(["check-key"], env).status, 0);
  }
  const envelope = JSON.parse(fs.readFileSync(out, "utf8"));
  fs.writeFileSync(out, JSON.stringify({ ...envelope, list: Buffer.from("{}").toString("base64") }));
  assert.match(run(["verify", out]).said, /signature doesn't match/);
});

test("no other key signs it, and none while the test key is pinned", t => {
  const own = pair(), other = pair();
  const { home, repo, run } = checkout(t, { own: own.public });
  const refused = run(["sign"], { KUVO_MARKETPLACE_KEY: other.private });
  assert.notEqual(refused.status, 0);
  assert.match(refused.said, /isn't a key this checkout pins/);
  assert.match(run(["sign"], { KUVO_MARKETPLACE_KEY: "not a key" }).said, /isn't a private key/);
  assert.match(run(["sign"]).said, /give the key/);
  assert.match(run(["sign", path.join(repo, "signed.json")], { KUVO_MARKETPLACE_KEY: own.private }).said, /outside the repository/);
  assert.ok(!fs.existsSync(path.join(home, ".kuvo-code-build")) && !fs.existsSync(path.join(repo, "signed.json")));

  const source = fs.readFileSync(path.join(root, keeper, "marketplace_key.rs"), "utf8");
  const before = checkout(t, { own: source.match(/TEST_MARKETPLACE_KEY: &str = "(.*)"/)[1] });
  assert.match(before.run(["sign"], { KUVO_MARKETPLACE_KEY: own.private }).said, /test key is still pinned/);
});
