import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { it } from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("../scripts/kuvo-marketplace", import.meta.url));
const bundled = readFileSync(new URL("../../catalog/index.json", import.meta.url), "utf8");
const beta = JSON.stringify({ ...JSON.parse(bundled), signed: "2027-01-02T03:04:05Z" });
const valid = JSON.parse(beta);
const nextRevision = valid.revision + 1;
const bot = JSON.parse(readFileSync(new URL("../../box/test/fixtures/marketplace/agent.json", import.meta.url), "utf8"));
/** As scripts/marketplace-list.mjs writes it. (Whose signature it is, every Kuvo checks itself.) */
const signed = (list: string) => JSON.stringify({ list: Buffer.from(list).toString("base64"), signature: Buffer.alloc(64, 1).toString("base64"), key: Buffer.alloc(32, 2).toString("base64url") });
const cases = [
  { name: "the current catalog with no ready-made bots", contents: beta, expected: new RegExp(`^ok: format 1, apps 11, agents 0, skills 4, revision ${valid.revision},`), status: 0 },
  { name: "a later revision with a bot", contents: JSON.stringify({ ...valid, revision: nextRevision, agents: [bot] }), expected: new RegExp(`agents 1, skills 4, revision ${nextRevision},`), status: 0 },
  { name: "a list that doesn't say when it was signed", contents: bundled, expected: /"signed" must say when/, status: 1 },
  { name: "an empty catalog", contents: JSON.stringify({ ...valid, apps: [], agents: [], skills: [] }), expected: /no items/, status: 1 },
  { name: "missing skills", contents: JSON.stringify({ ...valid, skills: undefined }), expected: /"skills" must be a list/, status: 1 },
  { name: "duplicate ID", contents: JSON.stringify({ ...valid, apps: [{ id: "app" }, { id: "app" }] }), expected: /apps: "app" appears twice/, status: 1 },
  { name: "non-JSON", contents: "not JSON", expected: /not valid JSON:/, status: 1 },
  { name: "top-level array", contents: JSON.stringify([valid]), expected: /the top level must be an object/, status: 1 },
  { name: "an unsupported format", contents: JSON.stringify({ ...valid, format: 2 }), expected: /"format" must be 1/, status: 1 },
  { name: "an unnumbered snapshot", contents: JSON.stringify({ ...valid, revision: undefined }), expected: /"revision"/, status: 1 },
  { name: "a fractional revision", contents: JSON.stringify({ ...valid, revision: 1.5 }), expected: /"revision"/, status: 1 },
  { name: "an invalid ID", contents: JSON.stringify({ ...valid, apps: [{ id: "Bad ID" }] }), expected: /invalid.*id/, status: 1 },
  { name: "too many apps", contents: JSON.stringify({ ...valid, apps: Array.from({ length: 101 }, (_, i) => ({ id: String(i) })) }), expected: /100/, status: 1 },
  { name: "a download above the limit", contents: beta.padEnd(2 * 1024 * 1024 + 1), expected: /too big/, status: 1 },
];

for (const { name, contents, expected, status } of cases) {
  it(`Marketplace check ${status === 0 ? "accepts" : "refuses"} ${name}`, () => {
    const folder = mkdtempSync(join(tmpdir(), "kuvo-marketplace-test-"));
    try {
      const file = join(folder, "catalog.json");
      writeFileSync(file, signed(contents));
      const result = spawnSync(script, ["check", file], {
        encoding: "utf8",
        env: {
          PATH: process.env.PATH ?? "",
          MARKETPLACE_DIR: join(folder, "marketplace"),
          MARKETPLACE_URL: "http://127.0.0.1:1/v1/marketplace",
        },
      });
      assert.ifError(result.error);
      assert.equal(result.status, status, result.stderr || result.stdout);
      assert.match(status === 0 ? result.stdout : result.stderr, expected);
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
  });
}

it("the edge skips Marketplace access logs even on redirects and rate limits", () => {
  const api = readFileSync(new URL("../nginx/kuvo-account.conf", import.meta.url), "utf8");
  const common = readFileSync(new URL("../../relay/nginx/01-kuvo-common.conf", import.meta.url), "utf8");
  const map = common.match(/map \$uri \$kuvoaccount_log_limited \{([^}]+)\}/)?.[1];
  assert.match(map ?? "", /^\s*\/v1\/marketplace\s+0;/m);
  assert.match(map ?? "", /^\s*\/v1\/marketplace\/signed\s+0;/m);
  assert.match(map ?? "", /^\s*~\^\/analytics\/\s+0;/m);
  for (const line of api.match(/^\s*access_log .*;/gm) ?? []) {
    assert.match(line, /access_log (off|.* kuvolink_noaddr if=\$kuvoaccount_log_limited);/);
  }
  for (const [address, file] of [["/v1/marketplace/signed", "signed.json"], ["/v1/marketplace", "index.json"]]) {
    const location = api.split(`location = ${address} {`)[1]?.split("\n    }")[0] ?? "";
    assert.match(location, /access_log off;/);
    assert.match(location, /error_log \/dev\/null crit;/);
    assert.ok(location.includes(`alias /opt/edge/nginx/marketplace/${file};`), address);
  }
});

it("publishing takes only a signed list, and serves the same one to older versions without its signature", () => {
  const folder = mkdtempSync(join(tmpdir(), "kuvo-marketplace-test-"));
  try {
    // (The server's flock and sha256sum aren't on every computer the tests run on.)
    const bin = join(folder, "bin"), served = join(folder, "marketplace");
    mkdirSync(bin);
    for (const [name, body] of [["flock", "exit 0"], ["sha256sum", "echo 0000000000000000"]]) {
      writeFileSync(join(bin, name!), `#!/bin/sh\n${body}\n`);
      chmodSync(join(bin, name!), 0o755);
    }
    const run = (...args: string[]) => spawnSync(script, args, { encoding: "utf8", env: {
      PATH: `${bin}:${process.env.PATH ?? ""}`, MARKETPLACE_DIR: served, MARKETPLACE_URL: "http://127.0.0.1:1/v1/marketplace/signed",
    } });
    const file = join(folder, "signed.json");
    const publish = (contents: string) => { writeFileSync(file, contents); return run("publish", file); };
    const now = () => ["signed.json", "index.json"].map(name => existsSync(join(served, name)) ? readFileSync(join(served, name), "utf8") : null);

    const refused = publish(beta);
    assert.equal(refused.status, 1);
    assert.match(refused.stderr, /not a signed list/);
    assert.deepEqual(now(), [null, null]);

    const next = JSON.stringify({ ...valid, revision: nextRevision });
    for (const list of [beta, next]) {
      const done = publish(signed(list));
      assert.equal(done.status, 0, done.stderr);
      assert.deepEqual(now(), [signed(list), list]);
    }
    assert.equal(run("rollback").status, 0);
    assert.deepEqual(now(), [signed(beta), beta]);
    assert.equal(run("unpublish").status, 0);
    assert.deepEqual(now(), [null, null]);
    assert.equal(run("rollback").status, 0);
    assert.deepEqual(now(), [signed(beta), beta]);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});
