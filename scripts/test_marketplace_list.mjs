// The Marketplace list's signing script, on a copy of what it reads with made-up keys pinned.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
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

const signedBy = ({ private: key }, list) => {
  const bytes = Buffer.from(JSON.stringify(list)), priv = crypto.createPrivateKey({ key: Buffer.from(key, "base64"), format: "der", type: "pkcs8" });
  return JSON.stringify({ list: bytes.toString("base64"), signature: crypto.sign(null, Buffer.concat([Buffer.from("kuvo-marketplace v1\n"), bytes]), priv).toString("base64"),
    key: crypto.createPublicKey(priv).export({ format: "jwk" }).x });
};

/** A checkout with everything committed, and the address its script reads the published list from. */
async function checkout(t, { own, offline }) {
  const published = { status: 404, body: "" };
  const server = http.createServer((_req, res) => res.writeHead(published.status).end(published.body));
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-marketplace-list-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const repo = path.join(home, "repo");
  fs.cpSync(path.join(root, "catalog"), path.join(repo, "catalog"), { recursive: true });
  for (const file of ["scripts/marketplace-list.mjs", `${keeper}/marketplace_key.rs`, `${keeper}/manifest.rs`]) {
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
  const script = path.join(repo, "scripts/marketplace-list.mjs"), text = fs.readFileSync(script, "utf8");
  assert.equal(text.split("https://api.kuvo.run/v1/marketplace/signed").length, 2);
  fs.writeFileSync(script, text.replace("https://api.kuvo.run/v1/marketplace/signed", `http://127.0.0.1:${server.address().port}/`));
  const git = (...args) => {
    const done = spawnSync("git", ["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false", ...args], { cwd: repo, encoding: "utf8", env: { HOME: home, PATH: process.env.PATH } });
    assert.equal(done.status, 0, done.stderr);
  };
  const commit = () => { git("add", "-A"); git("commit", "-qm", "Change"); };
  git("init", "-q");
  commit();
  const run = (args, env = {}) => new Promise(resolve => {
    const child = spawn(process.execPath, [script, ...args], { env: { HOME: home, PATH: process.env.PATH, ...env }, stdio: ["ignore", "pipe", "pipe"] });
    let said = "";
    for (const from of [child.stdout, child.stderr]) from.on("data", more => { said += more; });
    child.on("close", status => resolve({ status, said }));
  });
  return { home, repo, run, commit, published };
}

test("the list is signed with the pinned key or the offline one, and nothing says the key", async t => {
  const own = pair(), offline = pair();
  const { home, repo, run } = await checkout(t, { own: own.public, offline: offline.public });
  const out = path.join(home, ".kuvo-code-build/marketplace/signed.json");
  const file = path.join(home, "key.txt");
  fs.writeFileSync(file, `${own.private}\n`);
  for (const [env, key] of [[{ KUVO_MARKETPLACE_KEY: own.private }, own], [{ KUVO_MARKETPLACE_KEY_FILE: file }, own], [{ KUVO_MARKETPLACE_KEY: offline.pem }, offline]]) {
    const signed = await run(["sign"], env);
    assert.equal(signed.status, 0, signed.said);
    assert.ok(!signed.said.includes(key.private) && !fs.readFileSync(out, "utf8").includes(key.private));
    const { list, signature, key: named } = JSON.parse(fs.readFileSync(out, "utf8"));
    const bytes = fs.readFileSync(path.join(repo, "catalog/index.json"));
    const { signed: when, ...sent } = JSON.parse(Buffer.from(list, "base64"));
    assert.deepEqual(sent, JSON.parse(bytes));
    assert.ok(Math.abs(Date.parse(when) - Date.now()) < 60_000, "the day it was signed is in what's signed");
    assert.equal(Buffer.from(named, "base64url").toString("base64"), key.public);
    const half = crypto.createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: named }, format: "jwk" });
    assert.ok(crypto.verify(null, Buffer.concat([Buffer.from("kuvo-marketplace v1\n"), Buffer.from(list, "base64")]), half, Buffer.from(signature, "base64")));
    assert.equal((await run(["verify", out])).status, 0);
    assert.equal((await run(["check-key"], env)).status, 0);
  }
  const envelope = JSON.parse(fs.readFileSync(out, "utf8"));
  fs.writeFileSync(out, JSON.stringify({ ...envelope, list: Buffer.from("{}").toString("base64") }));
  assert.match((await run(["verify", out])).said, /signature doesn't match/);
});

test("no other key signs it, and none while the test key is pinned", async t => {
  const own = pair(), other = pair();
  const { home, repo, run } = await checkout(t, { own: own.public });
  const refused = await run(["sign"], { KUVO_MARKETPLACE_KEY: other.private });
  assert.notEqual(refused.status, 0);
  assert.match(refused.said, /isn't a key this checkout pins/);
  assert.match((await run(["sign"], { KUVO_MARKETPLACE_KEY: "not a key" })).said, /isn't a private key/);
  assert.match((await run(["sign"])).said, /give the key/);
  assert.match((await run(["sign", path.join(repo, "signed.json")], { KUVO_MARKETPLACE_KEY: own.private })).said, /outside the repository/);
  assert.ok(!fs.existsSync(path.join(home, ".kuvo-code-build")) && !fs.existsSync(path.join(repo, "signed.json")));

  const source = fs.readFileSync(path.join(root, keeper, "marketplace_key.rs"), "utf8");
  const before = await checkout(t, { own: source.match(/TEST_MARKETPLACE_KEY: &str = "(.*)"/)[1] });
  assert.match((await before.run(["sign"], { KUVO_MARKETPLACE_KEY: own.private })).said, /test key is still pinned/);
});

test("only what's committed, built, listed once and newer than the published list is signed", async t => {
  const own = pair(), other = pair(), offline = pair();
  const { home, repo, run, commit, published } = await checkout(t, { own: own.public, offline: offline.public });
  const out = path.join(home, ".kuvo-code-build/marketplace/signed.json"), index = path.join(repo, "catalog/index.json");
  const list = JSON.parse(fs.readFileSync(index, "utf8")), good = fs.readFileSync(index);
  const refused = async why => {
    const done = await run(["sign"], { KUVO_MARKETPLACE_KEY: own.private });
    assert.notEqual(done.status, 0, done.said);
    assert.match(done.said, why);
    assert.ok(!fs.existsSync(out));
  };
  const listed = change => { const next = structuredClone(list); change(next); fs.writeFileSync(index, JSON.stringify(next, null, 2) + "\n"); };

  listed(next => { next.apps[0].url = "https://elsewhere.invalid/mcp"; });
  await refused(/commit what changed here first/);
  commit();
  await refused(/isn't what catalog\/build\.ts makes/);
  listed(next => { next.apps.push(next.apps[0]); });
  commit();
  await refused(/apps has "[a-z0-9-]+" twice/);
  fs.writeFileSync(index, good);
  commit();
  fs.writeFileSync(path.join(repo, "catalog/more.txt"), "Not committed.");
  await refused(/commit what changed here first/);
  fs.rmSync(path.join(repo, "catalog/more.txt"));

  // What's published says its revision only with its signature.
  Object.assign(published, { status: 503, body: "" });
  await refused(/published list couldn't be read.*503/);
  Object.assign(published, { status: 200, body: "<html>" });
  await refused(/published list couldn't be read.*isn't JSON/);
  published.body = signedBy(other, { ...list, revision: 1 });
  await refused(/the published list isn't signed with a key this checkout pins/);
  published.body = JSON.stringify({ ...JSON.parse(signedBy(own, { ...list, revision: 1 })), list: Buffer.from(JSON.stringify({ ...list, revision: 0 })).toString("base64") });
  await refused(/the published list's signature doesn't match/);
  for (const key of [own, offline]) {
    published.body = signedBy(key, list);
    await refused(new RegExp(`revision ${list.revision} is published`));
  }
  published.body = signedBy(own, { ...list, revision: list.revision - 1 });
  const done = await run(["sign"], { KUVO_MARKETPLACE_KEY: own.private });
  assert.equal(done.status, 0, done.said);
  assert.doesNotMatch(done.said, /Nothing is published yet/);

  // Never far above it, the first one either.
  fs.rmSync(out);
  const build = path.join(repo, "catalog/build.ts"), source = fs.readFileSync(build, "utf8");
  const at = revision => {
    fs.writeFileSync(build, source.replace(/revision: \d+,/, `revision: ${revision},`));
    fs.writeFileSync(index, JSON.stringify({ ...list, revision }, null, 2) + "\n");
    commit();
  };
  at(list.revision + 100);
  await refused(/more than 100 above the published/);
  Object.assign(published, { status: 404, body: "" });
  await refused(/more than 100 above the published 0/);
  at(100);
  const first = await run(["sign"], { KUVO_MARKETPLACE_KEY: own.private });
  assert.equal(first.status, 0, first.said);
  assert.match(first.said, /Nothing is published yet \(404\)/);
  assert.equal((await run(["release"])).status, 0);
});

test("a release needs a list signed with the Marketplace key itself", async t => {
  const own = pair(), offline = pair();
  const { home, run } = await checkout(t, { own: own.public, offline: offline.public });
  assert.match((await run(["release"])).said, /no list signed with the pinned key/);
  assert.equal((await run(["sign"], { KUVO_MARKETPLACE_KEY: offline.private })).status, 0);
  const out = path.join(home, ".kuvo-code-build/marketplace/signed.json");
  assert.equal((await run(["verify", out])).status, 0);
  assert.match((await run(["release"])).said, /isn't signed with the Marketplace key/);
  fs.rmSync(out);
  assert.equal((await run(["sign"], { KUVO_MARKETPLACE_KEY: own.private })).status, 0);
  assert.equal((await run(["release"])).status, 0);
});

test("while the test key is pinned, only the offline key signs, over a list it published itself", async t => {
  const offline = pair(), test = pair();
  const { repo, run, commit, published } = await checkout(t, { own: test.public, offline: offline.public });
  const source = path.join(repo, keeper, "marketplace_key.rs");
  fs.writeFileSync(source, fs.readFileSync(source, "utf8").replace(/^(pub const TEST_MARKETPLACE_KEY: &str = )".*";$/m, (_, start) => `${start}"${test.public}";`));
  commit();
  const sign = () => run(["sign"], { KUVO_MARKETPLACE_KEY: offline.private });
  assert.equal((await sign()).status, 0);
  Object.assign(published, { status: 200, body: signedBy(test, { revision: 1 }) });
  assert.match((await sign()).said, /the published list isn't signed with a key/);
  published.body = signedBy(offline, { revision: 1 });
  assert.equal((await sign()).status, 0);
});
