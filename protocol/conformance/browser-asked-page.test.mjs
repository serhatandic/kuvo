// A card that asks for something on a page says which page, so an app can open just that one, and
// goes when the page does: nothing can be done there any more, and its agent goes on at once.
//
// Real: the box, its tool program, Chrome (KUVO_CONFORMANCE_CHROME_BUILD). The pages are made up.
import assert from "node:assert/strict";
import { once } from "node:events";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { test } from "node:test";
import { until } from "./adapter.mjs";
import { bench as benchOf } from "./bench.mjs";
import { browserMcp, indexOf, said } from "./browser-mcp.mjs";

const chrome = process.env.KUVO_CONFORMANCE_CHROME_BUILD;

test("a card names the page it's for, and goes when that page is closed", { timeout: 120000, skip: !chrome && "Set KUVO_CONFORMANCE_CHROME_BUILD to a Chrome for Testing build." }, async t => {
  const server = http.createServer((req, res) => {
    res.writeHead(200, { "content-type": "text/html" });
    res.end(`<!doctype html><title>Check</title><p>Approve it</p><form><input name=code aria-label=Code></form>`);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => server.close());
  const { computer } = await benchOf(t, { agents: true });
  const box = await computer("Asked", undefined, () => ({ KUVO_BROWSER_IDLE: "60" }));
  const directory = path.join(box.home, "work");
  fs.mkdirSync(directory, { recursive: true });
  box.agents.seed("ses_browser", { title: "Browser", directory });
  fs.mkdirSync(path.join(box.home, "browser"), { recursive: true });
  fs.symlinkSync(fs.realpathSync(chrome), path.join(box.home, "browser", "current"), "junction");
  const ask = box.connect(await box.start().ready());
  await ask("GET", "kuvo/info");
  // One call waits for the user while the other closes the page.
  const [mcp, closer] = [await browserMcp(box), await browserMcp(box)];
  t.after(async () => { await mcp.close(); await closer.close(); });
  const card = async () => (await ask("GET", "kuvo/sessions/ses_browser/asks")).json?.asks?.[0];

  for (const [tool, args] of [["browser_ask_user", () => ({ instruction: "Approve it" })], ["browser_ask_code", page => ({ index: indexOf(page, /<input/), prompt: "The code" })]]) {
    const page = said(await mcp.call("browser_new_tab", { url: `http://localhost:${server.address().port}/` }));
    const waiting = mcp.call(tool, args(page));
    const shown = await Promise.race([until(card, `No card for ${tool}`, 20000), waiting.then(told => assert.fail(JSON.stringify(told)))]);
    const asked = JSON.parse(fs.readFileSync(path.join(box.home, "run", "browser-asks.json"), "utf8")).asks[0];
    assert.ok(asked.targetId);
    assert.equal(shown.shown.page, asked.targetId);
    assert.equal(shown.shown.about, "page");
    const tab = Number(/\[(\d+)\].*Check/.exec(said(await closer.call("browser_tabs")))[1]);
    said(await closer.call("browser_tabs", { action: "close", tab }));
    const told = await waiting;
    assert.match(JSON.stringify(told.content), /The page was closed while the user answered/);
    assert.equal(await card(), undefined);
  }
});
