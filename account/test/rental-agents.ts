// Exercise the agent part of the generated setup script with no real sudo,
// package manager or downloads. The stand-in records exactly what would run.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

export function checkRentalAgents(script: string) {
  execFileSync("/bin/bash", ["-n"], { input: script, env: { PATH: "/no-tools" } });
  const begin = script.indexOf("# Begin rental agents");
  const end = script.indexOf("# End rental agents");
  const firewall = script.indexOf("sudo systemctl start kuvo-firewall.service");
  assert.ok(firewall > 0 && begin > firewall && end > begin);
  const start = script.indexOf("sudo systemctl start --no-block kuvo-rental.service");
  assert.ok(start < 0 || start > end);
  const calls = execFileSync("/bin/bash", ["-eu", "-o", "pipefail"], {
    env: { PATH: "/no-tools" },
    input: `sudo() { printf '%s\\n' "$*"; }
${script.slice(begin, end)}`,
    encoding: "utf8",
  }).trim().split("\n");
  const names = ["claude", "codex", "opencode", "agy", "grok"];
  assert.deepEqual(calls.filter(line => line.startsWith("rm ")), names.map(name =>
    `rm -rf -- /opt/${name} /usr/local/bin/${name}`));
  const installs = calls.filter(line => !line.startsWith("rm "));
  // The resident provisions OpenCode itself with its compatibility checks.
  assert.equal(installs.length, 4);
  for (const [i, command] of [
    "install https://claude.ai/install.sh bash", "install https://chatgpt.com/codex/install.sh sh",
    "install https://antigravity.google/cli/install.sh bash", "install https://x.ai/cli/install.sh bash",
  ].entries()) {
    assert.match(installs[i]!, /^-H -u kuvo /);
    assert.ok(installs[i]!.endsWith(command));
  }
  assert.doesNotMatch(script, /^Environment=PATH=/m);
  assert.ok(script.includes('export PATH="$K/tools/opencode:$HOME/.local/bin:$HOME/.codex/bin:$HOME/.grok/bin:$HOME/.claude/local:$PATH"'));
}
