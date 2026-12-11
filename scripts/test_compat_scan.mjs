// Exercise the real compatibility report against an independent checkout.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

test("compat report finds expired, undated and future markers in both Rust trees", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-compat-scan-"));
  try {
    execFileSync("git", ["init", "-q", root]);
    const write = (name, contents) => {
      fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
      fs.writeFileSync(path.join(root, name), contents);
    };
    write("protocol/compat-kinds.txt", "0.7 keeper stays\n");
    write("scripts/compat.sh", fs.readFileSync(fileURLToPath(new URL("./compat.sh", import.meta.url))));
    write("box/crates/demo/src/lib.rs", "// COMPAT(2020-01-01): expired reader.\n// COMPAT(2099-12-31): current reader.\n// COMPAT(2026-12-11): review today.\n// COMPAT(2026-02-30): invalid date.\n");
    write("gpui/kuvo/src/main.rs", "// COMPAT: older app fallback.\n// COMPAT(0.8.0 residents): older holder.\n");
    write("box/resources/keeper/kuvo-start", "# COMPAT(0.7 keeper): [review 2020-01-01] old keeper.\n");
    write("scripts/old.sh", "# COMPAT(2020-01-01): legacy packaging.\n");
    write("gpui/target/ignored.rs", "// COMPAT: build output.\n");
    write(".gitignore", "target/\n");
    write("bin/date", "#!/bin/sh\nprintf '2026-12-11\\n'\n");
    fs.chmodSync(path.join(root, "bin/date"), 0o755);
    const env = { ...process.env, PATH: `${path.join(root, "bin")}:${process.env.PATH}` };
    const out = execFileSync("sh", [path.join(root, "scripts/compat.sh")], { encoding: "utf8", env });
    assert.match(out, /PAST DUE.*box\/crates\/demo\/src\/lib.rs:1/);
    assert.match(out, /DATED.*box\/crates\/demo\/src\/lib.rs:2/);
    assert.match(out, /PAST DUE.*box\/crates\/demo\/src\/lib.rs:3/);
    assert.match(out, /UNDATED.*box\/crates\/demo\/src\/lib.rs:4/);
    assert.match(out, /4 past due, 3 undated, 1 dated/);
    assert.match(out, /UNDATED.*gpui\/kuvo\/src\/main.rs:1/);
    assert.match(out, /UNDATED.*gpui\/kuvo\/src\/main.rs:2/);
    assert.match(out, /PAST DUE.*box\/resources\/keeper\/kuvo-start:1.*retained until the user retires support for Macs before 1.0/);
    assert.match(out, /PAST DUE.*scripts\/old.sh:1/);
    assert.doesNotMatch(out, /ignored.rs|scripts\/compat.sh:/);
    const filtered = execFileSync("sh", [path.join(root, "scripts/compat.sh"), "0.7"], { encoding: "utf8" });
    assert.match(filtered, /kuvo-start:1/);
    assert.doesNotMatch(filtered, /main.rs|old.sh|lib.rs/);
    const empty = execFileSync("sh", [path.join(root, "scripts/compat.sh"), "layout.4"], { encoding: "utf8", env });
    assert.match(empty, /0 past due, 0 undated, 0 dated/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
