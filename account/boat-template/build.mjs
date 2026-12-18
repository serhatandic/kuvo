#!/usr/bin/env node
// Builds the boat.dev template every rented computer starts from (BOAT_TEMPLATE), once per
// release you want new rentals to start on (running ones update themselves).
//
//   BOAT_BUILD_KEY=boat_… node account/boat-template/build.mjs [--name kuvo-rental] [--feed …] [--print-script]
//
// 1. Reads the release feed and checks its signature against the update keys pinned in the box
//    (box/crates/kuvo_keeper/src/manifest.rs), then picks the Linux pack. By default the feed is
//    Kuvo's public one; --feed names another: an https address, a file, or a server on this
//    machine's loopback (like http://127.0.0.1:8790/boxes.json, scripts/private-feed.sh's). A
//    loopback feed's pack (a file's with --upload) is read from beside it, checked against the
//    signed SHA-256 and size here, and handed to the builder through boat's file API (then the key
//    needs file.write too): for a feed the builder can't reach.
// 2. Makes a builder sandbox on boat (no account secrets) whose one-time setup script, running as
//    boat's `user`, installs the baseline packages (BASELINE_PACKAGES), makes `kuvo` (the user
//    Kuvo and its agents run as: no sudo, and boat's `user` home closed to it), downloads that
//    pack (or waits for it to be sent), checks its SHA-256 and size, and installs the outbound
//    rules (firewall.nft, kuvo-firewall.service) and Kuvo's service (kuvo-rental.service, prepare, run) without
//    starting it. No Kuvo home, identity, sign-in, key or user data is made: a rental's own comes
//    at its first start, from its claim.
// 3. Stops the builder, saves its disk as the template, and deletes the builder.
//
// The key is only for this build: make a short-lived one (`boat api-key create kuvo-template
// --ttl 1d`) with sandbox create, read, stop and delete and snapshot read and write (and
// file.write for a pack from this machine), never the account service's BOAT_API_KEY. It is
// sent only to BOAT_API_BASE and never printed.
// --print-script checks the feed and prints the setup script, calling nothing on boat.
import { createPublicKey, verify, createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

const FEED = "https://github.com/serhatandic/kuvo/releases/latest/download/boxes.json";

// ── Baseline packages, as the owner decided them. ─────────────────────────────────────────────
// `kuvo` has no sudo, so it can't apt install: whatever building needs must be in the template.
// Rust (rustup), Node and Bun install into kuvo's own home without root; these are what they and
// ordinary builds need underneath. No coding agent is preinstalled. nftables isn't optional: the
// outbound rules need it.
const BASELINE_PACKAGES = [
  "ca-certificates", "curl", "git", "unzip", "xz-utils", // fetching, Git, Node's .tar.xz releases
  "build-essential", "pkg-config", "libssl-dev",          // compilers and linker for Rust and native modules
  "python3", "python3-venv", "python3-pip",               // Python projects
  "cmake", "clang", "lld",                                // native builds
  "jq", "ripgrep", "zip", "sqlite3", "libsqlite3-dev",    // everyday tools agents reach for
  "openssh-client", "tmux", "less", "file", "procps",
  // What Kuvo's own Linux app needs to compile.
  "libxkbcommon-dev", "libxkbcommon-x11-dev", "libwayland-dev", "libvulkan-dev", "libfontconfig-dev",
  "libfreetype-dev", "libasound2-dev", "libx11-xcb-dev", "libxcb1-dev", "libzstd-dev",
];
const REQUIRED_PACKAGES = ["nftables"];
// ─────────────────────────────────────────────────────────────────────────────────────────
const TARGET = { x86_64: "x86_64-unknown-linux-musl", aarch64: "aarch64-unknown-linux-musl" };
const here = (name) => new URL(name, import.meta.url);

function options(argv) {
  const given = { name: "kuvo-rental", arch: "x86_64", feed: process.env.KUVO_RELEASE_FEED || FEED, printScript: false, keepBuilder: false, unconfined: false, upload: false };
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i];
    const value = () => { const next = argv[++i]; if (next === undefined) fail(`${flag} needs a value`); return next; };
    if (flag === "--name") given.name = value();
    else if (flag === "--arch") given.arch = value();
    else if (flag === "--feed") given.feed = value();
    else if (flag === "--print-script") given.printScript = true;
    else if (flag === "--upload") given.upload = true;
    else if (flag === "--keep-builder") given.keepBuilder = true;
    else if (flag === "--unconfined") given.unconfined = true;
    else fail(`unknown option ${flag}`);
  }
  if (!/^[a-z0-9][a-z0-9-]{0,62}$/.test(given.name) || ["latest", "tree", "pull", "rm", "save", "current", "self", "new"].includes(given.name)) fail("--name: a-z, 0-9 and -, at most 63");
  if (!TARGET[given.arch]) fail("--arch: x86_64 or aarch64");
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

/**
 * Where the feed is: on the web, in a file, or on a server on this machine's loopback. The pack of
 * a feed on loopback (and of a file with --upload) is read from beside its boxes.json and handed
 * to the builder through boat's API; otherwise the builder downloads it from its https address.
 */
function feedSource(feed) {
  if (/^https:\/\//.test(feed)) return { kind: "web", url: new URL(feed) };
  if (/^http:\/\//.test(feed)) {
    const url = new URL(feed);
    if (!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname)) fail("--feed: https, a server on this machine (http://127.0.0.1:…), or a file");
    return { kind: "loopback", url };
  }
  return { kind: "file", path: resolve(feed) };
}

async function download(url, limit, what) {
  // GitHub's latest/download redirects; what's trusted is the signature and SHA-256, not the address.
  const response = await fetch(url, { signal: AbortSignal.timeout(300_000) }).catch((error) => fail(`${what} couldn't be read (${error.cause?.code ?? error.message})`));
  if (!response.ok) fail(`${what} answered ${response.status}`);
  const bytes = Buffer.from(await response.arrayBuffer());
  if (bytes.length > limit) fail(`${what} is larger than expected`);
  return bytes;
}

async function readFeed(source) {
  if (source.kind === "file") { try { return readFileSync(source.path); } catch { fail(`couldn't read ${source.path}`); } }
  return download(source.url, 1024 * 1024, "the release feed");
}

/** The pack beside a feed on this machine, checked against the signed manifest before anything uses it. */
async function localPack(source, pack) {
  const bytes = source.kind === "file"
    ? (() => { try { return readFileSync(join(dirname(source.path), pack.name)); } catch { fail(`no ${pack.name} beside the feed`); } })()
    : await download(new URL(pack.name, source.url), pack.size, `the pack beside the feed (${pack.name})`);
  if (bytes.length !== pack.size) fail(`the pack ${pack.name} is ${bytes.length} bytes, not the ${pack.size} the release names`);
  if (createHash("sha256").update(bytes).digest("hex") !== pack.sha256) fail(`the pack ${pack.name} doesn't match the release's SHA-256`);
  return bytes;
}

/**
 * The signed manifest's Linux pack, after checking the signature: {version, pack: {url, sha256,
 * size, name}}. Read as the box reads it (kuvo_keeper's manifest.rs): a Rust release's pack for a
 * target is `packs[target]`; `pack` is the compatibility pack older computers step through.
 */
function release(bytes, keys, target, downloaded) {
  let signed;
  try { signed = JSON.parse(bytes.toString("utf8")); } catch { fail("the release feed isn't JSON"); }
  const key = Buffer.from(String(signed.key ?? ""), "base64");
  if (!keys.some((pinned) => pinned.equals(key))) fail("the release feed isn't signed with a pinned update key");
  const manifest = Buffer.from(String(signed.manifest ?? ""), "base64");
  const publicKey = createPublicKey({ key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), key]), format: "der", type: "spki" });
  if (!verify(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), manifest]), publicKey, Buffer.from(String(signed.signature ?? ""), "base64"))) fail("the release feed's signature doesn't check out");
  const body = JSON.parse(manifest.toString("utf8"));
  if (body.kuvo !== "box/1" || body.launch !== "rust" || typeof body.version !== "string" || !/^[0-9A-Za-z.+-]{1,64}$/.test(body.version)) fail("the release feed isn't a Rust box release");
  const pack = body.packs?.[target];
  // Everything that goes into the shell script is plain: no quotes, spaces or $ can come from the feed.
  if (!pack || typeof pack.url !== "string" || !URL.canParse(pack.url) || !/^[a-f0-9]{64}$/.test(pack.sha256) || !Number.isSafeInteger(pack.size) || pack.size <= 0 || pack.size > 1_000_000_000) fail(`the release has no ${target} pack`);
  // Downloaded on the builder: an https address of plain characters (a port is fine).
  if (downloaded && !/^https:\/\/[A-Za-z0-9.-]+(:[0-9]{1,5})?\/[A-Za-z0-9.\/_~%+-]+$/.test(pack.url)) fail(`the ${target} pack's address isn't a plain https one`);
  const name = new URL(pack.url).pathname.split("/").pop();
  // The installer finds the pack in its folder by this name.
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]*\.tar\.gz$/.test(name)) fail("the pack's name is unexpected");
  return { version: body.version, pack: { url: pack.url, sha256: pack.sha256, size: pack.size, name }, envelope: bytes };
}

// A pack from this machine goes to the builder in parts through boat's file write (at most 5 MiB
// each after decoding), then a last file saying they're all there.
const UPLOAD = "/tmp/kuvo-template-pack";
const PART_BYTES = 4 * 1024 * 1024;
const partNames = (size) => Array.from({ length: Math.ceil(size / PART_BYTES) }, (_, i) => `${UPLOAD}.${String(i).padStart(3, "0")}`);

/** How the builder gets the pack: downloads it itself, or waits for this machine's upload. */
function packFetch(pack, uploaded) {
  if (!uploaded) return `sudo -u kuvo curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -o "$M/${pack.name}" '${pack.url}'`;
  return `# The pack comes from the machine running the build, through boat's API, in parts; the last
# file says they're all there. Its SHA-256 and size are checked here again below.
waited=0
until [ -s ${UPLOAD}.complete ]; do
	[ "$waited" -lt 1200 ] || { echo "the pack never arrived" >&2; exit 1; }
	sleep 5
	waited=$((waited + 5))
done
sudo cat ${partNames(pack.size).join(" ")} | sudo -u kuvo tee "$M/${pack.name}" > /dev/null
sudo rm -f ${UPLOAD}.*`;
}

/** The builder's one-time setup script. Everything it writes is fixed here; nothing is evaluated. */
function setupScript({ version, pack, envelope }, arch, unconfined, uploaded) {
  const file = (name) => readFileSync(here(name), "utf8");
  // Without it the box can't tell its own work from anything else and never sleeps; with it, it
  // counts every process in this service's cgroup (Docker containers run outside it: README).
  const unit = file("kuvo-rental.service").replace("#CONFINED#", unconfined ? "# KUVO_RENTAL_CGROUP_CONFINED is off (--unconfined): it never idle-stops." : "Environment=KUVO_RENTAL_CGROUP_CONFINED=1");
  const installed = [["kuvo-rental.service", unit], ["prepare", file("prepare")], ["run", file("run")],
    ["firewall.nft", file("firewall.nft")], ["kuvo-firewall.service", file("kuvo-firewall.service")]];
  for (const [name, text] of installed) {
    if (/^(BOXES|PREPARE|RUN|UNIT|FIREWALL|FIREWALL_UNIT)$/m.test(text)) fail(`${name} holds a heredoc delimiter`);
  }
  const packages = [...REQUIRED_PACKAGES, ...BASELINE_PACKAGES];
  if (packages.some((name) => !/^[a-z0-9][a-z0-9.+-]{0,62}$/.test(name))) fail("a package name isn't plain");
  return `#!/bin/bash
# Kuvo's rental template, ${version}: made by account/boat-template/build.mjs. Runs once as boat's
# \`user\` (sudo needs no password). Installs only the verified release and the service.
set -euo pipefail
cd /
. /etc/os-release
echo "template base: \${PRETTY_NAME:-unknown} $(uname -m)"
[ "$(uname -m)" = "${arch}" ] || { echo "this machine isn't ${arch}" >&2; exit 1; }
sudo DEBIAN_FRONTEND=noninteractive apt-get update -q
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends ${packages.join(" ")}
# Kuvo and its agents run as \`kuvo\`: no sudo, in no admin group, and boat's \`user\` home (with
# boat's key) closed to it.
id kuvo > /dev/null 2>&1 || sudo useradd --create-home --shell /bin/bash --user-group kuvo
for group in sudo admin wheel adm; do sudo gpasswd -d kuvo "$group" > /dev/null 2>&1 || true; done
sudo rm -f /etc/sudoers.d/kuvo
sudo chmod 0700 /home/user
sudo chmod 0750 /home/kuvo
if sudo -l -U kuvo 2>/dev/null | grep -q '(ALL'; then echo "kuvo may use sudo" >&2; exit 1; fi
M=/opt/kuvo-rental/media
sudo install -d -m 0755 /opt/kuvo-rental
sudo install -d -m 0755 -o kuvo -g kuvo "$M"
sudo -u kuvo tee "$M/boxes.json" > /dev/null < <(base64 -d <<'BOXES'
${envelope.toString("base64").replace(/(.{76})/g, "$1\n")}
BOXES
)
${packFetch(pack, uploaded)}
echo '${pack.sha256}  '"$M/${pack.name}" | sha256sum -c -
[ "$(stat -c %s "$M/${pack.name}")" = "${pack.size}" ]
tar -xzOf "$M/${pack.name}" ./bin/kuvo-box | sudo -u kuvo tee "$M/kuvo-install-bin" > /dev/null
sudo chmod 0700 "$M/kuvo-install-bin"
sudo tee /opt/kuvo-rental/prepare > /dev/null <<'PREPARE'
${file("prepare").trimEnd()}
PREPARE
sudo tee /opt/kuvo-rental/run > /dev/null <<'RUN'
${file("run").trimEnd()}
RUN
sudo tee /opt/kuvo-rental/firewall.nft > /dev/null <<'FIREWALL'
${file("firewall.nft").trimEnd()}
FIREWALL
sudo chmod 0755 /opt/kuvo-rental/prepare /opt/kuvo-rental/run
sudo chmod 0644 /opt/kuvo-rental/firewall.nft
sudo nft -c -f /opt/kuvo-rental/firewall.nft
sudo tee /etc/systemd/system/kuvo-firewall.service > /dev/null <<'FIREWALL_UNIT'
${file("kuvo-firewall.service").trimEnd()}
FIREWALL_UNIT
sudo tee /etc/systemd/system/kuvo-rental.service > /dev/null <<'UNIT'
${unit.trimEnd()}
UNIT
sudo systemctl daemon-reload
sudo systemctl enable kuvo-firewall.service kuvo-rental.service
# The rules apply now too, and the builder proves they load.
sudo systemctl start kuvo-firewall.service
# systemd supervises Kuvo here. Cron's @reboot and rescue jobs could start a second keeper outside
# the service (without its settings or cgroup), so cron is off on rented computers.
if systemctl list-unit-files cron.service > /dev/null 2>&1; then sudo systemctl disable --now cron.service || true; sudo systemctl mask cron.service; fi
# Nothing of a computer's own is in the template.
test ! -e /home/kuvo/.kuvo-code
test ! -e /home/user/.kuvo-code
test ! -e /var/lib/kuvo-rental
sudo rm -f /tmp/kuvo-rental.env
echo "kuvo rental template ready: ${version}"
`;
}

async function boat(base, key, method, path, body, headers = {}, timeout = 30_000) {
  const response = await fetch(`${base.toString().replace(/\/$/, "")}${path}`, {
    method, redirect: "error", signal: AbortSignal.timeout(timeout),
    headers: { authorization: `Bearer ${key}`, accept: "application/json", ...(body === undefined ? {} : { "content-type": "application/json" }), ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const value = await response.json().catch(() => null);
  if (!response.ok || value?.ok !== true) fail(`boat ${method} ${path.split("?")[0]} answered ${response.status} ${value?.code ?? value?.error?.code ?? ""}`.trim());
  return value;
}

async function until(what, minutes, check) {
  const end = Date.now() + minutes * 60_000;
  const pause = Number(process.env.KUVO_TEST_TEMPLATE_POLL_MS || 5000);
  for (;;) {
    const done = await check();
    if (done !== undefined) return done;
    if (Date.now() > end) fail(`gave up waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, pause));
  }
}

const given = options(process.argv.slice(2));
const base = new URL(process.env.BOAT_API_BASE || "https://boat.dev/api/v1");
// The build key goes only to boat (or a stand-in on this machine).
if (!((base.protocol === "https:" && base.hostname === "boat.dev") || (base.protocol === "http:" && base.hostname === "127.0.0.1"))) fail("BOAT_API_BASE must be https://boat.dev/…");
const source = feedSource(given.feed);
if (given.upload && source.kind === "web") fail("--upload is for a feed on this machine");
const uploaded = source.kind === "loopback" || given.upload;
const found = release(await readFeed(source), pinnedKeys(base), TARGET[given.arch], !uploaded);
// A pack from this machine is checked here, before boat sees anything.
const packBytes = uploaded ? await localPack(source, found.pack) : null;
const script = setupScript(found, given.arch, given.unconfined, uploaded);
if (Buffer.byteLength(script) > 64 * 1024) fail("the setup script is over boat's 64 KB");
if (given.printScript) {
  process.stdout.write(script);
  process.exit(0);
}
const key = process.env.BOAT_BUILD_KEY ?? "";
if (!/^\S{16,512}$/.test(key)) fail("set BOAT_BUILD_KEY to a short-lived boat key for this build");

console.log(`Release ${found.version}, pack ${found.pack.name} (sha256 ${found.pack.sha256.slice(0, 12)}…)`);
const builderName = `${given.name}-build-${Date.now().toString(36)}`;
const made = await boat(base, key, "POST", "/sandboxes", {
  type: "small", ttlSeconds: 3600, noEnv: true, name: builderName, labels: { "kuvo-template-build": given.name }, setupScript: script,
});
const builder = made.sandbox.id;
console.log(`Builder ${builder}: running the setup script…`);
if (packBytes) {
  // The setup script waits for these after its packages; boat writes files once the builder is up.
  await until("the builder to start", 10, async () =>
    ["ready", "idle", "running"].includes((await boat(base, key, "GET", `/sandboxes/${encodeURIComponent(builder)}`)).sandbox.state) ? true : undefined);
  const parts = partNames(packBytes.length);
  for (const [i, path] of parts.entries()) {
    const content = packBytes.subarray(i * PART_BYTES, (i + 1) * PART_BYTES).toString("base64");
    await boat(base, key, "PUT", `/sandboxes/${encodeURIComponent(builder)}/files`, { path, content, encoding: "base64" }, {}, 300_000);
    console.log(`Uploaded part ${i + 1} of ${parts.length} of ${found.pack.name}`);
  }
  await boat(base, key, "PUT", `/sandboxes/${encodeURIComponent(builder)}/files`, { path: `${UPLOAD}.complete`, content: `${found.pack.sha256}\n`, encoding: "utf8" });
}
const setup = await until("the setup script", 20, async () => {
  const sandbox = (await boat(base, key, "GET", `/sandboxes/${encodeURIComponent(builder)}`)).sandbox;
  return sandbox.setupStatus === "done" || sandbox.setupStatus === "failed" ? sandbox : undefined;
});
if (setup.setupStatus !== "done") fail(`the setup script failed on ${builder} (${String(setup.setupError ?? "no detail").slice(0, 500)}); the builder is kept to look at`);
console.log("Stopping the builder to save its disk…");
await boat(base, key, "POST", `/sandboxes/${encodeURIComponent(builder)}/stop`, {});
await until("the builder to stop", 15, async () =>
  (await boat(base, key, "GET", `/sandboxes/${encodeURIComponent(builder)}`)).sandbox.state === "archived" ? true : undefined);
await boat(base, key, "POST", "/saved-snapshots", { sandboxId: builder, name: given.name });
const saved = await until("the template to save", 20, async () => {
  const snapshot = (await boat(base, key, "GET", `/saved-snapshots/${encodeURIComponent(given.name)}`)).snapshot;
  return snapshot.status === "ready" || snapshot.status === "failed" ? snapshot : undefined;
});
if (saved.status !== "ready") fail(`saving the template failed (${String(saved.error ?? "no detail").slice(0, 300)}); the builder ${builder} is kept`);
if (!given.keepBuilder) await boat(base, key, "DELETE", `/sandboxes/${encodeURIComponent(builder)}`, undefined, { "x-ascii-confirm-delete": builder });
console.log(`Template ${given.name} is ready with Kuvo ${found.version}. Set BOAT_TEMPLATE=${given.name} for the account service.`);
console.log(`(sha256 of the release feed it holds: ${createHash("sha256").update(found.envelope).digest("hex")})`);
