import { rmSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  boxBinary, boxCommand, isolatedEnv, localRelay, privateHome, scratch, startBox, write,
} from "./adapter.mjs";
import { keptListener, stopPids, twoReleases } from "./claude.mjs";

// The box's built-in agent fixture in a home of its own. `kept`: the resident runs under its
// keeper, and `restart` replaces it as an update does (a release switch, which hands its agents
// over); otherwise `restart` stops it plainly, for good, and starts another.
export async function withAgentFixture(t, seed, run, { env: extra = {}, kept = false } = {}) {
  const binary = boxBinary();
  if (process.env.KUVO_CONFORMANCE_AGENT_FIXTURE !== "1") {
    t.skip("Use a Rust binary built with agent-runtime-fixture and KUVO_CONFORMANCE_AGENT_FIXTURE=1.");
    return;
  }
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  let resident, keeper, releases;
  const residents = [];
  try {
    privateHome(home);
    const env = { ...isolatedEnv(root), ...extra };
    if (process.platform !== "win32") env.PATH = "/usr/bin:/bin";
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    await seed(home);
    write(path.join(home, "run", "agent-fixture-program"), process.execPath);
    if (kept) {
      releases = twoReleases(binary, home, env, relay);
      let release = releases.old;
      await releases.control(["select", release]);
      keeper = boxCommand(binary, home, env, relay, ["keep"]);
      let listener = await keptListener(home, keeper);
      residents.push(listener.pid);
      const restart = async () => {
        release = release === releases.old ? releases.next : releases.old;
        await releases.control(["select", release]);
        listener = await keptListener(home, keeper, listener.pid);
        residents.push(listener.pid);
        return listener;
      };
      // Turned off (stopped for good: its agents stop with it), and on again.
      const off = () => releases.control(["off"]);
      const on = async () => {
        rmSync(path.join(home, "run", "off"), { force: true });
        await keeper.stop();
        keeper = boxCommand(binary, home, env, relay, ["keep"]);
        listener = await keptListener(home, keeper, listener.pid);
        residents.push(listener.pid);
        return listener;
      };
      await run(listener, home, { restart, off, on });
      return;
    }
    resident = startBox({ binary, home, env, relay });
    // The resident stopped plainly (for good: its agents stop with it), and another started.
    const restart = async () => {
      await resident.stop();
      resident = startBox({ binary, home, env, relay });
      return resident.ready();
    };
    await run(await resident.ready(), home, { restart });
  } finally {
    if (releases) await releases.control(["off"]).catch(() => {});
    await keeper?.stop();
    await stopPids(residents);
    await resident?.stop();
    await relay.close();
    // (A holder whose agent just ended can keep its folder open on Windows for a moment.)
    rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
}

