// The setup script that turns a fresh boat machine into a rented computer's base: the baseline
// packages, the `kuvo` user, the outbound rules, Kuvo's service from a verified release and the
// coding agents. build.mjs runs it on a builder and saves the disk as the image rentals start from
// (BOAT_TEMPLATE). Plain TypeScript the build imports as it is (Node strips the types), so nothing
// here may need a compile step.
import { readFileSync } from "node:fs";

// ── Baseline packages, as the owner decided them. ─────────────────────────────────────────────
// Common builds work without an extra call to kuvo-install.
// Rust (rustup), Node and Bun install into kuvo's own home without root; these are what they and
// ordinary builds need underneath. Boat preinstalls system-wide agents. Below, Kuvo replaces
// the programs Accounts manages with user installs. The outbound rules require nftables.
export const BASELINE_PACKAGES = [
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
export const REQUIRED_PACKAGES = ["nftables", "uidmap", "slirp4netns", "dbus-user-session", "apparmor", "ubuntu-keyring"];
// ─────────────────────────────────────────────────────────────────────────────────────────
export const TARGET: Record<string, string> = { x86_64: "x86_64-unknown-linux-musl", aarch64: "aarch64-unknown-linux-musl" };
/** boat's limit on a create's setup script. */
export const SETUP_SCRIPT_LIMIT = 64 * 1024;

/** A release's pack for one target, as the signed manifest names it. */
export interface Pack { url: string; sha256: string; size: number; name: string }
export interface Release { version: string; pack: Pack; envelope: Buffer }

/**
 * The signed manifest's pack for `target`, read as the box reads it (kuvo_keeper's manifest.rs):
 * a Rust release's pack for a target is `packs[target]`. Checks only the shape; the signature is
 * the caller's to check (the box checks it again before installing). Throws with a plain message.
 */
export function manifestPack(manifest: Buffer, target: string): { version: string; pack: Pack } {
  const body = JSON.parse(manifest.toString("utf8"));
  if (!["box/1", "box/2"].includes(body.kuvo) || body.launch !== "rust" || typeof body.version !== "string" || !/^[0-9A-Za-z.+-]{1,64}$/.test(body.version)) throw new Error("the release feed isn't a Rust box release");
  const pack = body.packs?.[target];
  // Everything that goes into the shell script is plain: no quotes, spaces or $ can come from the feed.
  if (!pack || typeof pack.url !== "string" || !URL.canParse(pack.url) || !/^[a-f0-9]{64}$/.test(pack.sha256) || !Number.isSafeInteger(pack.size) || pack.size <= 0 || pack.size > 1_000_000_000) throw new Error(`the release has no ${target} pack`);
  // Downloaded on the builder: an https address of plain characters (a port is fine).
  if (!PLAIN_HTTPS.test(pack.url)) throw new Error(`the ${target} pack's address isn't a plain https one`);
  const name = packName(pack.url);
  if (name === null) throw new Error("the pack's name is unexpected");
  return { version: body.version, pack: { url: pack.url, sha256: pack.sha256, size: pack.size, name } };
}

/** An https address the setup script may put in single quotes as it is. */
const PLAIN_HTTPS = /^https:\/\/[A-Za-z0-9.-]+(:[0-9]{1,5})?\/[A-Za-z0-9.\/_~%+-]+$/;

/** The file name the box's installer looks for the pack by (its folder holds it under this name). */
function packName(url: string): string | null {
  const name = new URL(url).pathname.split("/").pop() ?? "";
  return /^[A-Za-z0-9][A-Za-z0-9._-]*\.tar\.gz$/.test(name) ? name : null;
}

export interface SetupOptions {
  arch: string;
  /** Leaves out the cgroup confinement (KUVO_RENTAL_CGROUP_CONFINED): it never idle-stops. */
  unconfined: boolean;
}

/**
 * The builder's one-time setup script: installs and enables Kuvo's service without starting it.
 * Everything it writes is fixed here; nothing is evaluated.
 */
export function setupScript({ version, pack, envelope }: Release, { arch, unconfined }: SetupOptions): string {
  const file = (name: string) => readFileSync(new URL(name, import.meta.url), "utf8");
  // Without it the box can't tell its own work from anything else and never sleeps; with it, it
  // counts every process in this service's cgroup (Docker containers run outside it: README).
  const unit = file("kuvo-rental.service").replace("#CONFINED#", unconfined ? "# KUVO_RENTAL_CGROUP_CONFINED is off (--unconfined): it never idle-stops." : "Environment=KUVO_RENTAL_CGROUP_CONFINED=1");
  const installed = [["kuvo-rental.service", unit], ["kuvo-install", file("kuvo-install")],
    ["prepare", file("prepare")], ["run", file("run")],
    ["firewall.nft", file("firewall.nft")], ["kuvo-firewall.service", file("kuvo-firewall.service")]] as const;
  for (const [name, text] of installed) {
    if (/^(BOXES|INSTALLER|PREPARE|RUN|UNIT|FIREWALL|FIREWALL_UNIT)$/m.test(text)) throw new Error(`${name} holds a heredoc delimiter`);
  }
  if (!TARGET[arch]) throw new Error("the architecture is x86_64 or aarch64");
  if (!/^[0-9A-Za-z.+-]{1,64}$/.test(version) || !/^[a-f0-9]{64}$/.test(pack.sha256) || !Number.isSafeInteger(pack.size) || !PLAIN_HTTPS.test(pack.url) || packName(pack.url) !== pack.name) throw new Error("the release isn't plain");
  const packages = [...REQUIRED_PACKAGES, ...BASELINE_PACKAGES];
  if (packages.some((name) => !/^[a-z0-9][a-z0-9.+-]{0,62}$/.test(name))) throw new Error("a package name isn't plain");
  return `#!/bin/bash
# Kuvo's rental template, ${version}: made by account/boat-template/build.mjs. Runs once as boat's
# \`user\` (sudo needs no password). Installs the verified release, service and coding agents.
set -euo pipefail
cd /
. /etc/os-release
echo "template base: \${PRETTY_NAME:-unknown} $(uname -m)"
[ "$(uname -m)" = "${arch}" ] || { echo "this machine isn't ${arch}" >&2; exit 1; }
# At first boot Ubuntu's own automatic updates may hold apt's lock for a while: wait for it (up to
# ten minutes) rather than fail, and try a mirror's file again before giving up on it.
sudo DEBIAN_FRONTEND=noninteractive apt-get update -q -o DPkg::Lock::Timeout=600 -o Acquire::Retries=3
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q -o DPkg::Lock::Timeout=600 -o Acquire::Retries=3 --no-install-recommends ${packages.join(" ")}
# Kuvo and its agents run as \`kuvo\`: no general sudo, in no admin group, and boat's \`user\` home (with
# boat's key) closed to it.
id kuvo > /dev/null 2>&1 || sudo useradd --create-home --shell /bin/bash --user-group kuvo
for group in sudo admin wheel adm docker; do sudo gpasswd -d kuvo "$group" > /dev/null 2>&1 || true; done
sudo rm -f /etc/sudoers.d/kuvo
sudo chmod 0700 /home/user
sudo chmod 0750 /home/kuvo
# Noble's useradd allocates both subordinate ranges. Refuse an incomplete
# allocation, a system ID, or extra mappings outside the range we protect.
for map in /etc/subuid /etc/subgid; do
  range=$(sudo awk -F: -v uid="$(id -u kuvo)" '
    $1 == "kuvo" || $1 == uid {
      if (++n != 1 || $2 < 100000 || $3 < 65536) exit 1
      printf "%d-%d", $2, $2 + $3 - 1
    }
    END { if (n != 1) exit 1 }
  ' "$map")
  if [ "$map" = /etc/subuid ]; then subuids=$range; fi
done
M=/opt/kuvo-rental/media
sudo install -d -m 0755 /opt/kuvo-rental
sudo install -d -m 0755 -o kuvo -g kuvo "$M"
sudo -u kuvo tee "$M/boxes.json" > /dev/null < <(base64 -d <<'BOXES'
${envelope.toString("base64").replace(/(.{76})/g, "$1\n")}
BOXES
)
sudo -u kuvo curl -fsSL --proto '=https' --proto-redir '=https' --retry 3 -o "$M/${pack.name}" '${pack.url}'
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
# A custom user namespace could use a mapped UID directly on the host network.
# Apply the identical policy to those sockets too, in the same nft transaction.
sudo sed -e 's/kuvo_rental/kuvo_subuids/g' -e 's/skuid != "kuvo"/skuid != '"$subuids"'/' /opt/kuvo-rental/firewall.nft |
  sudo tee /opt/kuvo-rental/subuids.nft >/dev/null
echo 'include "/opt/kuvo-rental/subuids.nft"' | sudo tee -a /opt/kuvo-rental/firewall.nft >/dev/null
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
sudo install -o root -g root -m 0755 /dev/stdin /usr/local/bin/kuvo-install <<'INSTALLER'
${file("kuvo-install").trimEnd()}
INSTALLER
${file("tools.sh").trimEnd()}
# systemd supervises Kuvo here. Cron's @reboot and rescue jobs could start a second keeper outside
# the service (without its settings or cgroup), so cron is off on rented computers.
if systemctl list-unit-files cron.service > /dev/null 2>&1; then sudo systemctl disable --now cron.service || true; sudo systemctl mask cron.service; fi
# Begin rental agents
# Only programs Accounts runs. Grok Build uses its SDK, so both CLI aliases stay.
# boat may restore the system tools on resume. Kuvo's own directories stay first.
for agent in claude codex opencode agy; do
  sudo rm -rf -- "/opt/$agent" "/usr/local/bin/$agent"
done
# Install from the same stable channels as Accounts, with kuvo's privileges,
# home and no credentials. The admitted resident installs and checks OpenCode.
# A vendor outage must not strand the whole rental. Accounts offers Install
# for any missing program.
install_agent() {
  sudo -H -u kuvo env -i HOME=/home/kuvo USER=kuvo LOGNAME=kuvo SHELL=/bin/bash PATH=/usr/local/bin:/usr/bin:/bin \\
    timeout 180 bash -euc 'cd "$HOME"; installer=$(mktemp); trap "rm -f -- $installer" EXIT; curl -fsSL --proto "=https" --proto-redir "=https" --retry 3 -o "$installer" "$1"; "$2" "$installer"' install "$2" "$3" \\
    || echo "Could not install $1. Install it in Accounts." >&2
}
install_agent claude https://claude.ai/install.sh bash
install_agent codex https://chatgpt.com/codex/install.sh sh
install_agent agy https://antigravity.google/cli/install.sh bash
# End rental agents
# Nothing of a computer's own is in the template.
test ! -e /home/kuvo/.kuvo-code
test ! -e /home/user/.kuvo-code
test ! -e /var/lib/kuvo-rental
sudo rm -f /tmp/kuvo-rental.env
echo "kuvo rental template ready: ${version}"
`;
}

/** The check's steps by the code it ends with where one fails: boat passes on only the code. */
export const CHECK_STEPS: Record<number, string> = {
  21: "service: kuvo-rental.service isn't enabled in the image",
  22: "firewall: kuvo-firewall.service failed, or wasn't active after 60 seconds",
  23: "clean: the image already has a .kuvo-code",
  24: "install: Kuvo couldn't be installed from the image",
  25: "version: another version was installed",
  26: "selftest: the installed Kuvo failed its own test",
};

/**
 * What a sandbox started from a new image runs before that image is used: the service and its rules
 * are on, and Kuvo installs from the image with the command a rental's first start gives (`run`).
 * It joins nothing: the sandbox is deleted after it.
 *
 * boat starts the image's services some seconds after this script, so it waits for the rules.
 * kuvo-rental.service starts beside it, and stays in `prepare`: that waits for a rental's settings,
 * which never come here, and until then nothing of the service touches kuvo's home.
 */
export function checkScript({ version }: Pick<Release, "version">): string {
  if (!/^[0-9A-Za-z.+-]{1,64}$/.test(version)) throw new Error("the release isn't plain");
  return `#!/bin/bash
set -euo pipefail
cd /
M=/opt/kuvo-rental/media
as_kuvo() { sudo -H -u kuvo env -i HOME=/home/kuvo USER=kuvo LOGNAME=kuvo SHELL=/bin/bash PATH=/usr/local/bin:/usr/bin:/bin timeout 300 "$@"; }
code=1
trap 'status=$?; [ "$status" = 0 ] || { echo "failed at $step (exit code $status)" >&2; exit "$code"; }' EXIT
step=service code=21
sudo systemctl is-enabled --quiet kuvo-rental.service
step=firewall code=22
waited=0
while :; do
  state=$(sudo systemctl is-active kuvo-firewall.service || true)
  [ "$state" != active ] || break
  [ "$state" != failed ] && [ "$waited" -lt 60 ] || { echo "kuvo-firewall.service is $state after $waited s" >&2; exit 1; }
  sleep 1
  waited=$((waited + 1))
done
step=clean code=23
sudo test ! -e /home/kuvo/.kuvo-code
step=install code=24
as_kuvo "$M/kuvo-install-bin" install-linux hold "$M" .kuvo-code
step=version code=25
case "$(sudo readlink /home/kuvo/.kuvo-code/bin)" in "versions/${version}-"*) ;; *) echo "another version was installed" >&2; exit 1 ;; esac
step=selftest code=26
as_kuvo /home/kuvo/.kuvo-code/bin/kuvo-box selftest
`;
}
