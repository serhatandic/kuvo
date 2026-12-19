import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { it } from "node:test";
import { setupScript } from "../boat-template/setup-script.ts";

function setup(purpose: "template" | "rental") {
  return setupScript({
    version: "1", envelope: Buffer.from("release"),
    pack: { url: "https://example.com/test.tar.gz", name: "test.tar.gz", size: 1, sha256: "a".repeat(64) },
  }, { arch: "x86_64", unconfined: false, fetchPack: "true", purpose });
}

for (const purpose of ["template", "rental"] as const) {
  it(`${purpose} runs Docker under kuvo behind the same outbound rules`, () => {
    const script = setup(purpose);
    assert.ok(script.includes("uidmap slirp4netns"));
    for (const word of ["/etc/subuid", "/etc/subgid", "docker-compose-v2", "docker-compose-plugin",
      "loginctl enable-linger kuvo", "systemctl --user enable --now docker.service",
      "DOCKER_HOST=unix:///run/user/", "Environment=KUVO_RENTAL_TOOLS=1",
      "sudo -u kuvo test -w /run/docker.sock", "docker compose version", "name=rootless",
      "meta skuid != \"kuvo\" accept", "user@$uid.service.d", "/usr/local/bin/kuvo-install"]) {
      assert.ok(script.includes(word), word);
    }
    assert.match(script, /^ExecStart=\/usr\/bin\/rootlesskit .*--net=slirp4netns .*--disable-host-loopback/m);
    assert.ok(script.indexOf("sudo systemctl start kuvo-firewall.service") < script.indexOf("loginctl enable-linger"));
    assert.ok(!script.includes("usermod -aG"));
  });
}

it("setup requires a rootless daemon with its network process running as kuvo", () => {
  const script = setup("template");
  const docker = script.slice(script.indexOf("as_kuvo()"), script.indexOf("# The installer's sources"));
  const run = (mode: string) => spawnSync("bash", ["-c", `
set -euo pipefail
uid=1001
sudo() {
  [ "$1 $2 $3 $4 $5 $6" = "-u kuvo -H env XDG_RUNTIME_DIR=/run/user/1001 DOCKER_HOST=unix:///run/user/1001/docker.sock" ] || return 1
  shift 6
  case "$*" in
    'systemctl --user show docker.service -p MainPID --value') echo 456 ;;
    systemctl*|'docker compose version') return 0 ;;
    'docker info '*) [ "$MODE" != system ] && echo name=rootless ;;
    'pgrep -P 456 -u kuvo -x slirp4netns') [ "$MODE" != wrong_uid ] ;;
    *) return 1 ;;
  esac
}
${docker}
`], { env: { PATH: process.env.PATH, MODE: mode } }).status;
  assert.equal(run("normal"), 0);
  assert.notEqual(run("system"), 0);
  assert.notEqual(run("wrong_uid"), 0);
});

it("the same outbound rules apply to every mapped UID, including outside Docker", () => {
  const script = setup("template");
  const ranges = script.slice(script.indexOf("for map in /etc/subuid"), script.indexOf("M=/opt/kuvo-rental/media"));
  const rules = script.split("<<'FIREWALL'\n")[1]!.split("\nFIREWALL")[0]!;
  const transform = script.split("\n").find(line => line.startsWith("sudo sed -e "))!;
  const input = `set -euo pipefail
id() { echo 1001; }
sudo() { awk -F: -v uid=1001 "$5" <<< "$MAPPING"; }
${ranges}
${transform.slice(5, transform.indexOf(" /opt/"))} <<< "$RULES"`;
  const run = (mapping: string) => spawnSync("bash", ["-c", input], {
    encoding: "utf8", env: { PATH: process.env.PATH, RULES: rules, MAPPING: mapping },
  });
  const mapped = run("user:100000:65536\nkuvo:165536:65536");
  assert.equal(mapped.status, 0, mapped.stderr);
  assert.equal(mapped.stdout.trim(), rules.replaceAll("kuvo_rental", "kuvo_subuids")
    .replace('skuid != "kuvo"', 'skuid != 165536-231071'));
  assert.ok(script.includes('include "/opt/kuvo-rental/subuids.nft"'));
  for (const bad of ["", "kuvo:0:65536", "kuvo:165536:1", "kuvo:165536:65536\n1001:0:1"]) {
    assert.notEqual(run(bad).status, 0);
  }
});

it("setup accepts only the exact installer grant and fails closed on a failed sudo listing", () => {
  const check = /# Check kuvo's sudo rights\n([\s\S]+?)\n# End sudo check/.exec(setup("template"));
  assert.ok(check);
  const grant = "    (root) NOPASSWD: /usr/local/bin/kuvo-install";
  function run(grants: string[], code = 0) {
    const output = ["Matching Defaults entries for kuvo on guest:", "    env_reset", "",
      "User kuvo may run the following commands on guest:", ...grants].join("\n");
    const input = `set -euo pipefail
sudo() { echo "$LISTING"; return ${code}; }
${check![1]}`;
    return spawnSync("bash", ["-c", input], { env: { PATH: process.env.PATH, LISTING: output } }).status;
  }
  assert.equal(run([grant]), 0);
  for (const other of ["    (ALL : ALL) ALL", "    (root) NOPASSWD: ALL", "    (root) /bin/bash", "    (ALL) NOPASSWD: /usr/bin/apt-get"]) {
    assert.notEqual(run([grant, other]), 0);
    assert.notEqual(run([other, grant]), 0);
  }
  assert.notEqual(run([grant + ", /bin/bash"]), 0);
  assert.notEqual(run([grant], 1), 0);
  assert.notEqual(run([]), 0);
});

// Execute the installed helper, standing in only for root and the VM's apt commands.
function install(...args: string[]) {
  const helper = /<<'INSTALLER'\n([\s\S]*?)\nINSTALLER/.exec(setup("rental"));
  assert.ok(helper);
  const input = `import os, subprocess, sys, json
os.geteuid = lambda: 0
def run(argv, **kwargs):
    assert kwargs["env"].get("APT_CONFIG") is None
    assert kwargs["stdin"] == subprocess.DEVNULL
    print(json.dumps(argv))
    return subprocess.CompletedProcess(argv, 0, stdout="git\\ng++\\nlibssl-dev\\npython3.12\\n")
subprocess.run = run
${helper[1]}`;
  return spawnSync("python3", ["-I", "-", ...args], { input, encoding: "utf8",
    env: { PATH: process.env.PATH, APT_CONFIG: "/tmp/untrusted" } });
}

it("the installer rejects options, files, operations and non-names before touching apt", () => {
  assert.equal(install().status, 2);
  for (const bad of ["", "-y", "--", "--allow-unauthenticated", "-oDPkg::Pre-Invoke=sh",
    "git-", "git+", "./git.deb", "/tmp/git.deb", "git.deb", "git=1", "git/stable", "git:amd64",
    "git *", "git\n", "Git", ".+", "git;id", "$(id)", "https://example.com/a.deb"]) {
    const result = install("git", bad);
    assert.equal(result.status, 2, bad + result.stderr);
    assert.equal(result.stdout, "");
  }
  const missing = install("python3.1."); // apt-get could otherwise treat a miss as a regex.
  assert.notEqual(missing.status, 0);
  assert.ok(!missing.stdout.includes('"install"'));
});

it("the installer gives apt only the named packages and fixed Ubuntu sources and flags", () => {
  const names = ["git", "libssl-dev", "g++", "python3.12"];
  const result = install(...names);
  assert.equal(result.status, 0, result.stderr);
  const calls = result.stdout.trim().split("\n").map(line => JSON.parse(line) as string[]);
  const command = calls.at(-1)!;
  assert.deepEqual(command.slice(0, 5), ["/usr/bin/apt-get", "install", "-y", "--no-install-recommends", "--no-remove"]);
  assert.deepEqual(command.slice(-5), ["--", ...names]);
  assert.ok(command.includes("DPkg::Pre-Install-Pkgs::=/opt/kuvo-rental/check-debs"));
  for (const call of calls) {
    assert.ok(call.includes("Dir::Etc::sourcelist=/opt/kuvo-rental/ubuntu.list"));
    assert.ok(call.includes("Dir::Etc::sourceparts=-"));
  }
  assert.match(setup("template"), /signed-by=\/usr\/share\/keyrings\/ubuntu-archive-keyring.gpg\] https:\/\/\$archive noble/);
});

it("even dependencies can't ship a privileged tool, new archive or a proxy as a system service", () => {
  const hook = /<<'CHECK_DEBS'\n([\s\S]*?)\nCHECK_DEBS/.exec(setup("template"));
  assert.ok(hook);
  const run = (entry: string) => spawnSync("bash", ["-c", `
dpkg-deb() {
  case "$2" in
    /package.deb) echo "-rwxr-xr-x root/root 0 2026-01-01 00:00 ./usr/bin/tool" ;;
    /dependency.deb) echo "$ENTRY" ;;
    *) return 1 ;;
  esac
}
${hook[1]}
`], { input: "/package.deb\n/dependency.deb\n", env: { PATH: process.env.PATH, ENTRY: entry } }).status;
  const file = "rw-r--r-- root/root 0 2026-01-01 00:00 ./";
  assert.equal(run("-" + file + "usr/lib/libtool.so"), 0);
  for (const path of ["etc/apt/sources.list.d/other.list", "etc/sudoers.d/grant", "usr/lib/systemd/system/proxy.service", "etc/init.d/proxy"]) {
    assert.notEqual(run("-" + file + path), 0);
  }
  assert.notEqual(run("-rwsr-xr-x root/root 0 2026-01-01 00:00 ./usr/bin/tool"), 0);
});
