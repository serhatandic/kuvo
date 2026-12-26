#!/usr/bin/env node
// Builds the boat.dev image every rented computer starts from (BOAT_TEMPLATE), from one release.
// The release script runs it after publishing (scripts/release-image.sh); by hand it's
//
//   BOAT_BUILD_KEY=boat_… node account/boat-template/build.mjs --release <version> [--name kuvo-rental]
//       [--feed <address or file>] [--minutes 45] [--print-script] [--keep-builder] [--unconfined]
//
// 1. Reads the release's own signed record from its tag (--feed names another place: an https
//    address or a file) and checks its signature against the update keys pinned in the box
//    (box/crates/kuvo_keeper/src/manifest.rs), then picks the Linux pack. The builder downloads
//    the pack itself, from the https address the release names.
// 2. Clears what a run that was cut off left at boat: sandboxes with this build's label, and the
//    image <name>-next.
// 3. Makes a builder sandbox (no account secrets) whose one-time setup script, running as
//    boat's `user`, installs the baseline packages (BASELINE_PACKAGES), makes `kuvo` (the user
//    Kuvo and its agents run as: no general sudo, and boat's `user` home closed to it), downloads that
//    pack, checks its SHA-256 and size, and installs the outbound rules (firewall.nft,
//    kuvo-firewall.service) and Kuvo's service (kuvo-rental.service, prepare, run) without starting it.
//    No Kuvo home, identity, sign-in, key or user data is made: a rental's own comes at its first
//    start, from its claim.
// 4. Stops the builder, saves its disk as <name>-next, starts a sandbox from that and installs Kuvo
//    there as a rental does (checkScript). Only then is the disk saved as <name>: boat keeps the
//    image already there until the new one is ready.
// 5. However it ends, also stopped half-way (Ctrl-C, SIGTERM), deletes the sandboxes and <name>-next.
//    --keep-builder leaves the builder to look at, until the next run.
//
// One build of a name at a time: each clears the other's. The key needs sandbox create, read, stop and
// delete-own and snapshot read and write (README, "The template"); it's never the account service's
// BOAT_API_KEY, is sent only to BOAT_API_BASE and never printed.
// --print-script checks the feed and prints the setup script, calling nothing on boat.
import { createPublicKey, verify, createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { staged } from "../../scripts/release-lanes.mjs";
import { TARGET, SETUP_SCRIPT_LIMIT, checkScript, manifestPack, setupScript } from "./setup-script.ts";

const RELEASES = "https://github.com/serhatandic/kuvo/releases/download";

const here = (name) => new URL(name, import.meta.url);

function options(argv) {
  const given = { name: "kuvo-rental", arch: "x86_64", release: "", feed: "", minutes: 45, printScript: false, keepBuilder: false, unconfined: false };
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i];
    const value = () => { const next = argv[++i]; if (next === undefined) fail(`${flag} needs a value`); return next; };
    if (flag === "--name") given.name = value();
    else if (flag === "--arch") given.arch = value();
    else if (flag === "--release") given.release = value();
    else if (flag === "--feed") given.feed = value();
    else if (flag === "--minutes") given.minutes = Number(value());
    else if (flag === "--print-script") given.printScript = true;
    else if (flag === "--keep-builder") given.keepBuilder = true;
    else if (flag === "--unconfined") given.unconfined = true;
    else fail(`unknown option ${flag}`);
  }
  if (!/^[a-z0-9][a-z0-9-]{0,57}$/.test(given.name) || given.name.endsWith("-next") || ["latest", "tree", "pull", "rm", "save", "current", "self", "new"].includes(given.name)) fail("--name: a-z, 0-9 and -, at most 58, and not …-next");
  if (!TARGET[given.arch]) fail("--arch: x86_64 or aarch64");
  if (!(given.minutes > 0 && given.minutes <= 240)) fail("--minutes: up to 240");
  if (!given.release && !given.feed) fail("name the release: --release <version>");
  // Its own record, never a feed that moves on or stays behind (docs/releases.md, "Two feeds").
  if (given.release && !given.feed) {
    try { given.feed = `${RELEASES}/v${given.release}/${staged(given.release).boxes}`; } catch (error) { fail(error.message); }
  }
  return given;
}

function fail(message) {
  console.error(`build.mjs: ${message}`);
  process.exit(1);
}

/** The update keys every box trusts, read from the box's own source so they can't drift. */
function pinnedKeys(base) {
  const testKey = process.env.KUVO_TEST_TEMPLATE_KEY;
  if (testKey) {
    // Only a scenario on this machine may bring its own key.
    if (!(base.protocol === "http:" && base.hostname === "127.0.0.1")) fail("KUVO_TEST_TEMPLATE_KEY is for a loopback stand-in only");
    return [Buffer.from(testKey, "base64")];
  }
  const source = readFileSync(here("../../box/crates/kuvo_keeper/src/manifest.rs"), "utf8");
  const keys = [...source.matchAll(/const (?:RELEASE|OFFLINE)_UPDATE_KEY: &str = "([A-Za-z0-9+/=]+)";/g)].map((m) => Buffer.from(m[1], "base64"));
  if (keys.length !== 2 || keys.some((key) => key.length !== 32)) fail("couldn't read the pinned update keys");
  return keys;
}

/** The release feed: an https address, or a file. */
async function readFeed(feed) {
  if (!/^https?:\/\//.test(feed)) { try { return readFileSync(resolve(feed)); } catch { fail(`couldn't read ${resolve(feed)}`); } }
  const rehearsal = process.env.KUVO_TEST_TEMPLATE_KEY && new URL(feed).hostname === "127.0.0.1";
  if (!feed.startsWith("https://") && !rehearsal) fail("--feed: an https address or a file");
  // GitHub's latest/download redirects; what's trusted is the signature and SHA-256, not the address.
  const response = await fetch(feed, { signal: AbortSignal.timeout(300_000) }).catch((error) => fail(`the release feed couldn't be read (${error.cause?.code ?? error.message})`));
  if (!response.ok) fail(`the release feed answered ${response.status}`);
  const bytes = Buffer.from(await response.arrayBuffer());
  if (bytes.length > 1024 * 1024) fail("the release feed is larger than expected");
  return bytes;
}

/**
 * The signed manifest's Linux pack, after checking the signature: {version, pack: {url, sha256,
 * size, name}}. Read as the box reads it (kuvo_keeper's manifest.rs): a Rust release's pack for a
 * target is `packs[target]`; `pack` is the compatibility pack older computers step through.
 */
function release(bytes, keys, target) {
  let signed;
  try { signed = JSON.parse(bytes.toString("utf8")); } catch { fail("the release feed isn't JSON"); }
  const key = Buffer.from(String(signed.key ?? ""), "base64");
  if (!keys.some((pinned) => pinned.equals(key))) fail("the release feed isn't signed with a pinned update key");
  const manifest = Buffer.from(String(signed.manifest ?? ""), "base64");
  const publicKey = createPublicKey({ key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), key]), format: "der", type: "spki" });
  if (!verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), manifest]), publicKey, Buffer.from(String(signed.signature ?? ""), "base64"))) fail("the release feed's signature doesn't check out");
  let found;
  try { found = manifestPack(manifest, target); } catch (error) { fail(error.message); }
  return { ...found, envelope: bytes };
}

/** What boat refused or didn't answer. `passing`: it may go by itself (no answer, a limit, boat's own fault). */
class BoatError extends Error {
  constructor(message, status, passing) { super(message); this.status = status; this.passing = passing; }
}

async function boat(method, path, body, headers = {}) {
  const response = await fetch(`${base.toString().replace(/\/$/, "")}${path}`, {
    method, redirect: "error", signal: AbortSignal.timeout(30_000),
    headers: { authorization: `Bearer ${key}`, accept: "application/json", ...(body === undefined ? {} : { "content-type": "application/json" }), ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  }).catch((error) => { throw new BoatError(`boat couldn't be reached (${error.cause?.code ?? error.name})`, 0, true); });
  const value = await response.json().catch(() => null);
  if (!response.ok || value?.ok !== true) {
    const code = plain(value?.code ?? value?.error?.code);
    throw new BoatError(`boat ${method} ${path.split("?")[0]} answered ${response.status} ${code}`.trim(), response.status, response.status === 429 || response.status >= 500);
  }
  return value;
}

/** boat's own words, on one line. */
const plain = (text) => String(text ?? "").replace(/[^\x20-\x7e]+/g, " ").trim().slice(0, 300);

const pause = Number(process.env.KUVO_TEST_TEMPLATE_POLL_MS || 5000);
const PATIENCE = 60 * pause; // Five minutes without an answer from boat ends the build.
const stopping = new AbortController();
const rest = () => new Promise((resolve) => {
  const timer = setTimeout(done, pause);
  function done() { clearTimeout(timer); stopping.signal.removeEventListener("abort", done); resolve(); }
  stopping.signal.addEventListener("abort", done);
});

function goesOn() {
  if (stopping.signal.aborted) throw new Error("it was stopped");
  if (Date.now() > end) throw new Error(`it took longer than ${given.minutes} minutes`);
}

/** Asks again until `check` gives something, while there's time and boat answers. */
async function until(check) {
  let answered = Date.now();
  for (;;) {
    goesOn();
    try {
      const done = await check();
      if (done !== undefined) return done;
      answered = Date.now();
    } catch (error) {
      if (!error.passing || Date.now() - answered > PATIENCE) throw error;
    }
    await rest();
  }
}

const sandboxAt = (id) => `/sandboxes/${encodeURIComponent(id)}`;
const imageAt = (name) => `/saved-snapshots/${encodeURIComponent(name)}`;

/** A sandbox of this build, once its setup script has ended well. */
async function sandbox(what, more) {
  goesOn();
  const id = (await boat("POST", "/sandboxes", { type: "small", ttlSeconds: 3600, noEnv: true, labels: { [LABEL]: given.name }, ...more })
    .catch((error) => { unanswered ||= error.passing; throw error; })).sandbox.id;
  made.add(id);
  builder ??= id; // (The first one: kept by --keep-builder, also where its setup fails.)
  const ended = await until(async () => {
    const seen = (await boat("GET", sandboxAt(id))).sandbox;
    return seen.setupStatus === "done" || seen.setupStatus === "failed" ? seen : undefined;
  });
  if (ended.setupStatus !== "done") throw new Error(`${what} failed on ${id} (${plain(ended.setupError) || "no detail"})`);
  return id;
}

/** Saves the builder's disk under `name`, and waits until it's what that name starts. */
async function save(name) {
  goesOn();
  await boat("POST", "/saved-snapshots", { sandboxId: builder, name });
  const saved = await until(async () => {
    const image = (await boat("GET", imageAt(name))).snapshot;
    // (Under a name that's in use, boat may still show the image it replaces.)
    return image.sourceSandboxId === builder && (image.status === "ready" || image.status === "failed") ? image : undefined;
  });
  if (saved.status !== "ready") throw new Error(`boat couldn't save ${name} (${plain(saved.error) || "no detail"})`);
}

/**
 * Whether a sandbox is an image build's. Rentals are in the same account and start from what a build
 * saved, so its label alone isn't enough: one that's anybody's rental is never cleared.
 */
const isBuilds = (each) => each.labels?.[LABEL] === given.name && each.labels[RENTAL_LABEL] === undefined
  && [`${given.name}-build-`, `${given.name}-check-`].some((start) => String(each.name).startsWith(start));

/** This build's sandboxes at boat, by their label: one whose create lost its answer is there too. */
async function labelled(inTime) {
  const found = [];
  for (let cursor = null, pages = 0; pages < 50; pages++) {
    inTime();
    const query = new URLSearchParams({ label: `${LABEL}=${given.name}`, limit: "200", ...(cursor ? { cursor } : {}) });
    const answer = await boat("GET", `/sandboxes?${query}`);
    found.push(...answer.sandboxes.filter((each) => isBuilds(each) && each.state !== "cancelled").map((each) => each.id));
    const before = cursor;
    cursor = answer.pageInfo?.hasMore === true ? answer.pageInfo.nextCursor : null;
    if (!cursor || cursor === before) break;
  }
  return found;
}

const deleted = new Set();
/** Deletes this build's sandboxes and <name>-next, and only those. Gives what couldn't be, in words. `inTime` throws once there's no time left. */
async function clear(inTime, kept) {
  const left = [];
  const attempt = async (what, work) => { try { await work(); } catch (error) { if (error.status !== 404) left.push(`${what}: ${error.message}`); } };
  for (const id of new Set([...made, ...await labelled(inTime)])) {
    if (id === kept || deleted.has(id)) continue;
    inTime();
    await attempt(id, async () => {
      await boat("DELETE", sandboxAt(id), undefined, { "x-ascii-confirm-delete": id });
      deleted.add(id);
    });
  }
  // (boat answers 409 while it's still being saved.)
  await attempt(next, () => boat("DELETE", imageAt(next)));
  return left;
}

/** The same at the end, tried for up to five minutes, whatever came before. */
async function clearAtTheEnd() {
  let left = [];
  const enough = Date.now() + PATIENCE;
  // A sandbox whose create had no answer may show up a little later.
  const settled = unanswered ? Date.now() + 12 * pause : 0;
  const inTime = () => { if (Date.now() > enough) throw new Error("boat took too long"); };
  for (;;) {
    try { left = await clear(inTime, given.keepBuilder ? builder : undefined); } catch (error) { left = [error.message]; }
    if ((!left.length && Date.now() >= settled) || Date.now() > enough) break;
    await new Promise((resolve) => setTimeout(resolve, pause));
  }
  if (left.length) console.error(`Left at boat, for the next build to clear: ${left.join("; ")}`);
}

const given = options(process.argv.slice(2));
const base = new URL(process.env.BOAT_API_BASE || "https://boat.dev/api/v1");
// The build key goes only to boat (or a stand-in on this machine).
if (!((base.protocol === "https:" && base.hostname === "boat.dev") || (base.protocol === "http:" && base.hostname === "127.0.0.1"))) fail("BOAT_API_BASE must be https://boat.dev/…");
const found = release(await readFeed(given.feed), pinnedKeys(base), TARGET[given.arch]);
if (given.release && found.version !== given.release) fail(`the release feed is ${found.version}'s, not ${given.release}'s`);
let script;
try { script = setupScript(found, given); } catch (error) { fail(error.message); }
if (Buffer.byteLength(script) > SETUP_SCRIPT_LIMIT) fail("the setup script is over boat's 64 KB");
if (given.printScript) {
  process.stdout.write(script);
  process.exit(0);
}
const key = process.env.BOAT_BUILD_KEY ?? "";
if (!/^[\x21-\x7e]{16,512}$/.test(key)) fail("set BOAT_BUILD_KEY to the boat key for this build");

const LABEL = "kuvo-template-build";
const RENTAL_LABEL = "kuvo-rental"; // (account/src/boat.ts)
const next = `${given.name}-next`;
const end = Date.now() + given.minutes * 60_000;
const made = new Set();
let builder, problem, unanswered = false;
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => stopping.abort());
// (A closed Terminal takes the output with it, not the clearing up.)
for (const stream of [process.stdout, process.stderr]) stream.on("error", () => {});

console.log(`Kuvo ${found.version}, pack ${found.pack.name} (sha256 ${found.pack.sha256.slice(0, 12)}…)`);
try {
  for (const left of await clear(goesOn)) console.error(`Couldn't clear what an earlier build left: ${left}`);
} catch (error) { fail(error.message); }
try {
  console.log("Setting up a builder…");
  await sandbox("the setup script", { name: `${given.name}-build-${Date.now().toString(36)}`, setupScript: script });
  console.log(`Saving its disk as ${next}…`);
  await boat("POST", `${sandboxAt(builder)}/stop`, {});
  await until(async () => (await boat("GET", sandboxAt(builder))).sandbox.state === "archived" ? true : undefined);
  await save(next);
  console.log("Starting a sandbox from it and installing Kuvo there…");
  await sandbox("the check", { name: `${given.name}-check-${Date.now().toString(36)}`, from: next, setupScript: checkScript(found) });
  console.log(`Saving it as ${given.name}…`);
  await save(given.name);
} catch (error) { problem = error.message; }
console.log("Clearing up at boat…");
await clearAtTheEnd();
if (problem) fail(problem);
console.log(`The image ${given.name} is ready with Kuvo ${found.version} (BOAT_TEMPLATE=${given.name} for the account service).`);
console.log(`(sha256 of the release feed it holds: ${createHash("sha256").update(found.envelope).digest("hex")})`);
