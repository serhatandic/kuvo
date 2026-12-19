// INTERIM, test-time only: rentals without a saved template (BOAT_SETUP_*). boat won't save a
// template during its plan's trial, so each rental runs the template's setup script itself and
// downloads the published Linux pack. The saved template stays the production path, and these
// tests also hold that it's untouched whenever BOAT_TEMPLATE is set.
import assert from "node:assert/strict";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import { after, before, beforeEach, describe, it } from "node:test";
import { BoatClient, BoatProvider, parseBoat } from "../src/boat.ts";
import { checkRentalAgents } from "./rental-agents.ts";
import { FakeBoat } from "./fake-boat.ts";

const NAME = "box-0.8.0-beta.66-x86_64-unknown-linux-musl.tar.gz";
const PUBLISHED = `https://sandbox-broker.kuvo.run/v1/rental-pack/${NAME}`;
const PACK = Buffer.from("not a real pack, but its bytes are what's checked");
const SHA256 = createHash("sha256").update(PACK).digest("hex");

/** A signed release as scripts/sign-box.mjs makes one; its Linux pack named where the feed has it. */
function release(pack = { sha256: SHA256, size: PACK.length, url: `https://feed.example.test:8443/${NAME}` }) {
  const signer = generateKeyPairSync("ed25519");
  const other = (target: string) => ({ url: `https://feed.example.test:8443/box-0.8.0-beta.66-${target}.tar.gz`, sha256: "a".repeat(64), size: 1234 });
  const manifest = Buffer.from(JSON.stringify({ kuvo: "box/1", launch: "rust", version: "0.8.0-beta.66", spreads: true,
    packs: { "x86_64-unknown-linux-musl": pack, "aarch64-unknown-linux-musl": other("aarch64-unknown-linux-musl"), "aarch64-apple-darwin": other("aarch64-apple-darwin") } }));
  const key = signer.publicKey.export({ format: "der", type: "spki" }).subarray(-32);
  const envelope = JSON.stringify({ manifest: manifest.toString("base64"),
    signature: sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), manifest]), signer.privateKey).toString("base64"), key: key.toString("base64") });
  return { envelope, base64: Buffer.from(envelope).toString("base64") };
}

describe("rentals without a template (interim)", () => {
  const boat = new FakeBoat();
  let signed = release();
  const env = (extra: Record<string, string | undefined> = {}) => ({
    BOAT_API_BASE: boat.base, BOAT_API_KEY: boat.key, BOAT_SETUP_PACK_URL: PUBLISHED, BOAT_SETUP_PACK_SHA256: SHA256,
    BOAT_SETUP_PACK_SIZE: String(PACK.length), BOAT_SETUP_RELEASE: signed.base64, ...extra,
  });
  before(() => boat.start());
  after(() => boat.stop());
  beforeEach(() => { boat.machines.clear(); boat.calls.length = 0; boat.expectNetwork = { mode: "open", inbound: "boat-only" }; signed = release(); });

  it("a create from boat's default image sends the setup script, and the claim still only in the file", async () => {
    const { config, problem } = parseBoat(env());
    assert.equal(problem, null);
    assert.ok(config && "setupScript" in config.start);
    await new BoatClient(config).create("sbx_setup", "small", 7200, "claim-setup", "https://sandbox-broker.kuvo.run/", "sbx_setup.1");
    const create = boat.calls.find((c) => c.method === "POST" && c.path === "/sandboxes")!;
    assert.equal(create.body.from, undefined, "boat's default image");
    assert.equal(create.body.setupScript, (config.start as { setupScript: string }).setupScript);
    assert.deepEqual(create.body.files.map((f: { path: string }) => f.path), ["/tmp/kuvo-rental.env"]);
    assert.equal(create.body.noEnv, true);
    const script: string = create.body.setupScript;
    checkRentalAgents(script);
    assert.ok(Buffer.byteLength(script) <= 64 * 1024, "within boat's 64 KB");
    assert.equal(/claim-setup|sbx_setup|KUVO_RENTAL_CLAIM=/.test(script), false, "the script holds nothing of one rental: a retry's body is the same");
    // The signed release goes beside the pack, as the box's installer needs it, exactly as given.
    const boxes = /base64 -d <<'BOXES'\n([\s\S]*?)\nBOXES/.exec(script)![1]!.replace(/\n/g, "");
    assert.equal(Buffer.from(boxes, "base64").toString(), signed.envelope);
  });

  it("the script downloads the published pack as Kuvo, and checks its SHA-256 and size before installing it, then starts Kuvo", () => {
    const script = (parseBoat(env()).config!.start as { setupScript: string }).setupScript;
    assert.match(script, /^# Kuvo on a rented computer with no template, 0\.8\.0-beta\.66: INTERIM, test-time only/m);
    const at = (text: string) => { const i = script.indexOf(text); assert.notEqual(i, -1, text); return i; };
    const download = at(`sudo -u kuvo curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -A 'Kuvo' -o "$M/${NAME}" '${PUBLISHED}'`);
    const digest = at(`echo '${SHA256}  '"$M/${NAME}" | sha256sum -c -`);
    const size = at(`[ "$(stat -c %s "$M/${NAME}")" = "${PACK.length}" ]`);
    const unpack = at(`tar -xzOf "$M/${NAME}" ./bin/kuvo-box`);
    const start = at("sudo systemctl start --no-block kuvo-rental.service");
    assert.ok(download < digest && digest < unpack && size < unpack, "checked before anything from it is installed");
    assert.match(script, /^set -euo pipefail$/m, "a failed check stops the script");
    // The template's own pieces, the same as a template build installs.
    for (const name of ["prepare", "run", "firewall.nft", "kuvo-firewall.service"]) {
      assert.ok(script.includes(readFileSync(new URL(`../boat-template/${name}`, import.meta.url), "utf8").trimEnd()), name);
    }
    assert.match(script, /useradd --create-home --shell \/bin\/bash --user-group kuvo/);
    assert.match(script, /^Environment=KUVO_RENTAL_CGROUP_CONFINED=1$/m);
    assert.ok(at("sudo systemctl start kuvo-firewall.service") < start, "the outbound rules are on before Kuvo starts");
    assert.ok(at("apt-get install") < download);
    for (const line of script.split("\n").filter((l) => /apt-get (update|install)/.test(l))) assert.match(line, / -o DPkg::Lock::Timeout=600 -o Acquire::Retries=3( |$)/);
    // The rental's settings boat wrote stay for Kuvo's service to keep; a template build removes them.
    assert.equal(script.includes("rm -f /tmp/kuvo-rental.env"), false);
  });

  it("a machine whose setup script failed reads as such, while one still running or done doesn't", async () => {
    const provider = new BoatProvider(new BoatClient(parseBoat(env()).config!));
    const made = await provider.provision({ rentalId: "sbx_fails", plan: "starter", ttlSeconds: 7200, claim: "claim-fails", brokerUrl: "https://sandbox-broker.kuvo.run/", idempotencyKey: "sbx_fails.1" });
    const machine = boat.machines.get(made.id)!;
    machine.state = "ready";
    assert.deepEqual(await provider.inspect(made.id), { id: made.id, state: "running" }, "running its setup");
    machine.setupStatus = "done";
    assert.deepEqual(await provider.inspect(made.id), { id: made.id, state: "running" });
    machine.setupStatus = "failed"; machine.setupError = "exit 100: Could not get lock /var/lib/dpkg/lock-frontend";
    assert.deepEqual(await provider.inspect(made.id), { id: made.id, state: "running", setupFailed: true });
  });

  it("with BOAT_TEMPLATE set, the template is used as before, whatever the setup settings say", async () => {
    const { config, problem } = parseBoat(env({ BOAT_TEMPLATE: "kuvo-rental" }));
    assert.equal(problem, null);
    assert.deepEqual(config!.start, { from: "kuvo-rental" });
    await new BoatClient(config!).create("sbx_tpl", "small", 7200, "claim-tpl", "https://sandbox-broker.kuvo.run/", "sbx_tpl.1");
    const create = boat.calls.find((c) => c.method === "POST" && c.path === "/sandboxes")!;
    assert.equal(create.body.from, "kuvo-rental");
    assert.equal(create.body.setupScript, undefined);
    // And with no setup settings at all, a missing template is still the one thing said.
    assert.match(parseBoat({ BOAT_API_BASE: boat.base, BOAT_API_KEY: boat.key }).problem ?? "", /BOAT_TEMPLATE must be/);
  });

  it("setup settings that don't agree with each other or the release turn boat off, saying why", () => {
    const problem = (extra: Record<string, string | undefined>) => {
      const parsed = parseBoat(env(extra));
      assert.equal(parsed.config, null);
      return parsed.problem ?? "";
    };
    assert.match(problem({ BOAT_SETUP_PACK_SIZE: undefined }), /BOAT_SETUP_PACK_SIZE must be set too/);
    assert.match(problem({ BOAT_SETUP_RELEASE: undefined }), /BOAT_SETUP_RELEASE must be set too/);
    assert.match(problem({ BOAT_SETUP_PACK_URL: `http://sandbox-broker.kuvo.run/v1/rental-pack/${NAME}` }), /BOAT_SETUP_PACK_URL/);
    assert.match(problem({ BOAT_SETUP_PACK_URL: `https://sandbox-broker.kuvo.run/v1/rental-pack/it's.tar.gz` }), /BOAT_SETUP_PACK_URL/);
    assert.match(problem({ BOAT_SETUP_PACK_SHA256: "b".repeat(64) }), /isn't the one BOAT_SETUP_PACK_URL/);
    assert.match(problem({ BOAT_SETUP_PACK_SIZE: String(PACK.length + 1) }), /isn't the one/);
    assert.match(problem({ BOAT_SETUP_PACK_URL: "https://sandbox-broker.kuvo.run/v1/rental-pack/box-0.8.0-beta.65-x86_64-unknown-linux-musl.tar.gz" }), /isn't the one/);
    assert.match(problem({ BOAT_SETUP_PACK_SIZE: "36,463,706" }), /BOAT_SETUP_PACK_SIZE must be/);
    assert.match(problem({ BOAT_SETUP_RELEASE: Buffer.from("{}").toString("base64") }), /BOAT_SETUP_RELEASE must be a signed release/);
    signed = release({ sha256: SHA256, size: PACK.length, url: `https://feed.example.test/it's ${NAME}` });
    assert.match(problem({}), /BOAT_SETUP_RELEASE must be a signed release/, "nothing unplain from the release reaches the script");
  });
});
