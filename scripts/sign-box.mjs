// Signs a box release, for machines to update themselves with (protocol/PROTOCOL.md,
// "Updates"), and prints boxes.json: the manifest and its signature, in one file, so the two
// can't come from different releases.
//   KUVO_BOX_SIGNING_KEY=<PEM> node scripts/sign-box.mjs <version> <pack> <pack's URL> <box.json>
//   node scripts/sign-box.mjs --key-stdin <version> …          read the PEM from a pipe
//   … node scripts/sign-box.mjs --schedule <boxes.json>          signs it again as published now
//   … node scripts/sign-box.mjs --apps <boxes.json> <address> <app pack>…   names the installed apps
// For a Rust release, add one --target <triple> <pack> <URL> for each target.
// Or pass --rust-packs in place of <box.json> to check and sign all the named
// target archives beside the primary native pack.
// A shareable release uses --gateway <0.8.0 boxes.json>. Older peers still need the bridge
// announcement from their main computer. Copy the signed record verbatim, never its pack.
// The required single pack field names the Apple silicon target itself.
// COMPAT(2027-03-11): engine and its signed builds are only for older readers; remove them once
// updates from TypeScript and pre-independent-agent Rust releases are no longer supported.
//   KUVO_BOX_SPREADS=1   the user's private feed:
//                        marked `spreads`, so a computer holding it hands it to the user's other
//                        computers. Without it (a build made for trying an update), no computer
//                        hands it on or follows it, so it never takes a real release's number
//                        elsewhere (box/src/link/updates/fleet.ts).
// A release after 0.8.0 is signed as box/2, which names the version a computer runs before it
// (`requires`: 0.8.0, or a later stop) and which no reader before 0.8.0 takes (scripts/release-lanes.mjs).
// The key is Ed25519 (openssl genpkey -algorithm ed25519). Machines take a manifest only when its
// key is one pinned in kuvo-link.js (UPDATE_KEYS), and the signature covers "kuvo-box v1\n" and
// the manifest's bytes, so nothing else signed with the key passes for one.
import crypto from "node:crypto";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { isDeepStrictEqual } from "node:util";
import { gunzipSync } from "node:zlib";
import { newerVersion } from "./release-version.mjs";
import { gatewayPins, isPinned, lane, requires, STONE } from "./release-lanes.mjs";

/** The format a release of `version` is signed in: box/2 after 0.8.0, box/1 up to it. */
function format(version) {
  return /^\d+\.\d+\.\d+(-beta\.\d+)?$/.test(version) && lane(version) === "after" ? "box/2" : "box/1";
}
// The most a release's pack may weigh, the box's and the app's alike, as in
// box/crates/kuvo_keeper/src/manifest.rs.
const LARGEST = 1_000_000_000, LARGEST_UNPACKED = 3_000_000_000;
const targetNames = [
  "aarch64-apple-darwin", "x86_64-apple-darwin",
  "x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "x86_64-pc-windows-gnullvm", "aarch64-pc-windows-gnullvm",
];
// The frozen release and the signed TypeScript record inside it both name files on v0.8.0.
function protectGateway(version, url) {
  if (url?.startsWith("https://github.com/") && (version === STONE || url.includes(`/download/v${STONE}/`))) {
    throw new Error("The frozen release cannot be signed again.");
  }
}

/** A signed manifest's body, once it's checked that the release key signed it; and how to sign it again. */
function signedAlready(file) {
  if (!process.env.KUVO_BOX_SIGNING_KEY) throw new Error("Give the release signing key.");
  const signingKey = crypto.createPrivateKey(process.env.KUVO_BOX_SIGNING_KEY);
  if (signingKey.asymmetricKeyType !== "ed25519") throw new Error("The release key must be Ed25519.");
  const publicKey = crypto.createPublicKey(signingKey);
  const signed = JSON.parse(fs.readFileSync(file, "utf8"));
  const bytes = Buffer.from(signed.manifest, "base64");
  const raw = publicKey.export({ type: "spki", format: "der" }).subarray(-32);
  if (!raw.equals(Buffer.from(signed.key, "base64")) ||
      !crypto.verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), publicKey, Buffer.from(signed.signature, "base64"))) {
    throw new Error("The manifest is not signed by the release key.");
  }
  const body = JSON.parse(bytes);
  protectGateway(body.version, body.pack?.url);
  if (body.kuvo !== format(body.version)) throw new Error("That is not a box release.");
  if (body.kuvo === "box/2" && Object.hasOwn(body, "switchAt")) {
    throw new Error("A release after 0.8.0 with switchAt must be staged again.");
  }
  return { body, print() {
    const manifest = Buffer.from(JSON.stringify(body));
    const signature = crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), manifest]), signingKey);
    process.stdout.write(JSON.stringify({ manifest: manifest.toString("base64"), signature: signature.toString("base64"), key: raw.toString("base64url") }) + "\n");
  } };
}
// Publishing re-signs the already checked manifest after its packs are
// uploaded, directly before exposing the feed. The pack bytes do not change.
if (process.argv[2] === "--schedule") {
  if (process.argv.length !== 4) throw new Error("Give the signed manifest and its release signing key.");
  const { body, print } = signedAlready(process.argv[3]);
  body.released = new Date().toISOString();
  if (body.kuvo === "box/1") body.switchAt = body.released;
  print();
  process.exit(0);
}
// The installed apps are built after the box release they carry is signed, so they're named in it
// afterwards: `--apps <signed boxes.json> <the folder the packs are at, as an address>
// <app-<version>-<target>.tar.gz>…` (scripts/app-pack.mjs makes them), and the Mac's
// `app-<version>-aarch64-apple-darwin.zip` (its signed bundle). The four of Windows and Linux, from one commit;
// with `--some` after it, fewer. A computer whose app isn't named keeps the one it has.
if (process.argv[2] === "--apps") {
  const some = process.argv.includes("--some");
  const [file, at, ...packs] = process.argv.slice(3).filter(one => one !== "--some");
  if (!file || !at || !packs.length) throw new Error("Give the signed manifest, the address its app packs are at, and the packs.");
  const folder = new URL(at.endsWith("/") ? at : `${at}/`);
  if (folder.protocol !== "https:" && !(folder.protocol === "http:" && folder.hostname === "127.0.0.1")) throw new Error("App packs are downloaded over HTTPS.");
  const { body, print } = signedAlready(file);
  const apps = {}, commits = new Set();
  for (const pack of packs) {
    const name = path.basename(pack);
    // (The Mac's is its bundle as `ditto -c -k --keepParent` packs it, for Apple silicon, which it's built for.)
    const target = targetNames.find(target => name === `app-${body.version}-${target}.${target.includes("apple") ? "zip" : "tar.gz"}`);
    if (!target || target === "x86_64-apple-darwin" || !body.packs?.[target] || apps[target]) throw new Error(`${name} isn't an app of ${body.version} for a system it's for.`);
    const size = fs.statSync(pack).size;
    if (!size || size > LARGEST) throw new Error(`${name} is larger than a computer takes.`);
    // COMPAT(2027-03-11): beta.65 skips app updates over 300 MB (1 GB unpacked), and a computer on it
    // can skip beta.66, so every release keeps under those until none is left. Keep headroom for
    // the first Mac upgrade.
    const firstMacUpgrade = body.version === "0.8.0-beta.66" && target.includes("apple");
    if (firstMacUpgrade && size > 250_000_000) {
      throw new Error(`${name} exceeds the 250 MB Mac update budget for beta.66.`);
    }
    if (size > 300_000_000) throw new Error(`${name} is over the 300 MB computers on 0.8.0-beta.65 take.`);
    const data = fs.readFileSync(pack);
    const unpacked = target.includes("apple") ? bundleIn(name, data) : appIn(name, target, gunzipSync(data));
    if (!unpacked || unpacked > LARGEST_UNPACKED) throw new Error(`${name} is larger than a computer takes.`);
    if (unpacked > 1_000_000_000) throw new Error(`${name} unpacks to over the 1 GB computers on 0.8.0-beta.65 take.`);
    commits.add(fs.readFileSync(`${pack}.built-from`, "utf8").trim());
    apps[target] = { url: new URL(name, folder).href, sha256: crypto.createHash("sha256").update(data).digest("hex"), size: data.length, unpacked };
  }
  if (commits.size > 1) throw new Error(`These apps aren't from one commit: ${[...commits].join(", ")}.`);
  const missing = targetNames.filter(target => !target.includes("apple") && !apps[target]);
  if (missing.length && !some) throw new Error(`No app for ${missing.join(", ")}.`);
  body.apps = apps;
  print();
  process.exit(0);
}
/** Checks that a zip holds one Mac app's bundle (`Kuvo.app/…`) and nothing beside it. What its files take
 *  together, as its central directory says. */
function bundleIn(name, bytes) {
  let end = bytes.length - 22;
  while (end >= 0 && bytes.readUInt32LE(end) !== 0x06054b50) end--;
  if (end < 0) throw new Error(`${name} isn't a zip.`);
  const count = bytes.readUInt16LE(end + 10);
  let at = bytes.readUInt32LE(end + 16), total = 0;
  const names = [];
  for (let one = 0; one < count; one++) {
    if (bytes.readUInt32LE(at) !== 0x02014b50) throw new Error(`${name} isn't a whole zip.`);
    const length = bytes.readUInt16LE(at + 28), extra = bytes.readUInt16LE(at + 30), comment = bytes.readUInt16LE(at + 32);
    total += bytes.readUInt32LE(at + 24);
    names.push(bytes.toString("utf8", at + 46, at + 46 + length));
    at += 46 + length + extra + comment;
  }
  const top = new Set(names.map(entry => entry.split("/")[0]));
  if (top.size !== 1 || ![...top][0].endsWith(".app") || names.some(entry => entry.split("/").includes("..") || entry.startsWith("/"))
    || !names.some(entry => /^[^/]+\.app\/Contents\/MacOS\/[^/]+$/.test(entry)) || !names.some(entry => /^[^/]+\.app\/Contents\/Info\.plist$/.test(entry))) {
    throw new Error(`${name} doesn't hold a Mac app's bundle and nothing else.`);
  }
  return total;
}

/** Checks that an archive is `target`'s app and nothing else. What its files take together. */
function appIn(name, target, bytes) {
  const files = new Map();
  for (let at = 0; bytes[at];) {
    const text = (from, to) => bytes.toString("latin1", at + from, at + to).replace(/\0.*$/s, "");
    const size = parseInt(text(124, 136), 8);
    if (text(156, 157) !== "0" || files.has(text(0, 100))) throw new Error(`${name} doesn't hold what an app is.`);
    files.set(text(0, 100), bytes.subarray(at + 512, at + 512 + size));
    at += 512 + Math.ceil(size / 512) * 512;
  }
  const windows = target.includes("windows"), arm = target.startsWith("aarch64");
  const parts = windows ? ["kuvo.exe", "launcher.exe"] : ["kuvo", "launcher", "kuvo.png", "kuvo-install"];
  if (!isDeepStrictEqual([...files.keys()].sort(), parts.sort())) throw new Error(`${name} doesn't hold what an app is.`);
  for (const program of windows ? ["kuvo.exe", "launcher.exe"] : ["kuvo"]) {
    const file = files.get(program);
    const start = windows && file.length > 64 ? file.readUInt32LE(0x3c) : 0;
    const right = windows
      ? file.toString("latin1", 0, 2) === "MZ" && file.length > start + 6 && file.toString("latin1", start, start + 4) === "PE\0\0" && file.readUInt16LE(start + 4) === (arm ? 0xaa64 : 0x8664)
      : file.length > 20 && file.toString("latin1", 0, 4) === "\x7fELF" && file.readUInt16LE(18) === (arm ? 0xb7 : 0x3e);
    if (!right) throw new Error(`${program} in ${name} isn't a program for ${target}.`);
  }
  return [...files.values()].reduce((sum, file) => sum + file.length, 0);
}
const fromPipe = process.argv[2] === "--key-stdin";
const [version, pack, url, boxFile, ...options] = process.argv.slice(fromPipe ? 3 : 2);
const pem = fromPipe ? fs.readFileSync(0, "utf8") : process.env.KUVO_BOX_SIGNING_KEY;
if (!version || !pack || !url || !boxFile || !pem) {
  console.error("Usage: KUVO_BOX_SIGNING_KEY=<PEM> node scripts/sign-box.mjs <version> <pack> <pack's URL> <box.json|--rust-packs> [--gateway <0.8.0 boxes.json>]");
  process.exit(2);
}
protectGateway(version, url);
const key = crypto.createPrivateKey(pem);
if (key.asymmetricKeyType !== "ed25519") {
  console.error("KUVO_BOX_SIGNING_KEY isn't an Ed25519 key.");
  process.exit(1);
}
const fromPacks = boxFile === "--rust-packs";
const { box, targets } = fromPacks
  ? collectTargetPacks(version, pack, url, options)
  : { box: JSON.parse(fs.readFileSync(boxFile, "utf8")), targets: options };
if (box.version !== version) {
  console.error(`The box's files are ${box.version}'s, not ${version}'s.`);
  process.exit(1);
}
// The built link's header is also used by the keeper before starting the code.
const linkFile = path.join(path.dirname(boxFile), "bin", "kuvo-link.js");
const link = fromPacks || !fs.existsSync(linkFile) ? "" : fs.readFileSync(linkFile, "utf8");
const layout = /^\/\/ Kuvo folder layout ([1-9][0-9]*) [0-9a-f]{12}\n/.exec(link);
function packed(file, address) {
  const data = fs.readFileSync(file);
  return { url: address, sha256: crypto.createHash("sha256").update(data).digest("hex"), size: data.length };
}
/** A target's pack, which every computer it's for can take. */
function weighed(file, address) {
  const name = path.basename(file), size = fs.statSync(file).size;
  // COMPAT(2027-03-11): every version before 0.8.0-beta.105 refuses a box pack over 100 MB (500 MB unpacked),
  // and could never leave it. A release after 0.8.0 reaches only computers past those.
  const [most, unpacked] = format(version) === "box/1" ? [100_000_000, 500_000_000] : [LARGEST, LARGEST_UNPACKED];
  // (A gzip file ends with its size unpacked.)
  if (size > most || fs.readFileSync(file).readUInt32LE(size - 4) > unpacked) throw new Error(`${name} is larger than a computer takes.`);
  return packed(file, address);
}
const required = new Set(targetNames);
const packs = {};
let bridge;
if (targets.length) {
  for (let i = 0; i < targets.length;) {
    const [flag, target, file, address] = targets.slice(i, i + 4);
    // COMPAT(2027-03-11): Keep the signed announcement while a main can still meet a TypeScript peer.
    if ((flag === "--gateway" || flag === "--bridge") && target && bridge === undefined) {
      const frozen = flag === "--gateway";
      if (frozen !== (format(version) === "box/2")) throw new Error("After 0.8.0 use its frozen feed for the bridge.");
      const source = fs.readFileSync(target);
      if (frozen && !isPinned(source, "boxes.json", gatewayPins())) throw new Error("Expected 0.8.0's pinned boxes.json.");
      bridge = frozen ? JSON.parse(Buffer.from(JSON.parse(source).manifest, "base64")).bridge : source.toString().trim();
      const signed = JSON.parse(bridge);
      const bytes = Buffer.from(signed.manifest, "base64");
      const publicKey = crypto.createPublicKey(key);
      const raw = publicKey.export({ type: "spki", format: "der" }).subarray(-32);
      const valid = raw.equals(Buffer.from(signed.key, "base64")) && crypto.verify(null,
        Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), publicKey, Buffer.from(signed.signature, "base64"));
      const legacy = JSON.parse(bytes);
      if (!valid || bridge.length > 8192 || legacy.kuvo !== "box/1" || legacy.launch === "rust" ||
          legacy.bridge !== undefined || legacy.spreads !== true || legacy.engine !== box.engine || !newerVersion(version, legacy.version)) {
        throw new Error("Give the signed, shareable TypeScript bridge release with the same engine pin.");
      }
      const bridgeName = path.posix.basename(new URL(legacy.pack.url).pathname);
      if (bridgeName !== `box-${legacy.version}.tar.gz` ||
          !/^\d+\.\d+\.\d+(-beta\.\d+)?$/.test(legacy.version)) {
        throw new Error("The bridge must name its own versioned pack.");
      }
      if (frozen) {
        if (!new URL(legacy.pack.url).pathname.endsWith(`/download/v${STONE}/${bridgeName}`)) throw new Error("The bridge must stay on v0.8.0.");
      } else {
        // Rehearsals of the original 0.8.0 transition have a local fixture.
        const bridgePack = packed(path.join(path.dirname(target), bridgeName), legacy.pack.url);
        if (bridgePack.sha256 !== legacy.pack.sha256 || bridgePack.size !== legacy.pack.size) {
          throw new Error("The stored bridge pack doesn't match its signed manifest.");
        }
      }
      i += 2;
      continue;
    }
    if (flag !== "--target" || !required.delete(target) || !file || !address) {
      throw new Error("Give one --target <triple> <pack> <URL> for each supported Rust target.");
    }
    packs[target] = weighed(file, address);
    i += 4;
  }
  if (required.size || box.launch !== "rust") {
    throw new Error("A Rust release needs launch: rust and a pack for every supported target.");
  }
  if (process.env.KUVO_BOX_SPREADS === "1" && !bridge) throw new Error("A shareable Rust release needs the signed bridge.");
}
// (box/resources/install/kuvo-install reads this with `sed`, on a computer with nothing to parse JSON
// yet: one line, with `version`, `engine` and `sha256` each named once, and each system's builds
// as objects of `url` and `integrity`. Keep it so, or change that script with it.)
const published = new Date().toISOString();
if (format(version) === "box/2" && !targets.length) throw new Error(`A release after ${STONE} is a Rust release.`);
const manifest = Buffer.from(JSON.stringify({
  kuvo: format(version),
  version,
  ...(format(version) === "box/2" ? { requires: requires(version) } : {}),
  released: published,
  ...(format(version) === "box/1" ? { switchAt: published } : {}),
  engine: box.engine,
  ...(layout ? { layout: Number(layout[1]) } : {}),
  linux: box.linux,
  darwin: box.darwin,
  ...(targets.length ? { launch: "rust", packs, windows: box.windows } : {}),
  ...(bridge ? { bridge } : {}),
  pack: format(version) === "box/2" ? packs["aarch64-apple-darwin"] : packed(pack, url),
  ...(process.env.KUVO_BOX_SPREADS === "1" ? { spreads: true } : {}),
}));
const signature = crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), manifest]), key);
const publicKey = crypto.createPublicKey(key).export({ type: "spki", format: "der" }).subarray(-32).toString("base64url");
process.stdout.write(JSON.stringify({ manifest: manifest.toString("base64"), signature: signature.toString("base64"), key: publicKey }) + "\n");

function collectTargetPacks(version, primaryPack, primaryAddress, options) {
  const address = new URL(primaryAddress);
  const rehearsal = format(version) === "box/1" && path.basename(primaryPack) === `box-${version}.tar.gz`;
  const primaryName = rehearsal ? `box-${version}.tar.gz` : `box-${version}-aarch64-apple-darwin.tar.gz`;
  if (!/^\d+\.\d+\.\d+(?:-beta\.\d+)?$/.test(version) || path.basename(primaryPack) !== primaryName ||
      (address.protocol !== "https:" && !(address.protocol === "http:" && address.hostname === "127.0.0.1")) || path.posix.basename(address.pathname) !== primaryName) {
    throw new Error("Name the primary Rust pack and its HTTPS download URL for this version.");
  }
  const contents = file => JSON.parse(execFileSync("tar", ["-xOzf", path.resolve(file), "./box.json"], {
    encoding: "utf8", maxBuffer: 1_000_000,
  }));
  const primary = contents(primaryPack);
  if (primary.version !== version || primary.launch !== "rust" || !primary.files?.["bin/kuvo-box"]) {
    throw new Error("Give the primary native pack for this version.");
  }
  const targets = [...options];
  let box;
  for (const target of targetNames) {
    const name = `box-${version}-${target}.tar.gz`;
    const file = path.join(path.dirname(primaryPack), name);
    const next = contents(file);
    const executable = target.includes("windows") ? "bin/kuvo-box.exe" : "bin/kuvo-box";
    if (next.kuvo !== "box/1" || next.launch !== "rust" || next.version !== version ||
        next.engine !== primary.engine || !next.windows?.x86_64 || !next.files?.[executable] ||
        (target.includes("windows") && !(next.files?.["bin/libunwind.dll"] && next.files?.["bin/kuvo-starter.exe"])) ||
        !isDeepStrictEqual(next.linux, primary.linux) || !isDeepStrictEqual(next.darwin, primary.darwin) ||
        (box && !isDeepStrictEqual(next.windows, box.windows))) {
      throw new Error(`${name} doesn't contain the expected Rust release and engine builds.`);
    }
    if (rehearsal && target === "aarch64-apple-darwin" && !fs.readFileSync(primaryPack).equals(fs.readFileSync(file))) {
      throw new Error("The original primary archive must match the Apple silicon target.");
    }
    box ??= next;
    targets.push("--target", target, file, new URL(name, address).href);
  }
  return { box, targets };
}
