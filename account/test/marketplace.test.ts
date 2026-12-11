import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { it } from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("../scripts/kuvo-marketplace", import.meta.url));
const valid = { format: 1, apps: [{ id: "app" }], agents: [{ id: "bot" }], skills: [{ id: "skill" }] };

const cases = [
  { name: "a catalog with entries", contents: JSON.stringify(valid), expected: /^ok: format 1, apps 1, agents 1, skills 1/, status: 0 },
  { name: "an empty catalog", contents: '{"format":1,"apps":[],"agents":[],"skills":[]}', expected: /^ok: format 1, apps 0, agents 0, skills 0/, status: 0 },
  { name: "missing skills", contents: JSON.stringify({ ...valid, skills: undefined }), expected: /"skills" must be a list/, status: 1 },
  { name: "duplicate ID", contents: JSON.stringify({ ...valid, apps: [{ id: "app" }, { id: "app" }] }), expected: /apps: "app" appears twice/, status: 1 },
  { name: "non-JSON", contents: "not JSON", expected: /not valid JSON:/, status: 1 },
  { name: "top-level array", contents: JSON.stringify([valid]), expected: /the top level must be an object/, status: 1 },
  { name: "format zero", contents: JSON.stringify({ ...valid, format: 0 }), expected: /"format" must be a whole number >= 1/, status: 1 },
];

for (const { name, contents, expected, status } of cases) {
  it(`Marketplace check ${status === 0 ? "accepts" : "refuses"} ${name}`, () => {
    const folder = mkdtempSync(join(tmpdir(), "kuvo-marketplace-test-"));
    try {
      const file = join(folder, "catalog.json");
      writeFileSync(file, contents);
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
