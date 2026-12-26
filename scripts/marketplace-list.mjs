// Signs the Marketplace list, for every Kuvo to take (box/crates/kuvo_services/src/marketplace/catalog.rs).
//
//   node scripts/marketplace-list.mjs sign [file]     signs catalog/index.json into file
//                                                     (~/.kuvo-code-build/marketplace/signed.json)
//   node scripts/marketplace-list.mjs check-key       says whether the key is the pinned one
//   node scripts/marketplace-list.mjs verify <file>   a signed list, as a Kuvo built from here takes it
//
// The key comes in KUVO_MARKETPLACE_KEY alone (its private half as scripts/make-marketplace-key.sh
// makes it, or PEM), or in the file KUVO_MARKETPLACE_KEY_FILE names. It's never printed or written.
// Only a key this checkout pins can sign: the Marketplace's own, or the offline update key.
// Publishing the file: account/README.md, "Marketplace list".
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const DOMAIN = Buffer.from("kuvo-marketplace v1\n");
const LARGEST = 2 * 1024 * 1024;

function die(words) {
  console.error(`marketplace-list: ${words}`);
  process.exit(1);
}

/** The keys a Kuvo built from here takes lists with, by what they are. */
function pinned() {
  const read = (file, name) => fs.readFileSync(path.join(root, "box/crates/kuvo_keeper/src", file), "utf8")
    .match(new RegExp(`^pub const ${name}: &str = "([A-Za-z0-9+/]{43}=)";$`, "m"))?.[1] ?? die(`${name} couldn't be read from ${file}.`);
  const own = read("marketplace_key.rs", "MARKETPLACE_KEY");
  return { keys: [own, read("manifest.rs", "OFFLINE_UPDATE_KEY")], test: own === read("marketplace_key.rs", "TEST_MARKETPLACE_KEY") };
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
  const counts = ["apps", "agents", "skills"].map(kind => `${list[kind]?.length ?? die(`the list has no ${kind}.`)} ${kind}`);
  return `revision ${list.revision}, ${counts.join(", ")}, SHA-256 ${crypto.createHash("sha256").update(bytes).digest("hex")}`;
}

function verified(file) {
  const signed = JSON.parse(fs.readFileSync(file, "utf8"));
  const raw = Buffer.from(signed.key ?? "", "base64url"), bytes = Buffer.from(signed.list ?? "", "base64");
  if (!pinned().keys.includes(raw.toString("base64"))) die(`${file} isn't signed with a key this checkout pins.`);
  const key = crypto.createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: raw.toString("base64url") }, format: "jwk" });
  if (!crypto.verify(null, Buffer.concat([DOMAIN, bytes]), key, Buffer.from(signed.signature ?? "", "base64"))) die(`${file}'s signature doesn't match.`);
  return described(bytes);
}

const [command, file, ...more] = process.argv.slice(2);
if (more.length) die("too many arguments.");
switch (command) {
  case "sign": {
    const { key, name } = signingKey();
    const bytes = fs.readFileSync(path.join(root, "catalog/index.json"));
    described(bytes);
    const out = path.resolve(file ?? path.join(os.homedir(), ".kuvo-code-build/marketplace/signed.json"));
    if (!path.relative(root, out).startsWith("..") && !path.isAbsolute(path.relative(root, out))) die("write the signed list outside the repository.");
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
  default:
    die("sign [file], check-key, or verify <file>.");
}
