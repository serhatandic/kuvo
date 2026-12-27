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
import { browserMcp, indexOf, openView, said } from "./browser-mcp.mjs";

const chrome = process.env.KUVO_CONFORMANCE_CHROME_BUILD;

/** A computer with a browser and these conversations, and a page. */
async function opened(t, ...sessions) {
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
  for (const session of sessions) box.agents.seed(session, { title: "Browser", directory });
  fs.mkdirSync(path.join(box.home, "browser"), { recursive: true });
  fs.symlinkSync(fs.realpathSync(chrome), path.join(box.home, "browser", "current"), "junction");
  const record = await box.start().ready();
  const ask = box.connect(record);
  await ask("GET", "kuvo/info");
  return { box, record, ask, url: `http://localhost:${server.address().port}/` };
}

test("a card names the page it's for, and goes when that page is closed", { timeout: 120000, skip: !chrome && "Set KUVO_CONFORMANCE_CHROME_BUILD to a Chrome for Testing build." }, async t => {
  const { box, ask, url } = await opened(t, "ses_browser");
  // One call waits for the user while the other closes the page.
  const [mcp, closer] = [await browserMcp(box), await browserMcp(box)];
  t.after(async () => { await mcp.close(); await closer.close(); });
  const card = async () => (await ask("GET", "kuvo/sessions/ses_browser/asks")).json?.asks?.[0];

  for (const [tool, args] of [["browser_ask_user", () => ({ instruction: "Approve it" })], ["browser_ask_code", page => ({ index: indexOf(page, /<input/), prompt: "The code" })]]) {
    const page = said(await mcp.call("browser_new_tab", { url }));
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

test("an agent shows only a page its conversation has, not the person's or another's at that address", { timeout: 120000, skip: !chrome && "Set KUVO_CONFORMANCE_CHROME_BUILD to a Chrome for Testing build." }, async t => {
  const { box, record, url } = await opened(t, "ses_browser", "ses_other");
  const [mcp, other] = [await browserMcp(box), await browserMcp(box, "ses_other")];
  const view = await openView(record, true);
  t.after(async () => { await view.close(); await mcp.close(); await other.close(); });
  const show = async () => { const told = await mcp.call("show_in_panel", { path: "", url }); return [told.isError === true, told.content[0].text]; };
  const refused = async () => { const [no, why] = await show(); assert.ok(no, why); assert.match(why, /isn't open in this conversation's browser/); };

  view.send({ id: 1, method: "Kuvo.newPanelTab", params: { panel: "", tab: "mine" } });
  const target = (await view.until(message => message.id === 1)).result.targetId;
  assert.ok(target);
  view.send({ id: 2, method: "Kuvo.go", params: { targetId: target, input: url } });
  await view.until(message => message.id === 2);
  await refused();
  said(await other.call("browser_new_tab", { url }));
  await refused();
  // Theirs once they have it on show beside this conversation.
  view.send({ id: 3, method: "Kuvo.view", params: { targetId: target, width: 400, height: 300, session: "ses_browser" } });
  assert.ok((await view.until(message => message.id === 3)).result);
  assert.equal((await show())[0], false);
  view.send({ id: 4, method: "Kuvo.view", params: {} });
  await view.until(message => message.id === 4);
  await refused();
  // Its own.
  said(await mcp.call("browser_new_tab", { url }));
  const [no, said_] = await show();
  assert.equal(no, false, said_);
  assert.match(said_, /don't say it's open/);
});
