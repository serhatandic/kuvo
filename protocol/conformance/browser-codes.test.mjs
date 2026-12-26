// The user's one-time code typed into a page: one field, a box for each digit, pages that move on,
// format or take it by themselves. Whole or not at all, and never told to the agent.
//
// Real: the box, its tool program, Chrome (KUVO_CONFORMANCE_CHROME_BUILD). The pages are made up.
import assert from "node:assert/strict";
import { once } from "node:events";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import zlib from "node:zlib";
import { test } from "node:test";
import { until } from "./adapter.mjs";
import { bench as benchOf } from "./bench.mjs";
import { browserMcp, indexOf, said } from "./browser-mcp.mjs";

const chrome = process.env.KUVO_CONFORMANCE_CHROME_BUILD;
const CODE = "7391468205";
const box = "style='width:40px;height:40px' ";
const boxes = (count, more = "maxlength=1") => Array.from({ length: count }, (_, at) => `<input class=d aria-label="Digit ${at + 1}" ${more} ${box}>`).join("");
/** Goes to the next box once one has its digit. */
const moves = (how = "next.focus()") => `<script>
  const all = [...document.querySelectorAll(".d")];
  all.forEach((field, at) => field.addEventListener("input", () => { const next = all[at + 1]; if (field.value && next) { ${how} } }));
</script>`;
/** As React keeps a field it controls: only an event that changed what it last saw counts, and then
 * it's written again from the page's own state. */
const controlled = `<script>
  const state = [], own = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
  document.querySelectorAll(".d").forEach((field, at, all) => {
    let seen = "";
    Object.defineProperty(field, "value", { configurable: true, get() { return own.get.call(this); }, set(value) { seen = value; own.set.call(this, value); } });
    field.addEventListener("input", () => {
      const now = own.get.call(field);
      if (now !== seen) { state[at] = now.slice(-1); if (now) all[at + 1]?.focus(); }
      const show = state[at] ?? ""; seen = show; own.set.call(field, show); field.setAttribute("value", show);
    });
  });
  window.code = () => state.join("");
</script>`;

/** What's on the page, the code's length, and how it goes. */
const pages = {
  "one field": ["<input class=d name=code autocomplete=one-time-code maxlength=6>", 6],
  "one field of numbers, already filled": ["<input class=d type=number value=11 style='width:200px'>", 6],
  "four boxes that move on": [boxes(4) + moves(), 4],
  "six boxes that move on": [boxes(6) + moves(), 6],
  "eight boxes that move on, in two halves": [`<div>${boxes(4)}</div>-<div>${boxes(4)}</div>` + moves(), 8],
  "boxes that move on a moment later": [boxes(6) + moves("setTimeout(() => next.focus(), 60)"), 6],
  "boxes that don't move on": [boxes(6), 6],
  "boxes that take more than one character": [boxes(6, "maxlength=6 inputmode=numeric") + moves(), 6],
  "boxes that open one after another": [boxes(6) + `<script>document.querySelectorAll(".d").forEach((field, at) => { field.disabled = at > 0; })</script>` + moves("next.disabled = false; next.focus()"), 6],
  "boxes that take a paste, and only what a person does": [boxes(6) + `<script>
    document.querySelectorAll(".d").forEach((field, at, all) => {
      field.addEventListener("paste", event => { event.preventDefault(); [...event.clipboardData.getData("text")].forEach((digit, n) => { if (all[n]) all[n].value = digit; }); });
      field.addEventListener("input", event => { if (!event.isTrusted) field.value = ""; else all[at + 1]?.focus(); });
    });</script>`, 6],
  "boxes that listen to the keys themselves": [boxes(6) + `<script>
    document.querySelectorAll(".d").forEach((field, at, all) => field.addEventListener("keydown", event => {
      if (!/^\\d$/.test(event.key)) return; event.preventDefault(); field.value = event.key; all[at + 1]?.focus();
    }));</script>`, 6],
  "boxes React controls": [boxes(6) + controlled, 6],
  "a field React controls": [`<input class=d maxlength=6 style='width:200px'>` + controlled.replace(".slice(-1)", ""), 6],
  "a field that groups the digits": [`<input class=d style='width:200px'><script>document.querySelector(".d").addEventListener("input", event => { event.target.value = event.target.value.replace(/\\D/g, "").replace(/(\\d{3})(?=\\d)/, "$1 - "); });</script>`, 6],
  "boxes read from right to left": [`<script>document.documentElement.dir = "rtl"</script>` + boxes(6) + moves(), 6],
  "boxes in parts of their own": [`<div id=parts></div><script>
    for (let at = 0; at < 6; at++) { const part = document.createElement("div"); part.style.display = "inline-block"; parts.append(part);
      part.attachShadow({ mode: "open" }).innerHTML = "<input maxlength=1 ${box.replaceAll("'", "")}>".replace("width:40px;height:40px", "'width:40px;height:40px'"); }
    const all = [...parts.children].map(part => part.shadowRoot.firstChild);
    all.forEach((field, at) => field.addEventListener("input", () => all[at + 1]?.focus()));
    window.code = () => all.map(field => field.value).join("");</script>`, 6],
  "one field drawn as boxes": [`<div style="position:relative;width:300px;height:40px"><div id=drawn></div>
    <input class=d maxlength=6 autocomplete=one-time-code style="position:absolute;inset:0;width:300px;height:40px;opacity:0.01"></div><p id=told></p><script>
    document.querySelector(".d").addEventListener("input", event => {
      drawn.innerHTML = [...event.target.value].map(digit => "<span style='display:inline-block;width:40px'>" + digit + "</span>").join("");
      told.textContent = "You typed " + event.target.value; });</script>`, 6],
};

const reply = { whole: /^Typed the code: all of it is in/, taken: /^Typed the whole code .* the page took it by itself/, unfit: /nothing was typed\. Ask for it again/ };

test("a code goes into any page's field as if typed there", { timeout: 300000, skip: !chrome && "Set KUVO_CONFORMANCE_CHROME_BUILD to a Chrome for Testing build." }, async t => {
  let html = "", next = "";
  const got = [];
  const server = http.createServer((req, res) => {
    const at = new URL(req.url, "http://localhost");
    if (at.pathname === "/report") { got.push(Object.fromEntries(at.searchParams)); return res.writeHead(204).end(); }
    res.writeHead(200, { "content-type": "text/html" });
    if (at.pathname !== "/") { if (at.pathname === "/in") got.push({ sent: at.searchParams.get("code") }); return res.end(next || "<!doctype html><title>In</title><p>Welcome in</p>"); }
    res.end(`<!doctype html><meta charset=utf-8><title>Code</title><p>Enter the code</p><form action=/in>${html}<input id=other aria-label="Another email" style="width:200px"></form><button onclick="report()">Report</button><script>
      function report() { fetch("/report?" + new URLSearchParams({ other: other.value,
        code: window.code ? code() : [...document.querySelectorAll(".d")].map(field => field.value).join("") })); }</script>`);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => server.close());
  const { computer } = await benchOf(t, { agents: true });
  const computer1 = await computer("Codes", undefined, () => ({ KUVO_BROWSER_IDLE: "60" }));
  const directory = path.join(computer1.home, "work");
  fs.mkdirSync(directory, { recursive: true });
  computer1.agents.seed("ses_browser", { title: "Browser", directory });
  fs.mkdirSync(path.join(computer1.home, "browser"), { recursive: true });
  fs.symlinkSync(fs.realpathSync(chrome), path.join(computer1.home, "browser", "current"), "junction");
  const ask = computer1.connect(await computer1.start().ready());
  await ask("GET", "kuvo/info");
  const mcp = await browserMcp(computer1);
  t.after(() => mcp.close());

  /** What the agent is told once the user gave `code` for this page. */
  async function give(page, code, field = /<input/) {
    html = page;
    got.length = 0;
    const shown = said(await mcp.call("browser_navigate", { url: `http://localhost:${server.address().port}/` }));
    const call = mcp.call("browser_ask_code", { index: indexOf(shown, field), prompt: "The code" });
    const card = await until(async () => (await ask("GET", "kuvo/asks")).json?.asks?.find(each => each.kind === "code"), "No card", 20000);
    assert.equal((await ask("POST", `kuvo/asks/${card.id}`, { answer: "code", code })).status, 200);
    return said(await call);
  }
  async function reported() {
    got.length = 0;
    said(await mcp.call("browser_click", { index: indexOf(said(await mcp.call("browser_snapshot")), /Report/) }));
    return until(() => got[0], "The page never said what it has", 10000);
  }
  /** Nothing an agent can read has the code, or its digits where the page shows them. */
  async function secret(told, code) {
    const digits = new RegExp([...code].join("[^\\p{L}\\p{N}]{0,12}"), "u");
    for (const words of [told, said(await mcp.call("browser_snapshot")), said(await mcp.call("browser_text"))]) {
      assert.doesNotMatch(words, digits);
      assert.doesNotMatch(words, /value="\d/);
      assert.doesNotMatch(words, /^\d$/m, words);
    }
  }

  for (const [what, [page, length]] of Object.entries(pages)) await t.test(what, async () => {
    const code = CODE.slice(0, length);
    const told = await give(page, code);
    assert.match(told, reply.whole, told);
    await secret(told, code);
    const has = await reported();
    assert.equal(has.code.replace(/\D/g, ""), code);
    assert.equal(has.other, "");
  });

  await t.test("a code given with a space in it, from its third box", async () => {
    const told = await give(boxes(6) + moves(), "739 146", /Digit 3/);
    assert.match(told, reply.whole, told);
    assert.equal((await reported()).code, "739146");
  });

  await t.test("a page that sends it by itself", async () => {
    const told = await give(`<input class=d name=code maxlength=6><script>document.querySelector(".d").addEventListener("input", event => { if (event.target.value.length === 6) event.target.form.requestSubmit(); });</script>`, "739146");
    assert.match(told, reply.taken, told);
    assert.deepEqual(got.filter(each => "sent" in each), [{ sent: "739146" }]);
    for (const words of [told, said(await mcp.call("browser_tabs")), said(await mcp.call("browser_snapshot"))]) assert.doesNotMatch(words, /739146/, words);
  });

  // A picture and a PDF of a page that shows one code are those of one that shows another: blank
  // where it is.
  const sends = (length = 6) => `<input class=d name=code maxlength=${length}><script>document.querySelector(".d").addEventListener("input", event => { if (event.target.value.length === ${length}) event.target.form.requestSubmit(); });</script>`;
  const pdf = path.join(directory, "page.pdf");
  /** Its picture, once its PDF was made too. */
  const pictured = async () => {
    fs.rmSync(pdf, { force: true });
    said(await mcp.call("browser_save_pdf", { path: pdf }));
    return (await mcp.call("browser_screenshot")).content.find(part => part.type === "image").data;
  };
  await t.test("the next page's picture and PDF don't show it", async () => {
    const looks = async (code, shape) => {
      next = "<!doctype html><title>In</title><style>* { font: 30px monospace }</style>" + shape(code);
      await give(sends(), code);
      const picture = await pictured();
      const drawn = [...fs.readFileSync(pdf).toString("latin1").matchAll(/stream\r?\n([\s\S]*?)\r?\nendstream/g)]
        .map(([, bytes]) => { try { return zlib.inflateSync(Buffer.from(bytes, "latin1"), { finishFlush: zlib.constants.Z_SYNC_FLUSH }).toString("latin1"); } catch { return ""; } });
      return { picture, pdf: drawn.filter(each => /\bBT\b|\bcm\b/.test(each)).join() };
    };
    const shapes = {
      "in a sentence": code => `<p>You entered <b>${code.slice(0, 3)} ${code.slice(3)}</b></p>`,
      "in a field": code => `<input value="${code}">`,
      "right in the page": code => `You entered ${code}`,
    };
    for (const [where, shape] of Object.entries(shapes)) {
      const [one, other] = [await looks("739146", shape), await looks("204863", shape)];
      assert.ok(one.picture === other.picture, `${where}: the picture shows it`);
      assert.ok(one.pdf === other.pdf, `${where}: the PDF shows it`);
    }
    // (Told apart where it isn't hidden.)
    const [one, other] = [await looks("739146", () => "<p>111111</p>"), await looks("204863", () => "<p>222222</p>")];
    assert.ok(one.picture !== other.picture && one.pdf !== other.pdf);
    next = "";
  });

  // The page says what of Kuvo's it ever saw in itself, and what's still there.
  const watches = words => `<!doctype html><meta charset=utf-8><title>In</title>${words}<button onclick="report()">Report</button><script>
    const seen = new Set();
    new MutationObserver(all => { for (const each of all) for (const name of [each.attributeName, ...[...each.addedNodes].map(node => node.id)]) if (/kuvo/.test(name)) seen.add(name); })
      .observe(document, { attributes: true, childList: true, subtree: true });
    function report() { fetch("/report?" + new URLSearchParams({ seen: [...seen].join(), left: [...document.querySelectorAll("*")].flatMap(each => [each.id, ...each.getAttributeNames()]).filter(name => /kuvo/.test(name)).join() })); }</script>`;

  await t.test("a page of another site can't tell which code it was", async () => {
    await give(sends(), "739146");
    next = watches("<p>317520</p><p>739146</p><p>581170</p><input value=739146>");
    said(await mcp.call("browser_navigate", { url: `http://127.0.0.1:${server.address().port}/other` }));
    await pictured();
    for (const words of [said(await mcp.call("browser_text")), said(await mcp.call("browser_snapshot"))]) {
      assert.doesNotMatch(words, /739146/);
      assert.match(words, /317520[^]*581170/);
    }
    assert.deepEqual(await reported(), { seen: "", left: "" });
    next = "";
  });

  await t.test("after a picture, the page has no mark left and its words are all read", async () => {
    next = watches("<p>Order 739146 ships on Tuesday</p>");
    await give(sends(), "739146");
    await pictured();
    assert.match(said(await mcp.call("browser_snapshot")), /Order ••• ships on Tuesday/);
    assert.equal((await reported()).left, "");
    next = "";
  });

  await t.test("numbers in neighbouring cells aren't the code they'd make together", async () => {
    next = "<!doctype html><title>In</title><table border=1><tr><td>12</td><td>34</td></tr></table>";
    await give(sends(4), "5678");
    const plain = await pictured();
    await give(sends(4), "1234");
    assert.ok(await pictured() === plain, "The picture hides them");
    assert.match(said(await mcp.call("browser_text")), /12\s+34/);
    assert.match(said(await mcp.call("browser_snapshot")), /12\s+34/);
    next = "";
  });

  await t.test("it never sends the page itself", async () => {
    await give(`<input class=d name=code maxlength=6>`, "739146");
    assert.deepEqual(got, []);
  });

  await t.test("a code of another length than the boxes, or longer than the field: nothing is typed", async () => {
    for (const page of [boxes(6) + moves(), "<input class=d maxlength=4>"]) {
      const told = await give(page, "73914");
      assert.match(told, reply.unfit, told);
      assert.equal((await reported()).code, "");
    }
  });

  await t.test("boxes that go away partway: how much went in is said, and nothing goes elsewhere", async () => {
    const told = await give(`<div id=all>${boxes(6)}</div>` + moves("if (at === 2) { all[0].parentElement.remove(); other.focus(); } else next.focus()"), "739146");
    assert.match(told, /^Only [23] of the code's 6 characters went in .*Don't submit it/, told);
    assert.equal((await reported()).other, "");
  });

  await t.test("a page that keeps the keyboard in another field: nothing goes there", async () => {
    const told = await give(boxes(6) + `<script>addEventListener("focusin", event => { if (event.target.matches(".d")) other.focus(); });</script>`, "739146");
    assert.match(told, /^Only 0 of the code's 6 characters went in/, told);
    assert.deepEqual(await reported(), { code: "", other: "" });
  });
});
