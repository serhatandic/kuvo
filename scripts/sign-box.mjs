// Signs a box release, for machines to update themselves with (protocol/PROTOCOL.md,
// "Updates"), and prints boxes.json: the manifest and its signature, in one file, so the two
// can't come from different releases.
//   KUVO_BOX_SIGNING_KEY=<PEM> node scripts/sign-box.mjs <version> <pack> <pack's URL> <box.json>
//   … node scripts/sign-box.mjs --schedule <boxes.json>          signs it again as published now
//   … node scripts/sign-box.mjs --apps <boxes.json> <address> <app pack>…   names the installed apps
// For a Rust release, add one --target <triple> <pack> <URL> for each target.
// Or pass --rust-packs in place of <box.json> to check and sign all the named
// target archives beside the primary native pack.
// During the switch add --bridge <signed TypeScript boxes.json> for returning betas.
// The primary pack is the Apple silicon target pack; returning betas use the separately signed bridge.
// COMPAT: engine and its signed builds are only for older readers; remove them once
// updates from TypeScript and pre-independent-agent Rust releases are no longer supported.
//   KUVO_BOX_SPREADS=1   the user's private feed:
//                        marked `spreads`, so a computer holding it hands it to the user's other
//                        computers. Without it (a build made for trying an update), no computer
//                        hands it on or follows it, so it never takes a real release's number
//                        elsewhere (box/src/link/updates/fleet.ts).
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

const targetNames = [
  "aarch64-apple-darwin", "x86_64-apple-darwin",
  "x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "x86_64-pc-windows-gnullvm", "aarch64-pc-windows-gnullvm",
];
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
  if (body.kuvo !== "box/1") throw new Error("That is not a box release.");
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
  const published = new Date();
  body.released = published.toISOString();
  body.switchAt = new Date(published.getTime() + 15 * 60_000).toISOString();
  print();
  process.exit(0);
}
// The installed apps of Windows and Linux are built after the box release they carry is signed, so
// they're named in it afterwards: `--apps <signed boxes.json> <the folder the packs are at, as an
// address> <app-<version>-<target>.tar.gz>…` (scripts/app-pack.mjs makes them).
if (process.argv[2] === "--apps") {
  const [file, at, ...packs] = process.argv.slice(3);
  if (!file || !at || !packs.length) throw new Error("Give the signed manifest, the address its app packs are at, and the packs.");
  const { body, print } = signedAlready(file);
  const apps = {};
  for (const pack of packs) {
    const name = path.basename(pack);
    const target = targetNames.find(target => name === `app-${body.version}-${target}.tar.gz`);
    if (!target || target.includes("apple") || !body.packs?.[target]) throw new Error(`${name} isn't an app of ${body.version} for a system it's for.`);
    const data = fs.readFileSync(pack);
    const listed = execFileSync("tar", ["-tvzf", path.resolve(pack)], { encoding: "utf8" }).trim().split("\n");
    const parts = target.includes("windows") ? 2 : 4;
    if (listed.length !== parts || listed.some(line => !line.startsWith("-"))) throw new Error(`${name} doesn't hold what an app is.`);
    const unpacked = tarSizes(gunzipSync(data));
    apps[target] = { url: new URL(name, at.endsWith("/") ? at : `${at}/`).href, sha256: crypto.createHash("sha256").update(data).digest("hex"), size: data.length, unpacked };
  }
  body.apps = apps;
  print();
  process.exit(0);
}
/** What an archive's files take together. */
function tarSizes(bytes) {
  let sum = 0;
  for (let at = 0; bytes[at];) {
    const size = parseInt(bytes.toString("latin1", at + 124, at + 135), 8);
    sum += size;
    at += 512 + Math.ceil(size / 512) * 512;
  }
  return sum;
}
const [version, pack, url, boxFile, ...options] = process.argv.slice(2);
if (!version || !pack || !url || !boxFile || !process.env.KUVO_BOX_SIGNING_KEY) {
  console.error("Usage: KUVO_BOX_SIGNING_KEY=<PEM> node scripts/sign-box.mjs <version> <pack> <pack's URL> <box.json|--rust-packs> [--bridge <signed boxes.json>]");
  process.exit(2);
}
const key = crypto.createPrivateKey(process.env.KUVO_BOX_SIGNING_KEY);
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
const required = new Set(targetNames);
const packs = {};
let bridge;
if (targets.length) {
  for (let i = 0; i < targets.length;) {
    const [flag, target, file, address] = targets.slice(i, i + 4);
    if (flag === "--bridge" && target && bridge === undefined) {
      bridge = fs.readFileSync(target, "utf8").trim();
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
      const bridgePack = packed(path.join(path.dirname(target), bridgeName), legacy.pack.url);
      if (bridgePack.sha256 !== legacy.pack.sha256 || bridgePack.size !== legacy.pack.size) {
        throw new Error("The stored bridge pack doesn't match its signed manifest.");
      }
      i += 2;
      continue;
    }
    if (flag !== "--target" || !required.delete(target) || !file || !address) {
      throw new Error("Give one --target <triple> <pack> <URL> for each supported Rust target.");
    }
    packs[target] = packed(file, address);
    i += 4;
  }
  if (required.size || box.launch !== "rust") {
    throw new Error("A Rust release needs launch: rust and a pack for every supported target.");
  }
  if (process.env.KUVO_BOX_SPREADS === "1" && !bridge) throw new Error("A shareable Rust release needs the stored signed bridge.");
}
// (box/resources/install/kuvo-install reads this with `sed`, on a computer with nothing to parse JSON
// yet: one line, with `version`, `engine` and `sha256` each named once, and each system's builds
// as objects of `url` and `integrity`. Keep it so, or change that script with it.)
const published = new Date();
const switchAt = new Date(published.getTime() + 15 * 60_000).toISOString();
const manifest = Buffer.from(JSON.stringify({
  kuvo: "box/1",
  version,
  released: published.toISOString(),
  switchAt,
  engine: box.engine,
  ...(layout ? { layout: Number(layout[1]) } : {}),
  linux: box.linux,
  darwin: box.darwin,
  ...(targets.length ? { launch: "rust", packs, windows: box.windows } : {}),
  ...(bridge ? { bridge } : {}),
  pack: packed(pack, url),
  ...(process.env.KUVO_BOX_SPREADS === "1" ? { spreads: true } : {}),
}));
const signature = crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), manifest]), key);
const publicKey = crypto.createPublicKey(key).export({ type: "spki", format: "der" }).subarray(-32).toString("base64url");
process.stdout.write(JSON.stringify({ manifest: manifest.toString("base64"), signature: signature.toString("base64"), key: publicKey }) + "\n");

function collectTargetPacks(version, primaryPack, primaryAddress, options) {
  const address = new URL(primaryAddress);
  const primaryName = `box-${version}.tar.gz`;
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
    if (target === "aarch64-apple-darwin" &&
        !isDeepStrictEqual(packed(primaryPack, primaryAddress).sha256, packed(file, primaryAddress).sha256)) {
      throw new Error("The primary pack must be the Apple silicon target pack.");
    }
    box ??= next;
    targets.push("--target", target, file, new URL(name, address).href);
  }
  return { box, targets };
}
