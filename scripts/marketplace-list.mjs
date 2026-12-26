// Signs the Marketplace list, for every Kuvo to take (box/crates/kuvo_services/src/marketplace/catalog.rs).
//
//   node scripts/marketplace-list.mjs sign [file]     signs catalog/index.json into file
//                                                     (~/.kuvo-code-build/marketplace/signed.json)
//   node scripts/marketplace-list.mjs check-key       says whether the key is the pinned one
//   node scripts/marketplace-list.mjs verify <file>   a signed list, as a Kuvo built from here takes it
//   node scripts/marketplace-list.mjs release [file]  the same for a release: signed with the pinned
//                                                     Marketplace key itself, so someone has it
//
// It signs only what's committed, as catalog/build.ts makes it, with each ID once and a revision above
// the published one, by 100 at most: a Kuvo never goes back to a lower one. The published list says its
// revision only signed with a key this checkout pins (the test key signs nothing, so while that's
// pinned: the offline key). With nothing published yet (404), it counts from 0. The day it's signed goes in the list (`signed`): no Kuvo judges it yet.
//
// The key comes in KUVO_MARKETPLACE_KEY alone (its private half as scripts/make-marketplace-key.sh
// makes it, or PEM), or in the file KUVO_MARKETPLACE_KEY_FILE names. It's never printed or written.
// Only a key this checkout pins can sign: the Marketplace's own, or the offline update key.
// Publishing the file: account/README.md, "Marketplace list".
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const DOMAIN = Buffer.from("kuvo-marketplace v1\n");
const LARGEST = 2 * 1024 * 1024;
const FURTHEST = 100;
const PUBLISHED = "https://api.kuvo.run/v1/marketplace/signed";
const SIGNED = path.join(os.homedir(), ".kuvo-code-build/marketplace/signed.json");

function die(words) {
  console.error(`marketplace-list: ${words}`);
  process.exit(1);
}

const constant = (file, name) => fs.readFileSync(path.join(root, "box/crates/kuvo_keeper/src", file), "utf8")
  .match(new RegExp(`^pub const ${name}: &str = "([A-Za-z0-9+/]{43}=)";$`, "m"))?.[1] ?? die(`${name} couldn't be read from ${file}.`);
const ownKey = () => constant("marketplace_key.rs", "MARKETPLACE_KEY");

/** The keys a Kuvo built from here takes lists with, by what they are. */
function pinned() {
  const own = ownKey();
  return { keys: [own, constant("manifest.rs", "OFFLINE_UPDATE_KEY")], test: own === constant("marketplace_key.rs", "TEST_MARKETPLACE_KEY") };
}

const half = key => Buffer.from(key.export({ format: "jwk" }).x, "base64url").toString("base64");

function signingKey() {
  const { KUVO_MARKETPLACE_KEY: given, KUVO_MARKETPLACE_KEY_FILE: file } = process.env;
  delete process.env.KUVO_MARKETPLACE_KEY;
  const text = (given ?? (file ? fs.readFileSync(file, "utf8") : "")).trim();
  if (!text) die("give the key in KUVO_MARKETPLACE_KEY.");
  let key;
  try {
    key = crypto.createPrivateKey(text.startsWith("-----") ? text : { key: Buffer.from(text, "base64"), format: "der", type: "pkcs8" });
  } catch {
    // (Never what it held.)
    die("what's in KUVO_MARKETPLACE_KEY isn't a private key.");
  }
  if (key.asymmetricKeyType !== "ed25519") die("the key must be Ed25519.");
  const { keys, test } = pinned();
  const at = keys.indexOf(half(crypto.createPublicKey(key)));
  if (at < 0) die(test ? "the test key is still pinned: pin the real one's public half first." : "that isn't a key this checkout pins, so no Kuvo would take the list.");
  return { key, name: at === 0 ? "the Marketplace key" : "the offline key" };
}

/** What a list has to be for a Kuvo to take it, before what's in its entries. */
function described(bytes) {
  if (bytes.length > LARGEST) die(`the list is ${bytes.length} bytes, over ${LARGEST}.`);
  const list = JSON.parse(bytes);
  if (list.format !== 1 || !Number.isSafeInteger(list.revision) || list.revision < 1) die("the list needs format 1 and a revision.");
  if (!/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(list.signed) || Number.isNaN(Date.parse(list.signed))) die("the list doesn't say when it was signed.");
  const counts = ["apps", "agents", "skills"].map(kind => {
    if (!Array.isArray(list[kind])) die(`the list has no ${kind}.`);
    const ids = list[kind].map(entry => entry?.id), twice = ids.find((id, at) => ids.indexOf(id) !== at);
    if (twice !== undefined) die(`${kind} has "${twice}" twice.`);
    return `${ids.length} ${kind}`;
  });
  return `revision ${list.revision}, signed ${list.signed}, ${counts.join(", ")}, SHA-256 ${crypto.createHash("sha256").update(bytes).digest("hex")}`;
}

/** The list in a signed file, once its signature by one of `keys` holds. */
function opened(text, file, keys, whose = "a key") {
  const signed = JSON.parse(text);
  const raw = Buffer.from(signed.key ?? "", "base64url"), bytes = Buffer.from(signed.list ?? "", "base64");
  if (!keys.includes(raw.toString("base64"))) die(`${file} isn't signed with ${whose} this checkout pins.`);
  const key = crypto.createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: raw.toString("base64url") }, format: "jwk" });
  if (!crypto.verify(null, Buffer.concat([DOMAIN, bytes]), key, Buffer.from(signed.signature ?? "", "base64"))) die(`${file}'s signature doesn't match.`);
  return bytes;
}
const verified = (file, keys = pinned().keys, whose) => described(opened(fs.readFileSync(file, "utf8"), file, keys, whose));

/** The revision that's published, 0 before the first. */
async function publishedRevision() {
  const unread = why => die(`the published list couldn't be read from ${PUBLISHED} (${why}), so nothing says this one is newer.`);
  let status, text;
  try {
    const answer = await fetch(PUBLISHED, { cache: "no-store", redirect: "error", signal: AbortSignal.timeout(15_000) });
    [status, text] = [answer.status, await answer.text()];
  } catch (error) { unread(error.message); }
  if (status === 404) {
    console.log("Nothing is published yet (404): this is the first list.");
    return 0;
  }
  if (status !== 200) unread(`it answered ${status}`);
  const { keys, test } = pinned();
  let revision;
  try { JSON.parse(text); } catch { unread("it isn't JSON"); }
  ({ revision } = JSON.parse(opened(text, "the published list", test ? keys.slice(1) : keys)));
  return Number.isSafeInteger(revision) && revision > 0 ? revision : unread("it has no revision");
}

/** The list to sign: what's committed here, as its sources make it, and newer than the published one. */
async function toSign() {
  const git = spawnSync("git", ["status", "--porcelain"], { cwd: root, encoding: "utf8" });
  if (git.status !== 0) die("this isn't a checkout, so what's signed can't be told.");
  if (git.stdout) die(`commit what changed here first:\n${git.stdout.trimEnd()}`);
  const list = JSON.parse(fs.readFileSync(path.join(root, "catalog/index.json"), "utf8"));
  list.signed = new Date().toISOString().replace(/\.\d+Z$/, "Z");
  const bytes = Buffer.from(JSON.stringify(list, null, 2) + "\n");
  described(bytes);
  const built = spawnSync(process.execPath, ["--experimental-strip-types", path.join(root, "catalog/build.ts"), "--check"], { encoding: "utf8" });
  if (built.status !== 0) die("catalog/index.json isn't what catalog/build.ts makes of its sources: build it again.");
  const published = await publishedRevision();
  if (list.revision <= published) die(`revision ${published} is published: raise ${list.revision} in catalog/build.ts above it.`);
  if (list.revision > published + FURTHEST) die(`revision ${list.revision} is more than ${FURTHEST} above the published ${published}: no Kuvo would take a lower one again.`);
  return bytes;
}

const [command, file, ...more] = process.argv.slice(2);
if (more.length) die("too many arguments.");
switch (command) {
  case "sign": {
    const { key, name } = signingKey();
    const out = path.resolve(file ?? SIGNED);
    if (!path.relative(root, out).startsWith("..") && !path.isAbsolute(path.relative(root, out))) die("write the signed list outside the repository.");
    const bytes = await toSign();
    const signature = crypto.sign(null, Buffer.concat([DOMAIN, bytes]), key);
    fs.mkdirSync(path.dirname(out), { recursive: true });
    fs.writeFileSync(`${out}.new`, JSON.stringify({
      list: bytes.toString("base64"), signature: signature.toString("base64"),
      key: crypto.createPublicKey(key).export({ format: "jwk" }).x,
    }) + "\n");
    fs.renameSync(`${out}.new`, out);
    console.log(`Signed with ${name}: ${verified(out)}\n${out}`);
    break;
  }
  case "check-key":
    console.log(`That's ${signingKey().name}, as pinned.`);
    break;
  case "verify":
    if (!file) die("give the signed list.");
    console.log(verified(file));
    break;
  case "release": {
    const at = path.resolve(file ?? SIGNED);
    if (!fs.existsSync(at)) die(`there's no list signed with the pinned key at ${at}. Sign it (account/README.md), or put the published one there: ${PUBLISHED}`);
    console.log(verified(at, [ownKey()], "the Marketplace key"));
    break;
  }
  default:
    die("sign [file], check-key, verify <file>, or release [file].");
}
