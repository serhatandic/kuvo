#!/usr/bin/env node
// Builds the boat.dev image every rented computer starts from (BOAT_TEMPLATE), from one release.
// The release script runs it after publishing (scripts/release-image.sh); by hand it's
//
//   BOAT_BUILD_KEY=boat_… node account/boat-template/build.mjs --release <version> [--name kuvo-rental]
//       [--feed <address or file>] [--minutes 45] [--print-script] [--keep-builder] [--unconfined]
//   BOAT_BUILD_KEY=boat_… node account/boat-template/build.mjs --clear [--name kuvo-rental]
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
//    --keep-builder leaves the builder to look at, until the next run. A builder boat may still be
//    saving as <name> is never deleted: that image is the one rentals would start from.
//
// --minutes is for all of it, clearing up included. --clear only does step 2.
// It ends with 0 once <name> is this build's, read again after clearing up. Otherwise with these added up:
// 1 no new image, 2 what <name> starts isn't certain, 4 something is left at boat.
//
// One build of a name at a time: each clears the other's. The key needs sandbox create, read, stop and
// delete-own and snapshot read and write (README, "The template"); it's never the account service's
// BOAT_API_KEY, is sent only to BOAT_API_BASE and never printed.
// --print-script checks the feed and prints the setup script, calling nothing on boat.
import { createPublicKey, verify, createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { staged } from "../../scripts/release-lanes.mjs";
import { TARGET, CHECK_STEPS, SETUP_SCRIPT_LIMIT, checkScript, manifestPack, setupScript } from "./setup-script.ts";

const RELEASES = "https://github.com/serhatandic/kuvo/releases/download";

const here = (name) => new URL(name, import.meta.url);

function options(argv) {
  const given = { name: "kuvo-rental", arch: "x86_64", release: "", feed: "", minutes: 45, printScript: false, keepBuilder: false, clear: false, unconfined: false };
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
    else if (flag === "--clear") given.clear = true;
    else if (flag === "--unconfined") given.unconfined = true;
    else fail(`unknown option ${flag}`);
  }
  if (!/^[a-z0-9][a-z0-9-]{0,57}$/.test(given.name) || given.name.endsWith("-next") || ["latest", "tree", "pull", "rm", "save", "current", "self", "new"].includes(given.name)) fail("--name: a-z, 0-9 and -, at most 58, and not …-next");
  if (!TARGET[given.arch]) fail("--arch: x86_64 or aarch64");
  if (!(given.minutes > 0 && given.minutes <= 240)) fail("--minutes: up to 240");
  if (given.clear) return given;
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
  const response = await fetch(feed, { signal: within(300_000, end) }).catch((error) => fail(`the release feed couldn't be read (${error.cause?.code ?? error.message})`));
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
    method, redirect: "error", signal: within(30_000, whole),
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

/** Ends a request after `most`, or at `latest` where that comes first. */
const within = (most, latest) => AbortSignal.timeout(Math.round(Math.max(1, Math.min(most, latest - Date.now()))));

const pause = Number(process.env.KUVO_TEST_TEMPLATE_POLL_MS || 5000);
const SAVED = ["ready", "failed"];
const PATIENCE = 60 * pause; // Five minutes without an answer from boat ends the build.
const stopping = new AbortController();
const rest = () => new Promise((resolve) => {
  const timer = setTimeout(done, pause);
  function done() { clearTimeout(timer); stopping.signal.removeEventListener("abort", done); resolve(); }
  stopping.signal.addEventListener("abort", done);
});

function goesOn() {
  if (stopping.signal.aborted) throw new Error("it was stopped");
  if (Date.now() > end) throw new Error(`it couldn't be done in ${given.minutes} minutes, clearing up included`);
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

/** The sandbox as boat has it, where it hasn't ended for good. */
async function running(id, what) {
  const seen = (await boat("GET", sandboxAt(id))).sandbox;
  if ((seen.state === "error" || seen.state === "cancelled") && seen.setupStatus !== "failed") throw new Error(`${what} can't go on: boat says ${id} is ${seen.state === "error" ? "in error" : "cancelled"}`);
  return seen;
}

/** A sandbox of this build, once its setup script has ended well. */
async function sandbox(what, more, steps = {}) {
  goesOn();
  const id = (await boat("POST", "/sandboxes", { type: "small", ttlSeconds: 3600, noEnv: true, labels: { [LABEL]: given.name }, ...more })
    .catch((error) => { unanswered ||= error.passing; throw error; })).sandbox.id;
  made.add(id);
  builder ??= id; // (The first one: kept by --keep-builder, also where its setup fails.)
  const ended = await until(async () => {
    const seen = await running(id, what);
    return seen.setupStatus === "done" || seen.setupStatus === "failed" ? seen : undefined;
  });
  if (ended.setupStatus !== "done") {
    const detail = plain(ended.setupError) || "no detail";
    const step = steps[/\b\d+\b/.exec(detail)?.[0]];
    throw new Error(`${what} failed on ${id}${step ? ` at ${step}` : ""} (${detail})`);
  }
  return id;
}

/** What came of saving the builder under `name`, once that's known. */
async function savedAs(name) {
  const image = (await boat("GET", imageAt(name))).snapshot;
  // (Under a name that's in use, boat may still show the image it replaces.)
  if (image.sourceSandboxId !== builder || !SAVED.includes(image.status)) return undefined;
  if (name === given.name) replacing = image.status;
  return image;
}

/** Saves the builder's disk under `name`, and waits until it's what that name starts. */
async function save(name) {
  goesOn();
  if (name === given.name) replacing = "asked";
  await boat("POST", "/saved-snapshots", { sandboxId: builder, name })
    .catch((error) => { if (!error.passing) replacing = undefined; throw error; });
  const saved = await until(() => savedAs(name));
  if (saved.status !== "ready") throw new Error(`boat couldn't save ${name} (${plain(saved.error) || "no detail"})`);
}

/**
 * After the last save was asked for and not seen through (stopped, out of time, no answer): boat may
 * still be at it, from the builder. Waits up to five minutes more to know.
 */
async function settle() {
  if (replacing !== "asked") return;
  console.log(`Waiting for boat to finish saving ${given.name}…`);
  for (const enough = Math.min(Date.now() + PATIENCE, (end + whole) / 2); Date.now() < enough;) {
    if (await savedAs(given.name).catch(() => undefined)) return;
    await rest();
  }
}

/** What <name> starts after all that, or undefined where boat doesn't say. */
async function imageNow() {
  for (const enough = Math.min(Date.now() + PATIENCE, whole); ;) {
    try { return (await boat("GET", imageAt(given.name))).snapshot; } catch (error) {
      if (!error.passing || Date.now() + pause > enough) { console.error(error.message); return undefined; }
    }
    await rest();
  }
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

/** The sandbox boat is saving as <name> right now: deleting it could lose that image. */
async function beingSaved() {
  try {
    const image = (await boat("GET", imageAt(given.name))).snapshot;
    return SAVED.includes(image.status) ? undefined : image.sourceSandboxId;
  } catch (error) { if (error.status !== 404) throw error; }
}

const deleted = new Set();
/** Deletes this build's sandboxes and <name>-next, and only those. Gives what couldn't be, in words. `inTime` throws once there's no time left. */
async function clear(inTime, kept) {
  const left = [];
  const attempt = async (what, work) => { try { await work(); } catch (error) { if (error.status !== 404) left.push(`${what}: ${error.message}`); } };
  const going = [...new Set([...made, ...await labelled(inTime)])].filter((id) => id !== kept && !deleted.has(id));
  const saving = going.length ? await beingSaved() : undefined;
  for (const id of going) {
    if (id === saving) { left.push(`${id}: boat is still saving it as ${given.name}`); continue; }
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

/** The same at the end, tried for up to five minutes, whatever came before. Gives whether nothing is left. */
async function clearAtTheEnd() {
  let left = [];
  const enough = Math.min(Date.now() + PATIENCE, whole - 2 * pause);
  const unsure = replacing === "asked";
  // A sandbox whose create had no answer may show up a little later.
  const settled = unanswered ? Date.now() + 12 * pause : 0;
  const inTime = () => { if (Date.now() > enough) throw new Error("boat took too long"); };
  for (;;) {
    try { left = await clear(inTime, given.keepBuilder || unsure ? builder : undefined); } catch (error) { left = [error.message]; }
    if ((!left.length && Date.now() >= settled) || Date.now() > enough) break;
    await new Promise((resolve) => setTimeout(resolve, pause));
  }
  if (unsure) left.push(`${builder}: boat may still be saving it as ${given.name}`);
  if (left.length) console.error(`Left at boat, for the next build to clear: ${left.join("; ")}`);
  return !left.length;
}

const begun = Date.now();
const given = options(process.argv.slice(2));
// All of it ends by `whole`. What's kept for the end of it: up to five minutes for a last save, five for clearing up.
const whole = begun + given.minutes * 60_000;
const end = whole - Math.min(2 * PATIENCE, given.minutes * 30_000);
const base = new URL(process.env.BOAT_API_BASE || "https://boat.dev/api/v1");
// The build key goes only to boat (or a stand-in on this machine).
if (!((base.protocol === "https:" && base.hostname === "boat.dev") || (base.protocol === "http:" && base.hostname === "127.0.0.1"))) fail("BOAT_API_BASE must be https://boat.dev/…");
const found = given.clear ? undefined : release(await readFeed(given.feed), pinnedKeys(base), TARGET[given.arch]);
if (found && given.release && found.version !== given.release) fail(`the release feed is ${found.version}'s, not ${given.release}'s`);
let script = "";
try { if (found) script = setupScript(found, given); } catch (error) { fail(error.message); }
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
const made = new Set();
let builder, problem, unanswered = false;
let replacing; // The last save, as <name>: "asked", then "ready" or "failed" once boat says so.
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => stopping.abort());
// (A closed Terminal takes the output with it, not the clearing up.)
for (const stream of [process.stdout, process.stderr]) stream.on("error", () => {});

if (given.clear) {
  let left = [];
  try { left = await clear(goesOn); } catch (error) { left = [error.message]; }
  if (left.length) { console.error(`Left at boat: ${left.join("; ")}`); process.exit(4); }
  process.exit(0);
}
console.log(`Kuvo ${found.version}, pack ${found.pack.name} (sha256 ${found.pack.sha256.slice(0, 12)}…)`);
try {
  for (const left of await clear(goesOn)) console.error(`Couldn't clear what an earlier build left: ${left}`);
} catch (error) { fail(error.message); }
try {
  console.log("Setting up a builder…");
  await sandbox("the setup script", { name: `${given.name}-build-${Date.now().toString(36)}`, setupScript: script });
  console.log(`Saving its disk as ${next}…`);
  await boat("POST", `${sandboxAt(builder)}/stop`, {});
  await until(async () => (await running(builder, "saving it")).state === "archived" ? true : undefined);
  await save(next);
  console.log("Starting a sandbox from it and installing Kuvo there…");
  await sandbox("the check", { name: `${given.name}-check-${Date.now().toString(36)}`, from: next, setupScript: checkScript(found) }, CHECK_STEPS);
  console.log(`Saving it as ${given.name}…`);
  await save(given.name);
} catch (error) { problem = error.message; }
await settle();
console.log("Clearing up at boat…");
let ending = await clearAtTheEnd() ? 0 : 4;
if (replacing) {
  const image = await imageNow();
  if (image?.status === "ready" && image.sourceSandboxId === builder) {
    if (problem) console.log(`(${problem}, but boat had the image by then.)`);
    problem = undefined;
  } else {
    // Another ready image is the one from before. After a save that failed, boat may show that instead of it.
    const before = replacing !== "asked" && (image?.status === "ready" || (replacing === "failed" && image?.status === "failed"));
    problem ??= `boat had saved ${given.name}, but it's no longer this build's image`;
    ending += before ? 1 : 2;
  }
} else if (problem) ending += 1;
if (problem) {
  console.error(`build.mjs: ${problem}`);
  process.exit(ending);
}
console.log(`The image ${given.name} is ready with Kuvo ${found.version} (BOAT_TEMPLATE=${given.name} for the account service).`);
console.log(`(sha256 of the release feed it holds: ${createHash("sha256").update(found.envelope).digest("hex")})`);
process.exit(ending); // (Whatever is still open doesn't hold it.)
