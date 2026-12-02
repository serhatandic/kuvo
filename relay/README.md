# Kuvo Link relay

Forwards encrypted traffic between box peers and between paired clients and
boxes. The relay cannot read the traffic. It also serves signed setup lease
requests at `POST /setup-lease`, keeping the main-computer lease, authorized
roster and Work Queue number floor in `DATA_DIR/setup-leases`. The retired phone app's push
registrations and pushes are closed: an old phone or box may still send them, and they're dropped unread.
See the [Kuvo Link protocol](../protocol/PROTOCOL.md).

## Run it

```sh
npm ci
npm start          # listens on 8790
npm test
npm run typecheck
```

Settings come from the environment:

| Variable | |
| --- | --- |
| `PORT`, `HOST` | Where to listen (`8790`, `0.0.0.0`) |
| `DATA_DIR` | Private data root for setup leases (`./data`) |
| `TRUST_PROXY` | `1` behind a proxy on the same host, so limits per address use `X-Forwarded-For` |
| `LEASE_RELAY_HOST_IPS` | Comma-separated addresses boxes on this host connect from |

## Logs

It logs counts only, never an address or anything sent: once an hour, how many devices are
connected, and how many connections and new setups its limits turned away and how many devices it
cut off as too slow.

## Deploy

`docker compose up -d --build` runs it on `127.0.0.1:8790`, for a proxy in front that ends
TLS, passes WebSocket upgrades and `/setup-lease` through, and sets `X-Forwarded-For`, so devices connect to
`wss://<your host>/`. Settings go in `.env` (see `.env.example`).

The deployment configuration points to `wss://kuvolink.porigam.com.tr/`, behind
`/root/projects/edge-proxy` with no published port: `.env` adds
`COMPOSE_FILE=docker-compose.yml:docker-compose.vps.yml`, and nginx reaches it on the
`edge-kuvolink` network as `kuvolink-http:8790`. `nginx/kuvo-link.conf` is that proxy's part:
`link.kuvo.run` and the old name for older apps, both behind Cloudflare, accepting only Cloudflare
on HTTPS, with per-route rate limits. HTTP serves ACME challenges and redirects to HTTPS.
The shared http-level settings (load once) are in `nginx/01-kuvo-common.conf` and
the shared server settings in `nginx/kuvo-link-proxy.conf` (the edge includes it from
`/opt/edge/nginx/`). The container is capped at one CPU and 512 MB.

The deployment checkout at `/root/projects/kuvo-link` is a sparse checkout of
`serhatandic/kuvo` on `main`, with only `relay/` checked out. Keep the server's existing
`relay/.env` untracked and unchanged when updating it. From the checkout:

```sh
cd /root/projects/kuvo-link
git pull --ff-only
cd relay
docker compose build relay && docker compose up -d --no-deps --force-recreate --wait relay
```

## Limits

The relay checks each connection every 30 seconds. A connection that has sent neither a pong
nor a message for at least 90 seconds is dropped at the next check. A connection whose reads the
relay itself has paused is not expired; its activity window begins again when reads resume.

A device sending faster than 500 messages a second on average, or faster than the device it
sends to takes them in, is held back (the relay stops reading from it for a moment) rather
than cut off; one that keeps on regardless is closed (4003). A device that takes nothing in
while 8 MB waits for it is dropped, and so is one where what waits for it hasn't moved at all
for three checks (whether or not the relay holds back its reading). Everything waiting to go out,
for all devices together, stays under 96 MB: past it, those with the most waiting are dropped first.

One address gets 64 connections at once, and the relay 10,000 from everyone (4005). An IPv6
address counts by its /64. One address may start 20 new setups (their first lease) an hour;
computers on the relay's own host start setups freely. The relay keeps at most 100,000 setups'
leases (past that, a new setup gets 503). An HTTP request must finish within 15 seconds, its
headers within 10. A device is told once when a device it sent to leaves
(another connection took its address, or it closed); each connection keeps track of at most
1,024 that sent to it and 256 it sent to, and past that those devices just aren't told.
