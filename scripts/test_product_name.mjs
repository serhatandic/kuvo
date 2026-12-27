// Run with node --test scripts/test_product_name.mjs, also in a source archive without Git.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../", import.meta.url));

function* sources(folder = "") {
  for (const entry of fs.readdirSync(path.join(repo, folder), { withFileTypes: true })) {
    const file = path.posix.join(folder, entry.name);
    if (entry.isDirectory()) {
      if (!entry.name.startsWith(".") && !["target", "build", "node_modules", "vendor"].includes(entry.name)) yield* sources(file);
    } else if (entry.isFile() && (/\.(rs|swift|plist|js|ts|json|sh|mjs|py|md|toml|ps1|yml|txt)$/.test(file) || file.startsWith("box/resources/"))) {
      yield file;
    }
  }
}

function currentWords(file, line) {
  // Migration from the old Mac app, and its folder, files and executables that still have those names.
  let words = line.replace(/earlier Kuvo Code|old Kuvo Code app|Kuvo Code 0\.[567]\b|Kuvo Code\.app\b|Application Support\/Kuvo Code\b|(?:Logs|MacOS)\/Kuvo Code\b/gi, "");
  if (file.endsWith("mac/processes.rs")) words = words.replace('argv[0] could be just "Kuvo Code"', "");
  if (file.endsWith("mac_stage.rs") || file.endsWith("rehome.test.mjs") || file.endsWith("BoxHelperTests.swift")) {
    words = words.replaceAll('"Kuvo Code"', "").replaceAll("<string>Kuvo Code</string>", "");
  }
  // These are Keychain labels, the release key service, and a scheduled task name.
  if (file.startsWith("mac/helper/")) words = words.replace('label: "Kuvo Code \\(service)"', "").replace(/Kuvo Code (?:vault(?: item)?|integration key|(?:renewed )?phone link)"/g, "");
  words = words.replaceAll("Kuvo Code box signing key", "").replaceAll("KuvoCode-WSL-", "");
  // Earlier clients and saved messages rely on this exact text.
  words = words.replaceAll("The user sent this from Kuvo Code on their iPhone.", "");
  if (file.endsWith("/bot_import.rs")) words = words.replace("can take who may use it as it’s added once its Kuvo Code updates", "");
  if (file.endsWith("/skills.rs")) words = words.replace('"description":"Skills in Kuvo Code."', "");
  // Released source paths, and the old download kept beside the new one.
  words = words.replaceAll("KuvoCode/Stores/", "");
  if (file === "scripts/release-lanes.mjs" || file.startsWith("scripts/test_") || ["docs/releases.md", "README.md"].includes(file)) {
    words = words.replaceAll("KuvoCode.dmg", "");
  }
  return words;
}

test("the app, its agents and its documentation call it Kuvo", () => {
  const wrong = [];
  for (const file of [...sources(), ...sources(".github")]) {
    if (["CHANGELOG.md", "CONTRIBUTOR_LICENSE_AGREEMENT.md", "scripts/test_product_name.mjs",
      "protocol/conformance/compat/fixtures/bridge-kuvo-install"].includes(file)) continue;
    const text = fs.readFileSync(path.join(repo, file), "utf8");
    if (!/kuvo ?code/i.test(text)) continue;
    text.split("\n").forEach((line, i) => {
      if (/\bKuvo ?Code\b/i.test(currentWords(file, line))) wrong.push(`${file}:${i + 1}`);
    });
  }
  assert.equal(wrong.length, 0, wrong.join("\n"));
});

test("the demo guard refuses both installed Mac bundle names and permits a demo", () => {
  const guard = file => spawnSync("sh", ["scripts/real-app-guard.sh", "demo", file], { cwd: repo }).status;
  for (const app of ["/Applications/Kuvo.app", "/Applications/Kuvo Code.app"]) {
    assert.equal(guard(app), 1);
    assert.equal(guard(app + "/Contents/MacOS/kuvo"), 1);
  }
  assert.equal(guard("/Applications/Kuvo Demo.app"), 0);
});
