# Run in setup's shell after the outbound rules are in place. Keep the provider's
# engine and socket separate, whether the image uses Docker CE or Ubuntu's packages.
if dpkg-query -W -f='${db:Status-Status}' docker-ce 2>/dev/null | grep -qx installed; then
  docker_packages=(docker-ce-rootless-extras docker-compose-plugin docker-buildx-plugin)
else
  docker_packages=(docker.io rootlesskit docker-compose-v2 docker-buildx)
fi
sudo DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=600 -o Acquire::Retries=3 install -y --no-remove --no-install-recommends "${docker_packages[@]}"
if sudo -u kuvo test -w /run/docker.sock || id -nG kuvo | tr ' ' '\n' | grep -x docker; then
  echo "kuvo can use the system Docker daemon" >&2
  exit 1
fi

# A lingering user's services can start before Kuvo at boot. They too must wait
# for the firewall, including after the template's disk is restored.
uid=$(id -u kuvo)
sudo install -d -m 0755 "/etc/systemd/system/user@$uid.service.d" /etc/systemd/system/kuvo-rental.service.d
sudo tee "/etc/systemd/system/user@$uid.service.d/kuvo.conf" >/dev/null <<'ORDER'
[Unit]
Requires=kuvo-firewall.service
After=kuvo-firewall.service
ORDER
sudo tee /etc/systemd/system/kuvo-rental.service.d/docker.conf >/dev/null <<ORDER
[Unit]
Requires=user@$uid.service
After=user@$uid.service
[Service]
Environment=XDG_RUNTIME_DIR=/run/user/$uid
Environment=DOCKER_HOST=unix:///run/user/$uid/docker.sock
Environment=KUVO_RENTAL_TOOLS=1
ORDER
sudo systemctl daemon-reload

# Start the packaged RootlessKit directly (Ubuntu doesn't ship dockerd-rootless.sh).
# Only the child's private /run loses the links to the system daemon's files.
sudo -u kuvo mkdir -p /home/kuvo/.config/systemd/user
sudo -u kuvo tee /home/kuvo/.config/systemd/user/docker.service >/dev/null <<'DOCKER'
[Unit]
Description=Rootless Docker for Kuvo
[Service]
Type=notify
NotifyAccess=all
Delegate=yes
KillMode=mixed
Restart=on-failure
ExecStart=/usr/bin/rootlesskit --state-dir=%t/dockerd-rootless --net=slirp4netns --disable-host-loopback --port-driver=builtin --copy-up=/etc --copy-up=/run --propagation=rslave /bin/sh -ec 'rm -f /run/docker /run/containerd /run/xtables.lock; exec /usr/bin/dockerd --rootless --host=unix://%t/docker.sock'
[Install]
WantedBy=default.target
DOCKER
sudo loginctl enable-linger kuvo
sudo systemctl start "user@$uid.service"
as_kuvo() {
  sudo -u kuvo -H env XDG_RUNTIME_DIR="/run/user/$uid" DOCKER_HOST="unix:///run/user/$uid/docker.sock" "$@"
}
as_kuvo systemctl --user daemon-reload
as_kuvo systemctl --user enable --now docker.service
as_kuvo docker compose version
as_kuvo docker info --format '{{json .SecurityOptions}}' | grep -F 'name=rootless'
# RootlessKit's host-side network process opens the sockets nftables sees.
rootlesskit=$(as_kuvo systemctl --user show docker.service -p MainPID --value)
as_kuvo pgrep -P "$rootlesskit" -u kuvo -x slirp4netns >/dev/null

# The installer's sources are independent of every other repository on the image.
case "$(dpkg --print-architecture)" in
  amd64) archive=archive.ubuntu.com/ubuntu; security=security.ubuntu.com/ubuntu ;;
  arm64) archive=ports.ubuntu.com/ubuntu-ports; security=$archive ;;
  *) exit 1 ;;
esac
sudo install -d -m 0755 /var/lib/kuvo-apt/lists
sudo tee /opt/kuvo-rental/ubuntu.list >/dev/null <<SOURCES
deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] https://$archive noble main universe
deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] https://$archive noble-updates main universe
deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] https://$security noble-security main universe
SOURCES

# Installing a system proxy would give kuvo a way to make connections as a
# different user. Check the whole transaction, including dependencies, before
# dpkg runs. As with setup, we trust Ubuntu's signed maintainer scripts.
sudo install -o root -g root -m 0755 /dev/stdin /opt/kuvo-rental/check-debs <<'CHECK_DEBS'
#!/bin/bash
set -euo pipefail
while IFS= read -r deb; do
  dpkg-deb --contents "$deb" | awk '
    /^d/ { next }
    $1 ~ /[sS]/ ||
    $6 ~ /^\.\/etc\/(apt|sudoers|cron|init\.d|nftables|systemd|polkit-1|dbus-1)/ ||
    $6 ~ /^\.\/(usr\/)?lib\/systemd\/system\// ||
    $6 ~ /^\.\/usr\/share\/(dbus-1\/system-services|polkit-1)\// {
      print "Cannot install a privileged file on this sandbox:", $6 > "/dev/stderr"
      exit 1
    }
  '
done
CHECK_DEBS

# One root-owned entry point. All its arguments are checked after sudo.
sudo install -o root -g root -m 0440 /dev/stdin /etc/sudoers.d/kuvo <<'SUDOERS'
kuvo ALL=(root) NOPASSWD: /usr/local/bin/kuvo-install
SUDOERS
sudo visudo -c
# Check kuvo's sudo rights
listing=$(LC_ALL=C sudo -n -l -U kuvo)
grants=$(printf '%s\n' "$listing" | sed -n '/^User kuvo may run the following commands on /,$p' | tail -n +2 | sed 's/^[[:space:]]*//')
if [ "$grants" != '(root) NOPASSWD: /usr/local/bin/kuvo-install' ]; then
  echo "Unexpected sudo rights for kuvo" >&2
  exit 1
fi
# End sudo check
