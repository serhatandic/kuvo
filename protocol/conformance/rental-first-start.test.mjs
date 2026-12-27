// A rented computer from its first start on, as its image runs it: the image's own `run` script with the
// built box, a real main computer and a signed release. Only systemd, the paid service and the broker are
// stand-ins.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, launch, readJSON, scratch, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { stopFixtureHolders } from "./claude.mjs";
import { encode, envelope, keypair, linuxInstallMedia, target } from "./install-media.mjs";
import { releases } from "./installed-app.mjs";
import { rentedSandbox } from "./rented-sandbox.mjs";

test("a rented computer installs from its image, joins, keeps running, updates and wakes", { timeout: 420000 }, async t => {
  if (process.platform !== "linux") return t.skip("A rented computer runs Linux.");
  const sandbox = await rentedSandbox(t);
  const { computer, relay } = await bench(t);
  const studio = await computer("Studio", undefined, () => ({ ...sandbox.mainEnv, KUVO_TEST_INVITATIONS: "0" }));
  const main = studio.connect(await studio.start().ready());
  await sandbox.rent(main);

  // The image: the release's signed record and pack, and its installer, in the folder `run` reads.
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }));
  const key = keypair(), feed = await releases(t);
  const { media, version } = await linuxInstallMedia(t, boxBinary(), path.join(root, "image"), key);
  const guest = isolatedEnv(path.join(root, "guest"));
  const home = path.join(guest.HOME, ".kuvo-code");
  const settings = path.join(root, "rental.env");
  write(settings, Object.entries(sandbox.guestEnv).map(([name, value]) => `${name}=${value}\n`).join(""), { mode: 0o600 });
  const source = fs.readFileSync(new URL("../../account/boat-template/run", import.meta.url), "utf8");
  const service = path.join(root, "run");
  for (const at of ["/opt/kuvo-rental/media", "/var/lib/kuvo-rental/rental.env"]) assert.ok(source.includes(at), at);
  write(service, source.replace("/opt/kuvo-rental/media", media).replace("/var/lib/kuvo-rental/rental.env", settings));
  const env = { ...guest, KUVO_HOME: home, KUVO_SANDBOX: "off", KUVO_TEST_INVITATIONS: "0", KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url,
    KUVO_TEST_RELEASE_FEED: `${feed.url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key };
  const run = verb => launch("/bin/sh", [service, verb], env, guest.HOME);

  // The computer goes off, as a stopped sandbox does: everything with this throwaway home as its own ends at once.
  const off = async () => {
    const own = () => fs.readdirSync("/proc").filter(pid => {
      try { return /^\d+$/.test(pid) && fs.readFileSync(`/proc/${pid}/environ`, "utf8").split("\0").includes(`HOME=${guest.HOME}`); } catch { return false; }
    });
    await until(() => {
      const left = own();
      for (const pid of left) try { process.kill(Number(pid), "SIGKILL"); } catch {}
      return left.length === 0;
    }, "the rented computer should be off", 20000, 100);
  };
  let keeper;
  const log = () => [keeper?.log(), ...["keeper.log", "keeper-updates.log"].map(name => {
    const file = path.join(home, "run", name);
    return fs.existsSync(file) ? fs.readFileSync(file, "utf8").slice(-4000) : "";
  })].join("\n");
  // What systemd does at every boot: `run install` to its end, then `run keep`.
  const boot = async () => {
    const install = run("install");
    const ended = await install.exited;
    assert.equal(ended.code, 0, install.log());
    keeper = run("keep");
  };
  const on = wanted => until(async () => {
    try {
      const ask = studio.connect(readJSON(path.join(home, "run/serve.json")));
      const said = await ask("GET", "kuvo/update");
      return said.status === 200 && said.json.version === wanted && !fs.existsSync(path.join(home, "run/previous")) && ask;
    } catch { return false; }
  }, () => `the rented computer should run ${wanted}\n${log()}`, 120000, 200);
  const inSetup = async () => (await main("GET", "kuvo/setup")).json.computers.some(row => row.key === sandbox.rental.key);
  const reached = () => until(async () => (await main("GET", "kuvo/computers")).json.computers.find(row => row.key === sandbox.rental.key)?.reach === "connected",
    () => `the main computer should reach the rented one\n${log()}`, 60000, 200);

  try {
    // Its first start: installed from the image, joined, and running.
    await boot();
    assert.ok(await inSetup(), "it joined the setup that rented it");
    assert.equal(sandbox.rental.claims, 1);
    assert.equal(fs.existsSync(path.join(home, "run/rental-boot-key")), false);
    const first = await on(version);
    assert.equal((await first("GET", "kuvo/setup")).json.setup, sandbox.rental.setup);
    await reached();

    // A newer release: the joined rental takes it by itself, and is still the same computer.
    const publish = async newer => {
      const next = await linuxInstallMedia(t, boxBinary(), path.join(root, newer), key, "", undefined, newer);
      const pack = { ...next.pack, url: `${feed.url}/box-${newer}.tar.gz` };
      feed.files.set(`/box-${newer}.tar.gz`, next.bytes);
      feed.files.set("/boxes.json", encode(envelope({ kuvo: "box/1", version: newer, engine: "2.2.6", launch: "rust", spreads: true,
        switchAt: new Date(0).toISOString(), pack, packs: { [target]: pack } }, key)));
    };
    const newer = "0.8.1";
    await publish(newer);
    write(path.join(home, "run/keeper-check-now"), "");
    const updated = await on(newer);
    assert.equal((await updated("GET", "kuvo/setup")).json.you.key, sandbox.rental.key);
    await reached();

    // Another release arrives while the rental is asleep. Boot alone must
    // find it, without a manual check or another claim.
    await off();
    const sleeping = feed.asked.length;
    await publish("0.8.2");
    assert.equal(feed.asked.length, sleeping);
    await boot();
    const woken = await on("0.8.2");
    assert.ok(feed.asked.length > sleeping);
    assert.equal((await woken("GET", "kuvo/setup")).json.you.key, sandbox.rental.key);
    await reached();
    assert.equal(sandbox.rental.claims, 1, "the claim is used once");
  } finally {
    await off();
    await stopFixtureHolders(home);
  }
});
