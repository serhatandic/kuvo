// WSL may lack Chrome's system libraries. Let the production installer
// prepare its pinned, self-contained build in the test namespace instead.
import fs from "node:fs";
import path from "node:path";
import { bench } from "../protocol/conformance/bench.mjs";
import { until } from "../protocol/conformance/adapter.mjs";

const cleanup = [];
try {
  const { computer } = await bench({ after: action => cleanup.push(action) });
  // The installer permits a disposable run.kuvo.code home as well as the
  // system account's real home; never use the latter for this fixture.
  const box = await computer("run.kuvo.code-browser-runtime");
  const resident = box.start();
  const ask = box.connect(await resident.ready());
  let previous;
  await until(async () => {
    const reply = await ask("GET", "kuvo/browser");
    if (reply.status !== 200) throw new Error(reply.text);
    const status = reply.json?.state;
    if (status !== previous) {
      console.log("Pinned browser:", status ?? reply.status);
      previous = status;
    }
    switch (status) {
      case "ready": return true;
      case "checking":
      case "downloading":
      case "installing": return false;
      case "missing":
        if (!reply.json.message) return false;
        break;
      case "failed": break;
      default: throw new Error("Unexpected browser setup state: " + reply.text);
    }
    throw new Error(reply.json.message || reply.text);
  }, () => "Pinned browser did not install: " + resident.log(), 900000, 1000);
  await resident.stop();
  const build = fs.realpathSync(path.join(box.home, "browser", "current"));
  fs.renameSync(build, process.argv[2]);
} finally {
  for (const action of cleanup.reverse()) await action();
}
