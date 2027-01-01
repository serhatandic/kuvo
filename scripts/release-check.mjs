// The checks of a whole release (scripts/release.sh): what's staged before it's published, and what a
// computer finds at the release's links afterwards. Each says every fault it finds, then ends with 1.
//
//   node scripts/release-check.mjs staged <release folder>
//       <release folder>/meta.json says what it is (version, commit, address, the keys it's signed with);
//       the files to publish are in its release.partial/ (or release/), the signed release the
//       installers carry in signed/carried/boxes.json. Every file there, and only those; the manifest
//       signed by the release's key, naming each pack and app by its address, size and SHA-256; every
//       box program, and the app on every system, built from the commit; each setup and Linux archive
//       carrying that very app and that release; install.sh, install.ps1 and the Mac's feed naming their files.
//   node scripts/release-check.mjs served <address> <version> [<release folder>]
//       the same, from its links, as a computer sees it: the channel's boxes.json, install.sh,
//       install.ps1 and appcast.xml, each pack, app and download they name, and every file files.txt lists. Signed with
//       Kuvo's own keys, or the keys a test release folder's meta.json names.
//   node scripts/release-check.mjs gateway
//       verify every frozen address, the repair record, packs and 0.8.0 installers.
//   node scripts/release-check.mjs publishable <release folder>
//       only a real release: Kuvo's own release key and the Mac feed's, GitHub's addresses, no test.
// Which names a release's feeds have, and where each goes, is scripts/release-lanes.mjs's: after 0.8.0,
// boxes.json and appcast.xml are 0.8.0's for good, and the release's own are the -current ones.
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { isDeepStrictEqual } from "node:util";
import { gunzipSync, zstdDecompressSync } from "node:zlib";
import {
  ARCHIVES, DOWNLOADS, GATEWAY, INSTALLERS, MAC_DMG, OLD_MAC_DMG, SCRIPTS, SETUPS, STONE,
  gatewayPins, isPinned, isStable, lane, plan, readListing, requires, staged as stagedNames, stagedCopies,
} from "./release-lanes.mjs";

const root = path.resolve(path.dirname(new URL(import.meta.url).pathname), "..");
export const GITHUB = "https://github.com/serhatandic/kuvo/releases";
export const TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl",
  "x86_64-pc-windows-gnullvm", "aarch64-pc-windows-gnullvm"];
const APP_TARGETS = TARGETS.filter(target => !target.includes("apple"));
/** The Mac's app, as its computer's Kuvo updates it: its signed bundle, zipped by ditto, for Apple silicon. */
const MAC_APP = "aarch64-apple-darwin";
const macApp = version => `app-${version}-${MAC_APP}.zip`;
/** What a zip's files take, as its central directory says. */
function zipped(bytes) {
  let end = bytes.length - 22;
  while (end >= 0 && bytes.readUInt32LE(end) !== 0x06054b50) end--;
  if (end < 0) return -1;
  let at = bytes.readUInt32LE(end + 16), total = 0;
  for (let one = 0; one < bytes.readUInt16LE(end + 10); one++) {
    if (bytes.readUInt32LE(at) !== 0x02014b50) return -1;
    total += bytes.readUInt32LE(at + 24);
    at += 46 + bytes.readUInt16LE(at + 28) + bytes.readUInt16LE(at + 30) + bytes.readUInt16LE(at + 32);
  }
  return total;
}
/** Kuvo's Developer ID, as scripts/helper-requirement.sh has it. */
const TEAM = "C8Y523R7T5";
/** Kuvo's own keys, as the box pins them: the online release key signs; the offline one is for recovery. */
export function realKeys() {
  const source = fs.readFileSync(path.join(root, "box/crates/kuvo_keeper/src/manifest.rs"), "utf8");
  const release = /RELEASE_UPDATE_KEY: &str = "([A-Za-z0-9+/=]+)"/.exec(source)?.[1];
  const sparkle = /^REAL_UPDATE_PUBLIC_KEY="([A-Za-z0-9+/=]+)"$/m.exec(fs.readFileSync(path.join(root, "scripts/build-desktop-app.sh"), "utf8"))?.[1];
  if (!release || !sparkle) throw new Error("Kuvo's own keys couldn't be read from the checkout.");
  return { release, sparkle };
}
/** Staged files. Only releases through 0.8.0 carried a duplicate primary and the TypeScript archive. */
export function expected(version, bridge) {
  const names = stagedNames(version);
  return [MAC_DMG, names.appcast, ...Object.keys(SETUPS), ...Object.keys(ARCHIVES), ...SCRIPTS, names.boxes, "files.txt",
    ...stagedCopies(version).map(([copy]) => copy),
    ...TARGETS.map(target => `box-${version}-${target}.tar.gz`), ...APP_TARGETS.map(target => `app-${version}-${target}.tar.gz`), macApp(version),
    ...(lane(version) === "after" ? [] : [`box-${version}.tar.gz`, ...(bridge ? [`box-${bridge}.tar.gz`] : [])])];
}

/** Whether an address is one only some computers reach: this one, a local network's, a tailnet's. */
export function privateAddress(url) {
  let host;
  try { host = new URL(url).hostname.toLowerCase().replace(/^\[|\]$/g, "").replace(/\.$/, ""); } catch { return true; }
  if (host === "localhost" || /\.(localhost|local|lan|home|internal|intranet|corp|home\.arpa|ts\.net|tailscale\.net)$/.test(host) || !host.includes(".") && !host.includes(":")) return true;
  const v4 = /^(\d+)\.(\d+)\.(\d+)\.(\d+)$/.exec(host)?.slice(1).map(Number);
  if (v4) {
    const [a, b] = v4;
    return a === 0 || a === 10 || a === 127 || a === 169 && b === 254 || a === 172 && b >= 16 && b <= 31 || a === 192 && b === 168 || a === 100 && b >= 64 && b <= 127;
  }
  if (host.includes(":")) return host === "::1" || host === "::" || /^(fc|fd|fe[89ab])/.test(host) || host.startsWith("::ffff:");
  return false;
}

/** Every address a file names, inside the signed manifests it holds too. */
export function addressesIn(text) {
  const found = [];
  const look = value => {
    if (typeof value === "string") {
      let inner;
      try { inner = JSON.parse(value); } catch {}
      if (inner && typeof inner === "object") return look(inner);
      for (const match of value.matchAll(/[a-z][a-z0-9+.-]*:\/\/[^\s"'<>()\\]+/gi)) found.push(match[0]);
      return;
    }
    if (Array.isArray(value)) return value.forEach(look);
    if (value && typeof value === "object") {
      if (typeof value.manifest === "string" && typeof value.signature === "string") {
        try { look(JSON.parse(Buffer.from(value.manifest, "base64"))); } catch {}
      }
      Object.values(value).forEach(look);
    }
  };
  look(text);
  return found;
}

/** A fault for each address in `text` that isn't public, but for the release's own (a test's is local). */
function publicOnly(text, own, where) {
  for (const url of new Set(addressesIn(text.toString()))) {
    if (!url.startsWith(`${own}/`) && privateAddress(url)) fault(`${where} names ${url}, which only some computers reach.`);
  }
}

/** The bridge a manifest names, checked to be signed with `keys`. */
function bridgeOf(manifest, keys, where) {
  return manifest?.bridge ? signed(manifest.bridge, keys, `${where}: its bridge`) : undefined;
}

const faults = [];
const fault = message => faults.push(message);
const said = [];
const sha256 = data => crypto.createHash("sha256").update(data).digest("hex");
const raw = key => Buffer.from(key.replace(/-/g, "+").replace(/_/g, "/"), "base64");
const publicKey = key => crypto.createPublicKey({ type: "spki", format: "der", key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), raw(key)]) });

/** A signed manifest's body, where one of `keys` signed it; otherwise a fault, and undefined. */
function signed(text, keys, what) {
  let envelope;
  try { envelope = JSON.parse(text); } catch { fault(`${what} isn't a signed manifest.`); return undefined; }
  const bytes = Buffer.from(envelope.manifest ?? "", "base64");
  const by = keys.find(key => raw(key).equals(raw(envelope.key ?? "")));
  if (!by) { fault(`${what} is signed with ${envelope.key}, not ${keys.join(" or ")}.`); return undefined; }
  if (!crypto.verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), publicKey(by), Buffer.from(envelope.signature ?? "", "base64"))) {
    fault(`${what}'s signature doesn't hold.`);
    return undefined;
  }
  return JSON.parse(bytes);
}

/** The plain files of a tar archive, by name. */
export function untar(bytes, { box = false } = {}) {
  const files = new Map();
  let longName;
  for (let at = 0; at + 512 <= bytes.length && bytes[at];) {
    const text = (from, to) => bytes.toString("latin1", at + from, at + to).replace(/\0.*$/s, "");
    const size = parseInt(text(124, 136).trim() || "0", 8);
    const type = text(156, 157);
    const prefix = text(257, 263).startsWith("ustar") ? text(345, 500) : "";
    const name = longName ?? (prefix ? `${prefix}/${text(0, 100)}` : text(0, 100));
    longName = undefined;
    const data = bytes.subarray(at + 512, at + 512 + size);
    const file = name.replace(/^\.\//, "");
    if (data.length !== size) throw new Error(`Damaged tar entry ${file}.`);
    if (box) checkPackEntry(file, type, bytes.subarray(at, at + 512), files);
    if (type === "L") longName = data.toString("utf8").replace(/\0.*$/s, "");
    else if (type === "0" || type === "") files.set(file, data);
    at += 512 + Math.ceil(size / 512) * 512;
  }
  return files;
}

// box-release.sh writes ustar. The keeper creates each file once, takes
// its execute bits and refuses links and unsafe paths (staging.rs:unpack).
function checkPackEntry(file, type, header, files) {
  const sum = header.reduce((sum, byte, index) => sum + (index >= 148 && index < 156 ? 32 : byte), 0);
  if (sum !== parseInt(header.toString("latin1", 148, 156), 8)) throw new Error(`Damaged tar entry ${file}.`);
  if (type === "5") {
    file = file.replace(/\/+$/, "");
    if (!file || file === ".") return;
  } else {
    if (!["0", ""].includes(type) || files.has(file)) throw new Error(`Invalid or repeated file ${file}.`);
    if (/^bin\/kuvo-(box|keeper|start)$/.test(file) && !(parseInt(header.toString("latin1", 100, 108), 8) & 0o100)) {
      throw new Error(`${file} isn't executable.`);
    }
  }
  for (const part of file.split("/")) {
    if (!/^[A-Za-z0-9._+ -]+$/.test(part) || /[. ]$/.test(part) || /^(CON|PRN|AUX|NUL|COM\d|LPT\d)(\.|$)/i.test(part)) {
      throw new Error(`Invalid path ${file}.`);
    }
  }
}

/** Where a zstd frame that starts at `at` ends. */
function zstdEnd(data, at) {
  if (data.readUInt32LE(at) !== 0xfd2fb528) throw new Error("not a zstd frame");
  const descriptor = data[at + 4];
  const single = descriptor & 0x20, checksum = descriptor & 0x04, dictionary = [0, 1, 2, 4][descriptor & 3];
  const content = [single ? 1 : 0, 2, 4, 8][descriptor >> 6];
  let offset = at + 5 + (single ? 0 : 1) + dictionary + content;
  for (;;) {
    const header = data[offset] | data[offset + 1] << 8 | data[offset + 2] << 16;
    const last = header & 1, type = header >> 1 & 3, size = header >> 3;
    offset += 3 + (type === 1 ? 1 : size);
    if (last) return offset + (checksum ? 4 : 0);
  }
}

/** The app folder a setup carries: its version, and its files by name. */
export function carriedBySetup(setup) {
  const marker = Buffer.from("kuvo-app/1 ");
  for (let at = setup.indexOf(marker); at >= 0; at = setup.indexOf(marker, at + 1)) {
    const end = setup.indexOf(0x0a, at);
    const line = setup.toString("latin1", at, end).split(" ");
    if (line.length !== 3 || !/^\d+$/.test(line[2]) || setup.readUInt32LE(end + 1) !== 0xfd2fb528) continue;
    const packed = setup.subarray(end + 1, zstdEnd(setup, end + 1));
    return { version: line[1], files: untar(zstdDecompressSync(packed)) };
  }
  throw new Error("carries no app");
}

const holds = (program, text) => program.includes(Buffer.from(text, "latin1")) || program.includes(Buffer.from(text, "utf16le"));
const sameBytes = (a, b) => a && b && a.length === b.length && a.equals(b);

/** The files install.sh and install.ps1 name, as each was written, and what they say of themselves. */
function installScript(name, text) {
  const value = key => new RegExp(`\\b${key} ?= ?'([^']*)'`).exec(text)?.[1];
  const named = {};
  const take = (file, pattern) => { const [, sum, bytes] = pattern.exec(text) ?? []; named[file] = { sum, bytes: Number(bytes) }; };
  const version = value("version");
  if (name === "install.ps1") {
    for (const file of Object.keys(SETUPS)) take(file, new RegExp(`\\b${/-(.*)\.exe$/.exec(file)[1]} = @\\{ sum = '([0-9a-f]*)'; bytes = \\[long\\]'(\\d+)' \\}`));
  } else {
    for (const file of Object.keys(ARCHIVES)) take(file, new RegExp(` processor=${/linux-(.*)\.tar/.exec(file)[1]} sum='([0-9a-f]*)' bytes='(\\d+)' unpacked='\\d+' server=`));
    take(macApp(version), / processor=aarch64 sum='([0-9a-f]*)' bytes='(\d+)' unpacked='\d+' needs=/);
  }
  return { version, from: value("from"), team: value("team"), named };
}

/** Checks a script people install with: it's this release's, from its own tag, and names each file as it is. */
function checkScript(name, data, version, address, test, files, where = name) {
  const script = installScript(name, data.toString());
  if (script.version !== version || script.from !== `${address}/download/v${version}`) fault(`${where} installs ${script.version} from ${script.from}.`);
  // (A test's Mac app has no Developer ID; a release's is never installed without that check.)
  if (name === "install.sh" && !test && script.team !== TEAM) fault(`${where} doesn't check the Mac app's Developer ID.`);
  if (name === "install.ps1" && /[^\x00-\x7f]/.test(data.toString())) fault(`${where} isn't all ASCII, which Windows PowerShell 5.1 needs.`);
  for (const [one, { sum, bytes }] of Object.entries(script.named)) {
    const there = files.get(one);
    if (there && (sum !== sha256(there) || bytes !== there.length)) fault(`${where} doesn't name ${one} as it is.`);
  }
}

/** The newest item of a Sparkle feed. */
function feedItem(text) {
  const item = /<item>([\s\S]*?)<\/item>/.exec(text)?.[1] ?? "";
  const enclosure = /<enclosure ([^>]*)\/>/.exec(item)?.[1] ?? "";
  const attribute = name => new RegExp(`${name}="([^"]*)"`).exec(enclosure)?.[1];
  return { version: /<sparkle:shortVersionString>([^<]+)</.exec(item)?.[1], url: attribute("url"),
    build: /<sparkle:version>([^<]+)</.exec(item)?.[1], channel: /<sparkle:channel>([^<]*)</.exec(item)?.[1],
    length: Number(attribute("length")), signature: attribute("sparkle:edSignature") };
}

function checkFeed(text, version, dmg, address, sparkleKey, where) {
  const item = feedItem(text);
  if (item.version !== version) fault(`${where}: the Mac's feed offers ${item.version}, not ${version}.`);
  if (item.build !== version.replace("-beta.", "b") || item.channel !== (isStable(version) ? undefined : "beta")) {
    fault(`${where}: wrong Sparkle build or channel for ${version}.`);
  }
  if (item.url !== `${address}/download/v${version}/${MAC_DMG}`) fault(`${where}: the Mac's feed downloads ${item.url}.`);
  if (dmg) {
    if (item.length !== dmg.length) fault(`${where}: the Mac's feed says the disk image is ${item.length} bytes; it's ${dmg.length}.`);
    if (!item.signature || !crypto.verify(null, dmg, publicKey(sparkleKey), Buffer.from(item.signature, "base64"))) {
      fault(`${where}: the disk image isn't signed with the Mac feed's key ${sparkleKey}.`);
    }
  }
}

// The publication time is always signed. Only releases through 0.8.0 carried a switch time.
function validTime(manifest) {
  if (typeof manifest.released !== "string" || !Number.isFinite(Date.parse(manifest.released))) return false;
  if (manifest.kuvo === "box/2") return !Object.hasOwn(manifest, "switchAt");
  return manifest.kuvo === "box/1" && typeof manifest.switchAt === "string" && Date.parse(manifest.switchAt) >= Date.parse(manifest.released);
}

/** The manifest's checks that need no file: what it is and where it says each file is. */
function checkManifest(manifest, version, address, keys, where) {
  if (!manifest) return;
  const at = name => `${address}/download/v${version}/${name}`;
  if (manifest.version !== version || manifest.launch !== "rust") fault(`${where}: not the Rust release ${version}.`);
  // (After 0.8.0, box/2, which requires 0.8.0 or a later stop and which no reader before it takes; up to it, box/1.)
  if (lane(version) === "after" ? manifest.kuvo !== "box/2" || manifest.requires !== requires(version) : manifest.kuvo !== "box/1" || manifest.requires !== undefined) {
    fault(`${where}: signed as ${manifest.kuvo}${manifest.requires ? ` requiring ${manifest.requires}` : ""}, which isn't ${version}'s format.`);
  }
  if (!validTime(manifest)) fault(`${where}: invalid release time or unexpected switchAt for ${manifest.kuvo}.`);
  if (manifest.spreads !== true) fault(`${where}: not marked as a release computers take (spreads).`);
  const after = lane(version) === "after";
  if (after) {
    if (!isDeepStrictEqual(manifest.pack, manifest.packs?.[MAC_APP])) fault(`${where}: the primary pack must be the Apple silicon target itself.`);
  } else if (manifest.pack?.url !== at(`box-${version}.tar.gz`)) fault(`${where}: its pack is at ${manifest.pack?.url}.`);
  for (const target of TARGETS) {
    if (manifest.packs?.[target]?.url !== at(`box-${version}-${target}.tar.gz`)) fault(`${where}: ${target}'s pack is at ${manifest.packs?.[target]?.url}.`);
  }
  if (manifest.apps) {
    for (const target of [...APP_TARGETS, MAC_APP]) {
      const name = target === MAC_APP ? macApp(version) : `app-${version}-${target}.tar.gz`;
      if (manifest.apps[target]?.url !== at(name)) fault(`${where}: ${target}'s app is at ${manifest.apps[target]?.url}.`);
    }
  }
  // A main still tells TypeScript peers about the signed bridge on 0.8.0's tag.
  if (!manifest.bridge) return fault(`${where}: names no TypeScript bridge.`);
  const bridge = bridgeOf(manifest, keys, where);
  const tag = after ? STONE : version;
  if (bridge && bridge.pack?.url !== `${address}/download/v${tag}/box-${bridge.version}.tar.gz`) fault(`${where}: its bridge must stay on v${tag}.`);
}

/** What 0.8.0's staging.rs checks in unpack_checked, on the final signed
 * bytes for every target, including packs made after the unsigned checks. */
function targetPack(pack, target, manifest, short) {
  if (pack.length > 1_000_000_000) throw new Error("Too large for the keeper.");
  const files = untar(gunzipSync(pack, { maxOutputLength: 3_000_000_000 }), { box: true });
  const record = files.get("box.json");
  if (!record || record.length > 10_000_000) throw new Error("Missing or oversized box.json.");
  const utf8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  const { kuvo, version, launch, formatVersion = 0, engine = "", engines = [], downgradeSafe = false,
    files: ordinary, bundles = {} } = JSON.parse(utf8.decode(record));
  if (![0, 1].includes(formatVersion) || kuvo !== "box/1" || launch !== "rust" || version !== manifest.version ||
      typeof engine !== "string" || (engine && engine !== manifest.engine) ||
      !Array.isArray(engines) || engines.some(e => typeof e !== "string") ||
      typeof downgradeSafe !== "boolean") throw new Error("Incompatible box.json.");
  const marker = utf8.decode(files.get("bin/box-version"));
  if (marker.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "") !== version) {
    throw new Error(`bin/box-version must contain ${version}.`);
  }

  const entries = value => {
    if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error("Invalid file list in box.json.");
    return Object.entries(value);
  };
  const expected = new Map(entries(ordinary));
  for (const name of expected.keys()) {
    if (!/^(?:bin\/(?:runtime\/)?|config\/opencode\/plugins\/)(?!\.installed\.json$)[A-Za-z0-9._-]+$/.test(name)) {
      throw new Error(`Invalid file in box.json: ${name}.`);
    }
  }
  for (const [bundle, members] of entries(bundles)) {
    if (!/^bin\/[A-Za-z0-9][A-Za-z0-9._ -]*\.app$/.test(bundle)) throw new Error(`Invalid bundle ${bundle}.`);
    for (const [name, hash] of entries(members)) {
      if (!name.split("/").every(part => /^[A-Za-z0-9_][A-Za-z0-9._+ -]*$/.test(part))) throw new Error(`Invalid bundle member ${name}.`);
      expected.set(`${bundle}/${name}`, hash);
    }
  }
  for (const [name, data] of files) {
    if (name === "box.json") continue;
    if (expected.get(name) !== sha256(data)) throw new Error(`${name} doesn't match box.json.`);
    expected.delete(name);
  }
  if (expected.size) throw new Error(`Missing ${[...expected.keys()].join(", ")} from box.json.`);

  const exe = target.includes("windows") ? ".exe" : "";
  const programs = [`bin/kuvo-box${exe}`, `bin/kuvo-keeper${exe}`];
  const required = [...programs, "bin/kuvo-start"];
  if (exe) required.push("bin/kuvo-starter.exe", "bin/libunwind.dll");
  if (target.includes("apple")) required.push("bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper");
  for (const name of required) if (!files.get(name)?.length) throw new Error(`Missing ${name}.`);
  if (short) {
    for (const name of programs) if (!holds(files.get(name), short)) fault(`${target}'s ${name} wasn't built from ${short}.`);
  }
  return files;
}

/** Each pack the manifest names is the file staged under its name. */
function checkPacks(manifest, files, version, where, bridge, short) {
  const packs = new Map();
  if (!manifest) return packs;
  const one = (entry, name, apps) => {
    const file = files.get(name);
    if (!file) return fault(`${where}: no ${name}.`);
    if (entry?.sha256 !== sha256(file) || entry?.size !== file.length) return fault(`${where}: ${name} isn't the file the manifest signs.`);
    const unpacked = apps === "mac" ? zipped(file) : apps && [...untar(gunzipSync(file)).values()].reduce((sum, part) => sum + part.length, 0);
    if (apps && entry?.unpacked !== unpacked) fault(`${where}: ${name}'s unpacked size is wrong.`);
    return file;
  };
  if (lane(version) !== "after") {
    one(manifest.pack, `box-${version}.tar.gz`);
    if (bridge) one(bridge.pack, `box-${bridge.version}.tar.gz`);
  }
  for (const target of TARGETS) {
    const pack = one(manifest.packs?.[target], `box-${version}-${target}.tar.gz`);
    if (!pack) continue;
    try {
      const inside = targetPack(pack, target, manifest, short);
      if (short) packs.set(target, inside);
    } catch (error) {
      fault(`${target}'s pack: ${error.message}`);
    }
  }
  for (const target of APP_TARGETS) one(manifest.apps?.[target], `app-${version}-${target}.tar.gz`, true);
  one(manifest.apps?.[MAC_APP], macApp(version), "mac");
  return packs;
}

function staged(folder) {
  const meta = JSON.parse(fs.readFileSync(path.join(folder, "meta.json"), "utf8"));
  const { version, commit, address } = meta;
  const short = commit.slice(0, 12);
  const dir = fs.existsSync(path.join(folder, "release.partial")) ? path.join(folder, "release.partial") : path.join(folder, "release");
  const names = fs.readdirSync(dir).filter(name => !name.startsWith("."));
  const key = meta.test ? meta.testKeys.release : realKeys().release;
  const sparkle = meta.test ? meta.testKeys.sparkle : realKeys().sparkle;
  // The manifest people's computers read, and the one the installers carry (the same, but for the apps).
  const own = stagedNames(version);
  const manifest = names.includes(own.boxes) ? signed(fs.readFileSync(path.join(dir, own.boxes)), [key], own.boxes) : undefined;
  const bridge = bridgeOf(manifest, [key], own.boxes);
  const all = expected(version, bridge?.version);
  const want = all.filter(name => name !== "files.txt");
  for (const name of want) if (!names.includes(name)) fault(`No ${name}.`);
  for (const name of names) if (!all.includes(name)) fault(`${name} isn't one of the release's files.`);
  const files = new Map(names.filter(name => want.includes(name)).map(name => [name, fs.readFileSync(path.join(dir, name))]));
  checkManifest(manifest, version, address, [key], own.boxes);
  const packs = checkPacks(manifest, files, version, own.boxes, bridge, short);
  if (lane(version) === "after") {
    const data = fs.readFileSync(path.join(folder, "gateway/boxes.json"));
    if (!isPinned(data, "boxes.json", gatewayPins()) || signed(data, [key], "0.8.0 boxes.json")?.bridge !== manifest?.bridge) {
      fault(`${own.boxes}: the bridge must come unchanged from 0.8.0's pinned boxes.json.`);
    }
  }
  // Both Mac download names must serve the same bytes, as must the two copies of each 0.8.0 feed.
  for (const [copy, of] of stagedCopies(version)) if (files.has(copy) && !sameBytes(files.get(copy), files.get(of))) fault(`${copy} isn't ${of}.`);
  const carriedText = fs.readFileSync(path.join(folder, "signed/carried/boxes.json"));
  const carried = signed(carriedText, [key], "the carried boxes.json");
  // (No file people download names an address only some computers reach: the release's own is a test's.)
  for (const name of [own.boxes, "install.sh", "install.ps1", own.appcast]) if (files.has(name)) publicOnly(files.get(name), address, name);
  publicOnly(carriedText, address, "the carried boxes.json");
  checkManifest(carried, version, address, [key], "the carried boxes.json");
  if (manifest && carried) {
    for (const field of ["pack", "packs", "bridge", "version", "engine", "launch"]) {
      if (JSON.stringify(manifest[field]) !== JSON.stringify(carried[field])) fault(`${own.boxes} and the carried one differ in ${field}.`);
    }
    if (carried.apps) fault("The carried boxes.json names apps: the installers carry the one from before.");
  }

  if (files.has(`box-${version}.tar.gz`) && !sameBytes(files.get(`box-${version}.tar.gz`), files.get(`box-${version}-aarch64-apple-darwin.tar.gz`))) {
    fault(`box-${version}.tar.gz isn't the Apple silicon pack.`);
  }

  // The app on Windows and Linux, built from the commit; each setup and archive carrying that very app and release.
  const apps = new Map();
  for (const target of APP_TARGETS) {
    const pack = files.get(`app-${version}-${target}.tar.gz`);
    if (!pack) continue;
    const inside = untar(gunzipSync(pack));
    apps.set(target, inside);
    const program = inside.get(target.includes("windows") ? "kuvo.exe" : "kuvo");
    if (!program || !holds(program, short) || !holds(program, version)) fault(`${target}'s app wasn't built from ${short} as ${version}.`);
  }
  const boxPack = target => files.get(`box-${version}-${target}.tar.gz`);
  for (const [name, target] of Object.entries(SETUPS)) {
    const setup = files.get(name);
    if (!setup) continue;
    try {
      const { version: carries, files: inside } = carriedBySetup(setup);
      const app = apps.get(target);
      if (carries !== version) fault(`${name} carries ${carries}, not ${version}.`);
      if (!sameBytes(inside.get("kuvo.exe"), app?.get("kuvo.exe")) || !sameBytes(inside.get("launcher.exe"), app?.get("launcher.exe"))) fault(`${name} doesn't carry the app in app-${version}-${target}.tar.gz.`);
      if (!sameBytes(inside.get("box-release/boxes.json"), carriedText)) fault(`${name} doesn't carry the signed release.`);
      if (!sameBytes(inside.get(`box-release/box-${version}-${target}.tar.gz`), boxPack(target))) fault(`${name} doesn't carry ${target}'s pack.`);
      for (const program of ["kuvo-box.exe", "libunwind.dll"]) {
        if (!sameBytes(inside.get(`box-release/${program}`), packs.get(target)?.get(`bin/${program}`))) fault(`${name}'s ${program} isn't its pack's.`);
      }
    } catch (error) {
      fault(`${name}: ${error.message}.`);
    }
  }
  for (const [name, target] of Object.entries(ARCHIVES)) {
    const archive = files.get(name);
    if (!archive) continue;
    const inside = untar(gunzipSync(archive));
    const app = apps.get(target);
    for (const part of ["kuvo", "launcher", "kuvo.png"]) {
      if (!sameBytes(inside.get(`kuvo/${part}`), app?.get(part))) fault(`${name}'s ${part} isn't the one in app-${version}-${target}.tar.gz.`);
    }
    if (!sameBytes(inside.get("kuvo/box-release/kuvo-install"), app?.get("kuvo-install"))) fault(`${name}'s kuvo-install isn't its app pack's.`);
    if (inside.get("kuvo/built-from")?.toString().trim() !== commit) fault(`${name} wasn't built from ${commit}.`);
    if (!sameBytes(inside.get("kuvo/box-release/boxes.json"), carriedText)) fault(`${name} doesn't carry the signed release.`);
    if (!sameBytes(inside.get(`kuvo/box-release/box-${version}-${target}.tar.gz`), boxPack(target))) fault(`${name} doesn't carry ${target}'s pack.`);
    if (!sameBytes(inside.get("kuvo/box-release/kuvo-install-bin"), packs.get(target)?.get("bin/kuvo-box"))) fault(`${name}'s kuvo-install-bin isn't its pack's program.`);
  }

  // What people download it with: the scripts, and the Mac's feed.
  for (const name of SCRIPTS) if (files.has(name)) checkScript(name, files.get(name), version, address, meta.test, files);
  if (files.has(own.appcast)) checkFeed(files.get(own.appcast).toString(), version, files.get(MAC_DMG), address, sparkle, own.appcast);

  said.push(`${files.size} files of ${version}, built from ${short}, signed with ${meta.test ? `the test key ${key}` : "Kuvo's release key"}.`);
  return { dir, files };
}

/** Writes files.txt: each file's SHA-256, size and name. boxes.json is signed again as it's published: it isn't listed.
 *  (boxes-release.json, a release's own record from 0.8.0 on, is: it stays as signed.) */
function list(folder) {
  const { dir, files } = staged(folder);
  if (faults.length) return;
  const lines = [...files].filter(([name]) => name !== "boxes.json").sort(([a], [b]) => a < b ? -1 : 1)
    .map(([name, data]) => `${sha256(data)}  ${String(data.length).padStart(10)}  ${name}`);
  fs.writeFileSync(path.join(dir, "files.txt"), lines.join("\n") + "\n");
  said.push(`Listed in files.txt: ${lines.length} files and their SHA-256.`);
}

async function fetched(url) {
  for (let attempt = 1; ; attempt++) {
    try {
      const response = await fetch(url, { redirect: "follow", cache: "no-store" });
      if (!response.ok) throw new Error(`${response.status}`);
      return Buffer.from(await response.arrayBuffer());
    } catch (error) {
      if (attempt >= 3) { fault(`${url}: ${error.message}`); return undefined; }
      await new Promise(done => setTimeout(done, 2000 * attempt));
    }
  }
}

function listing(text) {
  const listed = new Map();
  for (const line of text?.toString().split("\n").filter(Boolean) ?? []) {
    const [sum, size, name, extra] = line.trim().split(/\s+/);
    if (!name || extra || listed.has(name)) fault(`Invalid or repeated line in files.txt: ${line}`);
    listed.set(name, { sum, size: Number(size) });
  }
  return listed;
}

async function listedDownload(url, entry) {
  const data = await fetched(url);
  if (data && (!entry || entry.size !== data.length || entry.sum !== sha256(data))) fault(`${url} isn't what files.txt says.`);
  return data;
}

async function served(address, version, folder) {
  const meta = folder ? JSON.parse(fs.readFileSync(path.join(folder, "meta.json"), "utf8")) : undefined;
  const keys = meta?.test ? [meta.testKeys.release] : [realKeys().release];
  const sparkle = meta?.test ? meta.testKeys.sparkle : realKeys().sparkle;
  address = address.replace(/\/+$/, "");
  const channel = name => `${address}/download/beta/${name}`;
  const own = name => `${address}/download/v${version}/${name}`;
  // (Its live feeds' names on the channel: the -current ones from 0.8.0 on.)
  const lanes = plan(version, []);
  const live = lanes.lane === "before" ? lanes.live : { appcast: "appcast-current.xml", boxes: "boxes-current.json" };
  const text = await fetched(own("files.txt"));
  const listed = listing(text);
  // The channel: what computers, install.sh and the Mac read.
  const feed = await fetched(channel(live.boxes));
  const manifest = feed && signed(feed, keys, channel(live.boxes));
  const bridge = bridgeOf(manifest, keys, channel(live.boxes));
  const want = expected(version, bridge?.version).filter(name => !["files.txt", "boxes.json"].includes(name));
  for (const name of want) {
    if (text && !listed.has(name)) fault(`files.txt doesn't list ${name}.`);
  }
  const files = new Map();
  for (const [name, entry] of listed) {
    if (!want.includes(name)) { fault(`Unexpected file in files.txt: ${name}`); continue; }
    const data = await listedDownload(own(name), entry);
    if (data) files.set(name, data);
  }
  if (files.has(OLD_MAC_DMG) && !sameBytes(files.get(OLD_MAC_DMG), files.get(MAC_DMG))) fault(`${OLD_MAC_DMG} isn't ${MAC_DMG}.`);
  checkManifest(manifest, version, address, keys, channel(live.boxes));
  if (feed) publicOnly(feed, meta?.test ? address : GITHUB, channel(live.boxes));
  checkPacks(manifest, files, version, channel(live.boxes), bridge);
  // Before 0.8.0 the version tag keeps the scheduled manifest for repair.
  if (lanes.lane === "before") {
    const record = await fetched(own("boxes.json"));
    if (record && !sameBytes(record, feed)) fault(`${own("boxes.json")} differs from the channel's signed release.`);
  } else {
    const record = files.get("boxes-release.json") ?? await fetched(own("boxes-release.json"));
    if (record) {
      const original = signed(record, keys, own("boxes-release.json"));
      checkManifest(original, version, address, keys, own("boxes-release.json"));
      if (!sameRelease(manifest, original)) fault("The live release differs from boxes-release.json.");
    }
  }
  const appcast = await fetched(channel(live.appcast));
  // Shipped 0.7.x and beta.1 Macs use the old repository name even with betas on.
  if (address === GITHUB && lanes.lane === "before") {
    const legacy = "https://github.com/serhatandic/kuvo-code/releases/latest/download/appcast.xml";
    const xml = await fetched(legacy);
    if (xml) {
      const items = xml.toString().match(/<item>[\s\S]*?<\/item>/g) ?? [];
      const stable = feedItem(items[1] ?? "");
      if (items.length !== 2 || !appcast?.toString().includes(items[0]) ||
          stable.build !== "0.7.2" || stable.channel !== undefined || !stable.signature) {
        fault(`${legacy} must offer the current beta and the signed 0.7.2 release.`);
      }
    }
  }
  // What every computer before 0.8.0 reads, where it reads it: 0.8.0's own, pinned, and nothing newer.
  if (lanes.lane === "after" || (lanes.lane === "stone" && address === GITHUB)) {
    const stone = await checkGateway(address, keys, sparkle);
    if (stone?.bridge !== manifest?.bridge) fault("The live bridge differs from 0.8.0’s signed one.");
  }
  if (lanes.lane === "stone") await sameFeeds(channel, live);
  if (lanes.stable) {
    // A stable release is Latest: what 0.7 Macs and every older box read there, and the live feeds.
    const latest = name => `${address}/latest/download/${name}`;
    const record = await fetched(latest(live.boxes));
    if (record) checkManifest(signed(record, keys, latest(live.boxes)), version, address, keys, latest(live.boxes));
    if (record && feed && !sameBytes(record, feed)) fault(`${latest(live.boxes)} isn't ${channel(live.boxes)}.`);
    const mac = await fetched(latest(live.appcast));
    if (mac && appcast && !sameBytes(mac, appcast)) fault(`${latest(live.appcast)} isn't ${channel(live.appcast)}.`);
    if (lanes.lane === "stone") await sameFeeds(latest, live);
    for (const name of DOWNLOADS) await listedDownload(latest(name), listed.get(name));
  }
  for (const name of SCRIPTS) {
    const script = await listedDownload(channel(name), listed.get(name));
    if (!script) continue;
    publicOnly(script, meta?.test ? address : GITHUB, channel(name));
    checkScript(name, script, version, address, meta?.test, files, channel(name));
  }
  if (appcast) publicOnly(appcast, meta?.test ? address : GITHUB, channel(live.appcast));
  if (appcast) checkFeed(appcast.toString(), version, files.get(MAC_DMG) ?? await fetched(own(MAC_DMG)), address, sparkle, channel(live.appcast));
  for (const name of INSTALLERS) await listedDownload(channel(name), listed.get(name));
  said.push(`${address}: ${version} on its own tag (${files.size} files) and on the beta tag${lanes.stable ? " and as the latest release" : ""}, each file as signed and listed${lanes.lane === "before" ? "" : `, the feeds of the versions before ${STONE} ${STONE}'s`}.`);
}

/** Everything an older computer actually downloads must still be available on the original tag.
 * Never follow URLs out of an unpinned document. Check the large files one at a time. */
async function checkGateway(address, keys, sparkle) {
  const pins = gatewayPins();
  const at = name => `${address}/download/v${STONE}/${name}`;
  const pinned = async (url, name) => {
    const data = await fetched(url);
    if (data && isPinned(data, name, pins)) return data;
    fault(`${url} isn't the pinned ${name} from ${STONE}.`);
  };
  if (address === GITHUB) await pinned("https://github.com/serhatandic/kuvo-code/releases/latest/download/appcast.xml", "appcast.xml");
  for (const prefix of ["download/beta", "latest/download"]) {
    for (const name of GATEWAY) await pinned(`${address}/${prefix}/${name}`, name);
  }
  const xml = await pinned(at("appcast.xml"), "appcast.xml");
  const data = await pinned(at("boxes.json"), "boxes.json");

  // The keeper and install.sh name installers outside the signed feeds. Pin
  // the original listing, which also covers the build-time repair record.
  const text = await fetched(at("files.txt"));
  if (address === GITHUB && text && sha256(text) !== "e3bb7f135c6f800e53ddaa2aec44801e2146011f68984ed014927e630c361a2e") {
    fault(`${at("files.txt")} changed since ${STONE} was published.`);
  }
  const listed = listing(text);
  for (const name of DOWNLOADS) {
    const bytes = await listedDownload(at(name), listed.get(name));
    if (name === MAC_DMG && xml) checkFeed(xml.toString(), STONE, bytes, address, sparkle, at("appcast.xml"));
  }
  const record = await listedDownload(at("boxes-release.json"), listed.get("boxes-release.json"));
  const stone = data && signed(data, keys, at("boxes.json"));
  if (!stone) return;
  checkManifest(stone, STONE, address, keys, at("boxes.json"));
  if (!record || !sameRelease(stone, signed(record, keys, at("boxes-release.json")))) fault("0.8.0's repair record differs from its feed.");
  const bridge = bridgeOf(stone, keys, at("boxes.json"));
  for (const entry of [stone.pack, bridge?.pack, ...Object.values(stone.packs), ...Object.values(stone.apps)]) {
    if (!entry) continue;
    const bytes = await fetched(entry.url);
    if (bytes && (sha256(bytes) !== entry.sha256 || bytes.length !== entry.size)) fault(`${entry.url} isn't what ${STONE} signed.`);
  }
  return stone;
}

/** On 0.8.0 itself, the live and frozen names were aliases. */
async function sameFeeds(at, live) {
  for (const [old, now] of [["boxes.json", live.boxes], ["appcast.xml", live.appcast]]) {
    const [a, b] = [await fetched(at(old)), await fetched(at(now))];
    if (a && b && !sameBytes(a, b)) fault(`${at(old)} isn't ${at(now)}: on ${STONE} both are its own.`);
  }
}

/** Only reuse an authenticated, scheduled copy of the already checked release. */
function scheduled(candidate, staged, folder) {
  const meta = JSON.parse(fs.readFileSync(path.join(folder, "meta.json"), "utf8"));
  const keys = [meta.test ? meta.testKeys.release : realKeys().release];
  const live = signed(fs.readFileSync(candidate), keys, candidate);
  const original = signed(fs.readFileSync(staged), keys, staged);
  return sameRelease(live, original);
}

function sameRelease(live, original) {
  if (!live || !original || !validTime(live) || !validTime(original)) return false;
  const body = ({ released, switchAt, ...release }) => JSON.stringify(release);
  return body(live) === body(original);
}

/** Whether every stop on the way to `version` can be had: its signed record is on its own tag, and
 * requires the stop before it. Without one, computers behind it wait for it. */
export async function stopsThere(address, version, keys, ...lists) {
  const before = faults.length;
  for (let stop = requires(version, ...lists); stop && stop !== STONE; stop = requires(stop, ...lists)) {
    const at = `${address}/download/v${stop}/boxes-release.json`;
    const record = await fetched(at);
    const manifest = record && signed(record, keys, at);
    if (manifest && (manifest.version !== stop || manifest.kuvo !== "box/2" || manifest.requires !== requires(stop, ...lists))) {
      fault(`${at} is ${manifest.version} requiring ${manifest.requires}, not ${stop} requiring ${requires(stop, ...lists)}.`);
    }
  }
  return faults.length === before;
}

async function publishable(folder) {
  const meta = JSON.parse(fs.readFileSync(path.join(folder, "meta.json"), "utf8"));
  if (meta.test || meta.testKeys) fault("This is a test release: it's never published.");
  if (meta.address !== GITHUB) fault(`Its files are at ${meta.address}, not ${GITHUB}.`);
  if (!/^\d+\.\d+\.\d+(-beta\.\d+)?$/.test(meta.version) || lane(meta.version) !== "after") {
    fault(`Only releases after ${STONE} can be published.`);
  }
  if (!faults.length) await checkGateway(GITHUB, [realKeys().release], realKeys().sparkle);
  if (!faults.length) await stopsThere(GITHUB, meta.version, [realKeys().release]);
  if (faults.length) return;
  listed(folder);
}

/** Staged whole, as files.txt lists it (a trial's publish takes a test release this far). */
function listed(folder) {
  if (!fs.existsSync(path.join(folder, "release"))) return fault("It isn't staged whole (no release/ folder).");
  staged(folder);
  // (And the list it was staged with is the files that are there.)
  const dir = path.join(folder, "release");
  for (const [sum, size, name] of readListing(path.join(dir, "files.txt"))) {
    const data = fs.readFileSync(path.join(dir, name));
    if (sha256(data) !== sum || data.length !== Number(size)) fault(`${name} changed since it was staged.`);
  }
}

// (Run as a command; imported, it only lends its parts.)
if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(new URL(import.meta.url).pathname)) await main();
async function main() {
const [what, ...rest] = process.argv.slice(2);
try {
  if (what === "scheduled" && rest.length === 3) {
    try { process.exit(scheduled(...rest) ? 0 : 1); } catch { process.exit(1); }
  }
  if (what === "gateway" && !rest.length) await checkGateway(GITHUB, [realKeys().release], realKeys().sparkle);
  else if (what === "staged" && rest.length === 1) staged(path.resolve(rest[0]));
  else if (what === "list" && rest.length === 1) list(path.resolve(rest[0]));
  else if (what === "served" && (rest.length === 2 || rest.length === 3)) await served(rest[0], rest[1], rest[2] && path.resolve(rest[2]));
  else if (what === "publishable" && rest.length === 1) await publishable(path.resolve(rest[0]));
  else if (what === "listed" && rest.length === 1) listed(path.resolve(rest[0]));
  else { console.error("Usage: node scripts/release-check.mjs gateway | staged|list|publishable <release folder> | scheduled <candidate> <staged> <release folder> | served <address> <version> [<release folder>]"); process.exit(2); }
} catch (error) {
  fault(error.stack ?? String(error));
}
for (const line of faults) console.error(`  ✗ ${line}`);
if (faults.length) { console.error(`${faults.length} fault${faults.length === 1 ? "" : "s"}.`); process.exit(1); }
for (const line of said) console.log(line);
}
