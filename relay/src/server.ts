// Kuvo Link's relay. Settings come from the environment:
//   PORT, HOST                    where to listen (8790, 0.0.0.0)
//   DATA_DIR                      where setup leases are kept (./data)
//   LEASE_RELAY_HOST_IPS          comma-separated addresses boxes on this host connect from
//   TRUST_PROXY=1                 behind a proxy on this host: count connections by X-Forwarded-For
import { createRelay } from './relay.ts';
import { Custody, wakeClient, type WakeRental } from './custody.ts';
import { SetupLeases } from './leases.ts';

const env = process.env;
const data = env.DATA_DIR ?? './data';
const leases = new SetupLeases(data, Date.now, { log: line => console.log(line) });
const leaseRelayHostIPs = env.LEASE_RELAY_HOST_IPS?.split(',').map(ip => ip.trim()).filter(Boolean);
let wake: WakeRental | undefined;
if (env.CUSTODY_WAKE_URL || env.CUSTODY_WAKE_SECRET) {
  wake = wakeClient(new URL(env.CUSTODY_WAKE_URL ?? ''), env.CUSTODY_WAKE_SECRET ?? '');
}
const custody = new Custody(data, leases, Date.now, {}, wake);
const relay = createRelay({ leases, custody, leaseRelayHostIPs, trustProxy: env.TRUST_PROXY === '1', log: line => console.log(line) });
const port = Number(env.PORT ?? 8790);
relay.server.listen(port, env.HOST ?? '0.0.0.0', () => {
  console.log(`Kuvo Link relay on ${port}`);
});

// One server-wide sample for the capacity chart. Keep it separate from app analytics.
setInterval(() => {
  console.log(JSON.stringify({ relay_capacity: relay.takeCapacity() }));
}, 60_000).unref();

// Counts only: who talks to whom stays out of the logs. How many are connected, and how many the
// relay's limits turned away or cut off.
setInterval(() => {
  const turned = relay.refusals();
  console.log(`${relay.connections()} connected; turned away this hour: ${turned.connections} connections, ${turned.setups} new setups; ${turned.slow} too slow, cut off`);
}, 60 * 60_000).unref();

for (const signal of ['SIGTERM', 'SIGINT'] as const) {
  process.on(signal, async () => {
    await relay.close();
    process.exit(0);
  });
}
