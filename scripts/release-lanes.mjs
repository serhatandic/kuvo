// The two feeds on GitHub, and where each release's files go (docs/releases.md, "Two feeds").
//
// Every computer below 0.8.0 updates to 0.8.0 first, then onward. The versions before 0.8.0 read
// appcast.xml and boxes.json on the release marked Latest (and on the `beta` tag): from 0.8.0 on,
// those two are 0.8.0's for good, so they never offer anything newer. Every release after it puts
// those very bytes on its own tag again before it's published. Computers past 0.8.0 read the live
// feeds beside them, appcast-current.xml and boxes-current.json. A release's own signed record, for
// repair, is boxes-release.json on its own tag from 0.8.0 on. Only v0.7.2's shared Mac feed changes while it is Latest.
//
//   node scripts/release-lanes.mjs lane <version>                    before, stone or after
//   node scripts/release-lanes.mjs staged <version> appcast|boxes    the name it's staged under
//   node scripts/release-lanes.mjs copies <version>                  "<copy> <of>" a line: staged under both names
//   node scripts/release-lanes.mjs entries <plan.json> own|channel   "<name> <staged|scheduled|gateway> <source>" a line
//   node scripts/release-lanes.mjs latest                            public download names on Latest, one per line
//   node scripts/release-lanes.mjs pins <appcast.xml> <boxes.json>   0.8.0's pins, as release-gateway.json has them
//   node scripts/release-lanes.mjs notes <version>                   the text of its release on GitHub: what's new, then how to get it
//   node scripts/release-lanes.mjs plan <version> <files.txt>        what goes where, as JSON (scripts/release.sh)
//   node scripts/release-lanes.mjs pinned <file> <name>              the file is 0.8.0's pinned one, or it ends with 1
//   node scripts/release-lanes.mjs whole <plan.json> own|channel <folder>
//       the tag's files (gh's list on standard input, "<name> <size> <sha256 or -> …" a line) are each
//       the one in <folder> under its name, and the frozen ones 0.8.0's pinned ones; or it says what
//       isn't and ends with 1. Nothing is published, or called whole, before this holds.
// RELEASE_GATEWAY names another pins file (a test release's).
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { faults, section } from "./release-notes.mjs";
import { newerVersion } from "./release-version.mjs";

const root = path.resolve(path.dirname(new URL(import.meta.url).pathname), "..");

/** The first stop, which every computer with an earlier version runs before anything newer. Keep with
 * STONE in box/crates/kuvo_keeper/src/stone.rs. */
export const STONE = "0.8.0";
/** The versions every computer runs on its way to a newer one, oldest first (docs/releases.md, "A later
 * stop"). A release requires the last of these before it. Full releases only: a computer that gets no
 * betas takes them too. Never take one out: a stop that fails somewhere gets a repaired one (REPAIRS). */
export const STOPS = [STONE];
/** Each repaired stop, and the stop it repairs ("0.9.1": "0.9.0"), here before it's built. It requires
 * what that one did, never that one: where that one failed it isn't tried again, so nothing that
 * requires it could ever be taken there. It comes after every stop there is, and does the work of
 * the one it repairs and of each after that. */
export const REPAIRS = {};
/** What every version before 0.8.0 reads: 0.8.0's own, once it's out. */
export const GATEWAY = ["appcast.xml", "boxes.json"];
/** What computers past 0.8.0 read. */
export const CURRENT_APPCAST = "appcast-current.xml";
export const CURRENT_BOXES = "boxes-current.json";
/** A release's own signed record on its own tag, from 0.8.0 on. */
export const RECORD = "boxes-release.json";
/** The installers on a channel, beside its feeds; the scripts that install them go last. */
export const MAC_DMG = "Kuvo.dmg";
// Earlier betas build the manual download URL themselves. Old Latest links use this name too.
export const OLD_MAC_DMG = "KuvoCode.dmg";
export const SETUPS = { "KuvoSetup-x64.exe": "x86_64-pc-windows-gnullvm", "KuvoSetup-arm64.exe": "aarch64-pc-windows-gnullvm" };
export const ARCHIVES = { "Kuvo-linux-x86_64.tar.gz": "x86_64-unknown-linux-musl", "Kuvo-linux-aarch64.tar.gz": "aarch64-unknown-linux-musl" };
export const INSTALLERS = [MAC_DMG, OLD_MAC_DMG, ...Object.keys(SETUPS)];
export const SCRIPTS = ["install.ps1", "install.sh"];
export const DOWNLOADS = [...INSTALLERS, ...SCRIPTS, ...Object.keys(ARCHIVES)];

const valid = version => /^\d+\.\d+\.\d+(-beta\.\d+)?$/.test(version);
export const isStable = version => /^\d+\.\d+\.\d+$/.test(version);

/** Which side of 0.8.0 a release is on: `before` it, the `stone` itself, or `after` it. */
export function lane(version) {
  if (!valid(version)) throw new Error(`${version} isn't a release's version.`);
  if (version === STONE) return "stone";
  return newerVersion(version, STONE) ? "after" : "before";
}

/** The version a computer runs before it takes `version` (a repaired stop's betas as itself); none up to 0.8.0. */
export function requires(version, stops = STOPS, repairs = REPAIRS) {
  if (stops[0] !== STONE || !stops.every((stop, i) => isStable(stop) && (!i || newerVersion(stop, stops[i - 1])))) {
    throw new Error(`The stops are full releases from ${STONE} on, oldest first: ${stops.join(", ")}.`);
  }
  if (!valid(version)) throw new Error(`${version} isn't a release's version.`);
  for (const [repaired, stop] of Object.entries(repairs)) {
    if (!isStable(repaired) || !stops.includes(stop) || stop === STONE || !newerVersion(repaired, stop)) throw new Error(`${repaired} can't repair ${stop}.`);
  }
  let before = version;
  for (let stop = repairs[version.replace(/-beta\..*$/, "")]; stop; stop = repairs[stop]) before = stop;
  return stops.filter(stop => newerVersion(before, stop)).at(-1);
}

/** The names a release's feed and signed record are staged under, in its release/ folder. */
export function staged(version) {
  return lane(version) === "after"
    ? { appcast: CURRENT_APPCAST, boxes: RECORD }
    : { appcast: "appcast.xml", boxes: "boxes.json" };
}

/** What's staged besides: 0.8.0 carries its feed and record under both names. */
export function stagedCopies(version) {
  const copies = [[OLD_MAC_DMG, MAC_DMG]];
  if (lane(version) === "stone") copies.push([CURRENT_APPCAST, "appcast.xml"], [RECORD, "boxes.json"]);
  return copies;
}

// Refuse stale staging directories and resumed drafts. Never delete an asset to make them pass.
function checkArchives(version, names) {
  if (lane(version) !== "after") return;
  for (const name of names) {
    if (name === `box-${version}.tar.gz` || name === "box-0.8.0-beta.49.tar.gz") {
      throw new Error(`${name} is obsolete on v${version}. Keep the old archives on v${STONE}.`);
    }
  }
}

/**
 * Where each file of a release goes once it's published, and where from:
 *   {staged: name}      the file staged in release/
 *   {scheduled: name}   the staged signed manifest, signed again as published now (once, the same bytes everywhere)
 *   {gateway: name}     0.8.0's own file, as pinned (scripts/release-gateway.json)
 * `own` is the release's own tag, v<version>; for a stable release it's marked Latest once it's whole.
 * `channel` is the `beta` tag, replaced file by file: installers, the frozen feeds, the live ones, install.ps1 and install.sh last.
 * `listedNames` are the files files.txt lists (the staged ones that go on the own tag).
 */
export function plan(version, listedNames) {
  const kind = lane(version);
  checkArchives(version, listedNames);
  const names = staged(version);
  const own = [...listedNames.map(name => ({ name, from: { staged: name } })), { name: "files.txt", from: { staged: "files.txt" } }];
  const scheduled = { scheduled: names.boxes };
  const stable = isStable(version);
  // Before the gateway, the keeper repairs from boxes.json on the version tag.
  // It is signed at publication time, so files.txt never includes it.
  if (kind === "before") own.push({ name: "boxes.json", from: scheduled });
  // A stable release's own tag becomes Latest: it carries what every computer reads there.
  if (stable && kind === "stone") own.push({ name: "boxes.json", from: scheduled }, { name: CURRENT_BOXES, from: scheduled });
  if (stable && kind === "after") {
    own.push(...GATEWAY.map(name => ({ name, from: { gateway: name } })), { name: CURRENT_BOXES, from: scheduled });
  }
  if (kind === "before" && stable) throw new Error(`${version} is a release before ${STONE}: only betas come before it.`);
  const channel = INSTALLERS.map(name => ({ name, from: { staged: name } }));
  if (kind === "after") channel.push(...GATEWAY.map(name => ({ name, from: { gateway: name } })));
  else channel.push({ name: "appcast.xml", from: { staged: "appcast.xml" } }, { name: "boxes.json", from: scheduled });
  if (kind !== "before") channel.push({ name: CURRENT_APPCAST, from: { staged: names.appcast } }, { name: CURRENT_BOXES, from: scheduled });
  channel.push(...SCRIPTS.map(name => ({ name, from: { staged: name } })));
  return { version, lane: kind, stable, latest: stable, own, channel, live: kind === "after" ? { appcast: CURRENT_APPCAST, boxes: CURRENT_BOXES } : { appcast: "appcast.xml", boxes: "boxes.json" } };
}

/** 0.8.0's frozen feeds, as pinned in the checkout once 0.8.0 is published; undefined before. */
export function gatewayPins(file = process.env.RELEASE_GATEWAY || path.join(root, "scripts/release-gateway.json")) {
  // (A test release's own pins are there once its 0.8.0 is laid out or published.)
  if (process.env.RELEASE_GATEWAY && file === process.env.RELEASE_GATEWAY && !fs.existsSync(file)) return undefined;
  const pins = JSON.parse(fs.readFileSync(file, "utf8"));
  if (pins.version !== STONE) throw new Error(`release-gateway.json pins ${pins.version}, not ${STONE}.`);
  if (!pins.files) return undefined;
  for (const name of GATEWAY) {
    if (!/^[0-9a-f]{64}$/.test(pins.files[name]?.sha256 ?? "") || !(pins.files[name]?.size > 0)) throw new Error(`release-gateway.json pins no ${name}.`);
  }
  return pins.files;
}

/** The list must account for the whole staged directory before a plan uses its names.
 * boxes.json gets a publication time and signature separately. */
export function readListing(file) {
  const rows = fs.readFileSync(file, "utf8").split("\n").filter(Boolean).map(line => line.trim().split(/\s+/));
  const expected = new Set(fs.readdirSync(path.dirname(file))
    .filter(name => !name.startsWith(".") && name !== "files.txt" && name !== "boxes.json"));
  for (const row of rows) {
    if (row.length !== 3 || !expected.delete(row[2])) throw new Error(`Unexpected or repeated file in files.txt: ${row.join(" ")}`);
  }
  if (expected.size) throw new Error(`Missing from files.txt: ${[...expected].join(", ")}`);
  return rows;
}

const sha256 = data => crypto.createHash("sha256").update(data).digest("hex");

/**
 * Faults that keep a tag from being published (or a channel from being called whole), failing closed:
 * each file the plan names for it is there, uploaded, with the size and SHA-256 of the one it should be.
 * `have` maps a name to what the tag holds ({sha256, size, state}, or nothing where it isn't there);
 * `want` maps a name to the file it must be ({sha256, size}, or nothing where that isn't known, which
 * is a fault too). A frozen file must be 0.8.0's pinned one, whatever `want` says.
 */
export function incomplete(files, have, want, pins) {
  const faults = [];
  for (const { name, from } of files) {
    const there = have[name], wanted = want[name];
    if (from.gateway) {
      if (!pins?.[from.gateway]) { faults.push(`${STONE}'s ${name} isn't pinned yet (scripts/release-gateway.json): no release after ${STONE} is published without it.`); continue; }
      const pin = pins[from.gateway];
      if (wanted && (wanted.sha256 !== pin.sha256 || wanted.size !== pin.size)) faults.push(`${name} isn't ${STONE}'s pinned one.`);
      if (there && (there.sha256 !== pin.sha256 || there.size !== pin.size)) faults.push(`${name} on the tag isn't ${STONE}'s pinned one.`);
    }
    if (!wanted) { faults.push(`${name} isn't here to compare with.`); continue; }
    if (!there) { faults.push(`No ${name}.`); continue; }
    if (there.state !== "uploaded") faults.push(`${name} isn't uploaded whole (${there.state ?? "no state"}).`);
    if (!/^[0-9a-f]{64}$/.test(there.sha256 ?? "")) faults.push(`${name}'s SHA-256 isn't known.`);
    else if (there.sha256 !== wanted.sha256 || there.size !== wanted.size) faults.push(`${name} isn't the file it should be.`);
  }
  return faults;
}

/** Whether a file is 0.8.0's pinned one. */
export function isPinned(data, name, pins) {
  return Boolean(pins?.[name]) && pins[name].sha256 === sha256(data) && pins[name].size === data.length;
}

// (Run as a command; imported, it only lends its parts.)
if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(new URL(import.meta.url).pathname)) {
  const [what, ...rest] = process.argv.slice(2);
  try {
    if (what === "lane" && rest.length === 1) console.log(lane(rest[0]));
    else if (what === "notes" && rest.length === 1 && valid(rest[0])) {
      const version = rest[0];
      const missing = faults(version);
      if (missing.length) throw new Error(missing.join("\n"));
      const at = `https://github.com/serhatandic/kuvo/releases/download/v${version}`;
      console.log(`Kuvo ${version}${isStable(version) ? "" : ", a beta"}.\n\n${section(version)}\n\n### Download\n\nMac users can download ${MAC_DMG}. Windows users can choose KuvoSetup-x64.exe or KuvoSetup-arm64.exe.\n\nTo install from a terminal, run \`curl -fsSL ${at}/install.sh | sh\` on Linux or a Mac, or \`irm ${at}/install.ps1 | iex\` in PowerShell on Windows.`);
    }
    else if (what === "staged" && rest.length === 2 && ["appcast", "boxes"].includes(rest[1])) console.log(staged(rest[0])[rest[1]]);
    else if (what === "copies" && rest.length === 1) for (const [copy, of] of stagedCopies(rest[0])) console.log(`${copy} ${of}`);
    else if (what === "latest" && !rest.length) console.log([...GATEWAY, CURRENT_APPCAST, CURRENT_BOXES, ...DOWNLOADS].join("\n"));
    else if (what === "entries" && rest.length === 2 && ["own", "channel"].includes(rest[1])) {
      for (const { name, from } of JSON.parse(fs.readFileSync(rest[0], "utf8"))[rest[1]]) console.log(`${name} ${Object.keys(from)[0]} ${Object.values(from)[0]}`);
    } else if (what === "pins" && rest.length === 2) {
      const pin = file => { const data = fs.readFileSync(file); return { sha256: sha256(data), size: data.length }; };
      console.log(JSON.stringify({ about: JSON.parse(fs.readFileSync(path.join(root, "scripts/release-gateway.json"), "utf8")).about, version: STONE,
        files: { "appcast.xml": pin(rest[0]), "boxes.json": pin(rest[1]) } }, null, 2));
    }
    else if (what === "plan" && rest.length === 2) {
      const names = readListing(rest[1]).map(row => row[2]);
      console.log(JSON.stringify(plan(rest[0], names)));
    } else if (what === "pinned" && rest.length === 2) {
      process.exit(isPinned(fs.readFileSync(rest[0]), rest[1], gatewayPins()) ? 0 : 1);
    } else if (what === "whole" && rest.length === 3 && ["own", "channel"].includes(rest[1])) {
      const planned = JSON.parse(fs.readFileSync(rest[0], "utf8"));
      const files = planned[rest[1]];
      // (gh's list: "<name> <size> <sha256> <id> <state>" a line. A SHA-256 GitHub doesn't give is filled in
      // by downloading the file (scripts/release.sh): "-" here is a fault, never a match.)
      const there = new Map(fs.readFileSync(0, "utf8").split("\n").filter(Boolean).map(line => line.split(" "))
        .map(([name, size, sum, , state]) => [name, { size: Number(size), sha256: sum, state }]));
      if (rest[1] === "own") checkArchives(planned.version, there.keys());
      const have = {}, want = {};
      for (const { name } of files) {
        const file = path.join(rest[2], name);
        if (fs.existsSync(file)) { const data = fs.readFileSync(file); want[name] = { sha256: sha256(data), size: data.length }; }
        if (there.has(name)) have[name] = there.get(name);
      }
      const faults = incomplete(files, have, want, gatewayPins());
      for (const fault of faults) console.error(`  ✗ ${fault}`);
      process.exit(faults.length ? 1 : 0);
    } else { console.error("Usage: node scripts/release-lanes.mjs lane <version> | plan <version> <files.txt> | pinned <file> <name>"); process.exit(2); }
  } catch (error) {
    console.error(error.message);
    process.exit(1);
  }
}
