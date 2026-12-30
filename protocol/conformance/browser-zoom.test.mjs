// A page too wide for where it's shown is fitted there, and zooming is the page's own: laid out anew
// and drawn at the display's pixels. Clicks, typing, scrolling and an agent's steps and pictures stay
// right at any zoom, the zoom chosen is kept for its site on this computer, and over the relay a
// page zoomed out sends no more than at 100%.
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
import { hasWire, relayDesktop } from "./paired.mjs";

const chrome = process.env.KUVO_CONFORMANCE_CHROME_BUILD;
const cases = { timeout: 120000, skip: !chrome && "Set KUVO_CONFORMANCE_CHROME_BUILD to a Chrome for Testing build." };

const rows = Array.from({ length: 60 }, (_, i) => `<tr><td>☆<td><b>Sender ${i}</b><td>Subject line number ${i} about the quarterly plan, and the first words of the message, which go on for a while<td>Dec ${1 + i % 30}`).join("");
const inbox = (style = "") => `<!doctype html><meta charset=utf-8><title>Inbox</title><style>body{margin:0;font:14px Arial;min-width:1000px}
  header{height:40px;background:#dde}td{padding:8px;white-space:nowrap}table{width:100%}${style}</style>
  <header><input aria-label=Search style="position:absolute;left:12px;top:8px;width:200px"><button style="position:absolute;right:12px;top:8px;width:90px">Compose</button></header><table>${rows}</table>
  <script>const say = () => document.title = [document.querySelector("button").dataset.pressed || "", document.querySelector("input").value, Math.round(scrollY)].join("|");
  document.querySelector("button").onmouseenter = () => { if (document.querySelector("input").value === "plan") document.title = "Over Compose"; };
  document.querySelector("button").onclick = e => { e.target.dataset.pressed = Math.round(innerWidth - e.clientX); say(); }; oninput = say; onscroll = say;</script>`;
const pages = {
  "/inbox": inbox(),
  // An app that hides what doesn't fit, as mail and chat apps do, and builds itself after it loads.
  "/app": inbox("html,body{height:100%;overflow:hidden}").replace("<body>", "").replace("</style>", "</style><script>document.documentElement.hidden=false</script>"),
  "/notes": `<!doctype html><title>Notes</title><style>body{margin:0;font:14px Arial}p{margin:0;padding:22px}</style>${Array.from({ length: 80 }, (_, i) => `<p>Note ${i}, a line of its own</p>`).join("")}`,
  // The page itself is late: its content comes this long after it has loaded.
  "/late": `<!doctype html><title>Late</title><body style="margin:0"><p>One moment<script>setTimeout(() => { document.body.innerHTML = "<main style='width:900px;height:600px;background:#eee'>Here</main>"; }, 900);</script>`,
  // These fit, or can't be helped by zooming out.
  "/article": `<!doctype html><meta name=viewport content="width=device-width"><title>Article</title><p>${"Words that wrap. ".repeat(200)}`,
  "/drawer": `<!doctype html><title>Drawer</title><style>body{margin:0;overflow-x:hidden;position:relative}aside{position:absolute;left:100%;top:0;width:300px;height:700px;background:#ddd}</style><p>Words</p><div style="height:600px"></div><aside>Menu</aside>`,
  "/spills": `<!doctype html><title>Spills</title><body style="margin:0"><div style="width:120vw;height:600px;background:#eee">Wide</div>`,
};

/** A computer with a browser, a conversation, and the pages at two sites. */
async function opened(t, extra = {}) {
  const server = http.createServer((req, res) => {
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(pages[req.url] ?? extra[req.url] ?? "<!doctype html><title>None</title>");
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => { server.closeAllConnections(); server.close(); });
  const { computer, relay } = await benchOf(t, { agents: true });
  const box = await computer("Zooms", undefined, () => ({ KUVO_BROWSER_IDLE: "60" }));
  const directory = path.join(box.home, "work");
  fs.mkdirSync(directory, { recursive: true });
  box.agents.seed("ses_browser", { title: "Browser", directory });
  fs.mkdirSync(path.join(box.home, "browser"), { recursive: true });
  fs.symlinkSync(fs.realpathSync(chrome), path.join(box.home, "browser", "current"), "junction");
  const port = server.address().port;
  return { box, relay, here: `http://127.0.0.1:${port}`, there: `http://localhost:${port}` };
}

/** A viewer, with what it was last told of each page. */
async function viewer(t, record) {
  const view = await openView(record, true);
  t.after(() => view.close());
  let next = 0;
  const ask = async (method, params) => {
    const id = ++next;
    view.send({ id, method, params });
    const { result, error } = await view.until(message => message.id === id);
    if (error) throw new Error(error.message);
    return result;
  };
  const title = async wanted => view.until(message => message.method === "Kuvo.pages" && message.params.pages.some(page => page.title === wanted));
  const zoomed = percent => view.until(message => message.method === "Kuvo.viewport" && message.params.percent === percent).then(message => message.params);
  const picture = async (width, height) => {
    const came = [];
    for (;;) {
      const { binary } = await view.until(message => message.binary).catch(() => assert.fail(`No picture came ${width} by ${height}, only ${came.join(", ")}.`));
      const at = 4 + binary.readUInt32BE();
      const { params } = JSON.parse(binary.subarray(4, at));
      view.send({ method: "Kuvo.frameAck", params: { frameId: params.frameId } });
      if (params.width === width && params.height === height) return params;
      came.push(`${params.width} by ${params.height}`);
    }
  };
  const active = async () => (await ask("Kuvo.pages")).active;
  return { view, ask, title, zoomed, picture, active };
}

// How long nothing may change: a page left as it is says so by staying that way.
const quiet = ms => new Promise(resolve => setTimeout(resolve, ms));

test("a page wider than its place is fitted there, and what's done in it lands", cases, async t => {
  const { box, here } = await opened(t);
  const record = await box.start().ready();
  await box.connect(record)("GET", "kuvo/info");
  const mcp = await browserMcp(box);
  t.after(() => mcp.close());
  const { view, ask, title, zoomed, picture, active } = await viewer(t, record);
  said(await mcp.call("browser_navigate", { url: here + "/article" }));
  const targetId = await active();
  const place = { targetId, width: 600, height: 760, scale: 2 };
  await ask("Kuvo.view", place);
  await picture(1200, 1520);
  for (const page of ["/inbox", "/app"]) {
    await ask("Kuvo.go", { targetId, input: here + page });
    const fitted = await zoomed(60);
    assert.deepEqual([fitted.width, fitted.height, fitted.scale, fitted.chosen], [1000, 1266, 1.2, false]);
    await picture(1200, 1520);

    // The person's: the button at the far right, by the page's own pixels, typing and the wheel.
    const mouse = (type, x, y) => ask("Kuvo.input", { targetId, kind: "mouse", type, x, y, button: "left", clickCount: 1 });
    for (const type of ["mousePressed", "mouseReleased"]) await mouse(type, 950, 20);
    await title("50||0");
    for (const type of ["mousePressed", "mouseReleased"]) await mouse(type, 100, 20);
    await ask("Kuvo.input", { targetId, kind: "text", text: "plan" });
    await title("50|plan|0");
    if (page === "/inbox") {
      await ask("Kuvo.input", { targetId, kind: "wheel", x: 500, y: 600, deltaX: 0, deltaY: 240 });
      await title("50|plan|240");
      await ask("Kuvo.input", { targetId, kind: "wheel", x: 500, y: 600, deltaX: 0, deltaY: -240 });
      await title("50|plan|0");
    }

    // The agent's: by number, and its picture shows the page whole.
    const compose = indexOf(said(await mcp.call("browser_snapshot")), /Compose/);
    said(await mcp.call("browser_hover", { index: compose }));
    await title("Over Compose");
    said(await mcp.call("browser_click", { index: compose }));
    await title("1000|plan|0");
    const shot = (await mcp.call("browser_screenshot")).content.find(part => part.type === "image");
    const png = Buffer.from(shot.data, "base64");
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [1000, 1266]);
  }

  // The panel dragged wider: up to 100% as there's room, and no further.
  for (const [width, percent] of [[800, 80], [1100, 100], [600, 60]]) {
    await ask("Kuvo.view", { ...place, width });
    assert.equal((await zoomed(percent)).chosen, false);
  }
  // One that finds its width late.
  await ask("Kuvo.go", { targetId, input: here + "/late" });
  await zoomed(100);
  assert.equal((await zoomed(66)).width, 909);

  // A page that fits, one with a drawer beside it and one that only grows with its place stay as they are.
  for (const page of ["/article", "/drawer", "/spills"]) {
    const fits = () => { let said = 0; view.has(message => { said += message.method === "Kuvo.viewport" && message.params.percent < 100; return false; }); return said; };
    const before = fits();
    await ask("Kuvo.go", { targetId, input: here + page });
    await quiet(2500);
    if (page !== "/spills") assert.equal(fits(), before, page);
    said(await mcp.call("browser_snapshot"));
    const shot = (await mcp.call("browser_screenshot")).content.find(part => part.type === "image");
    assert.equal(Buffer.from(shot.data, "base64").readUInt32BE(16), 600, page);
  }
});

test("the agent screenshot and tab preview clip the scrolled viewport at 50% and 200% zoom", cases, async t => {
  // Only this viewport has all four colours. The strip on the right is 100 CSS pixels wide.
  const extra = { "/colours": `<!doctype html><style>
    body{margin:0;width:4000px;height:4000px}
    main{position:absolute;left:200px;top:300px;width:100vw;height:100vh;background:linear-gradient(lime 50%,blue 50%)}
    aside{position:absolute;right:0;width:100px;height:100%;background:linear-gradient(red 50%,yellow 50%)}
    </style><main><aside></aside></main><script>
    onload = () => scrollTo(200,300);
    onscroll = onresize = () => document.title = [innerWidth,innerHeight,scrollX,scrollY].join(",");
    </script>` };
  const { box, here } = await opened(t, extra);
  const record = await box.start().ready();
  await box.connect(record)("GET", "kuvo/info");
  const mcp = await browserMcp(box);
  t.after(() => mcp.close());
  const { view, ask, title, active } = await viewer(t, record);
  const url = here + "/colours";
  said(await mcp.call("browser_navigate", { url }));
  const targetId = await active();
  await ask("Kuvo.view", { targetId, width: 600, height: 450, scale: 2 });
  const pictures = [];
  for (const [to, width, height] of [["out", 1200, 900], ["in", 300, 225]]) {
    await ask("Kuvo.zoom", { targetId, to: "actual" });
    for (let i = 0; i < 5; i++) await ask("Kuvo.zoom", { targetId, to });
    await title([width, height, 200, 300].join(","));
    const shot = (await mcp.call("browser_screenshot")).content.find(part => part.type === "image");
    const { preview } = await ask("Kuvo.preview", { targetId, url });
    assert.ok(shot?.data && preview.data);
    pictures.push("data:image/png;base64," + shot.data, "data:image/jpeg;base64," + preview.data);
  }
  // Decode both formats in the test browser. Check the edges and the width of the strip.
  extra["/inspect"] = `<!doctype html><script>
    async function inspect(src) {
      const img = new Image(); img.src = src; await img.decode();
      const canvas = document.createElement("canvas");
      const w = canvas.width = img.width, h = canvas.height = img.height;
      const ctx = canvas.getContext("2d"); ctx.drawImage(img, 0, 0);
      const colour = (x,y) => Array.from(ctx.getImageData(x,y,1,1).data.slice(0,3), n => Math.round(n/255)).join("");
      const row = ctx.getImageData(0, 6, w, 1).data;
      let red = 0;
      for (let i = 0; i < row.length; i += 4) if (row[i] > 180 && row[i+1] < 60) red++;
      return [w,h,colour(6,6),colour(w-6,6),colour(6,h-6),colour(w-6,h-6),red];
    }
    Promise.all(${JSON.stringify(pictures)}.map(inspect)).then(results => document.title = JSON.stringify(results));
  </script>`;
  await ask("Kuvo.go", { targetId, input: here + "/inspect" });
  const result = await view.until(m => m.method === "Kuvo.pages" && m.params.pages.some(p => p.title.startsWith("[[")));
  const decoded = JSON.parse(result.params.pages.find(p => p.targetId === targetId).title);
  const sizes = [[1200,900,100], [512,384,43], [300,225,100], [512,384,171]];
  for (const [i, [w,h,red]] of sizes.entries()) {
    assert.deepEqual(decoded[i].slice(0,6), [w,h,"010","100","001","110"]);
    assert.ok(Math.abs(decoded[i][6] - red) <= 2, JSON.stringify(decoded[i]));
  }
});

test("a zoom is kept for its site on this computer, and always wins over fitting", cases, async t => {
  const { box, here, there } = await opened(t);
  let running = box.start();
  let { view, ask, zoomed, active } = await viewer(t, await running.ready());
  let targetId = await active();
  const show = () => ask("Kuvo.view", { targetId, width: 600, height: 760, scale: 2 });
  const go = input => ask("Kuvo.go", { targetId, input });
  const zoom = to => ask("Kuvo.zoom", { targetId, to });
  const kept = () => fs.existsSync(path.join(box.home, "browser/zoom")) ? fs.readdirSync(path.join(box.home, "browser/zoom")) : [];
  await show();
  await go(here + "/inbox");
  await zoomed(60);
  assert.deepEqual(kept(), [], "Fitting isn't a choice to keep.");

  await zoom("in");
  assert.deepEqual([(await zoomed(67)).chosen, kept()], [true, ["site-127.0.0.1.json"]]);
  await zoom("in");
  await zoomed(75);
  // Another site isn't touched, and this one is as it was left.
  await go(there + "/article");
  await zoomed(100);
  await go(here + "/article");
  assert.equal((await zoomed(75)).chosen, true);
  await assert.rejects(zoom("sideways"));

  // After the computer restarts too.
  await view.close();
  await running.stop();
  running = box.start();
  ({ view, ask, zoomed, active } = await viewer(t, await running.ready()));
  targetId = await active();
  await show();
  await go(here + "/inbox");
  assert.equal((await zoomed(75)).chosen, true);

  // Actual size is a choice as well: it stays at 100%, cut off or not. Fit takes the choice back.
  await zoom("actual");
  assert.equal((await zoomed(100)).chosen, true);
  const sizes = () => { let said = 0; view.has(message => { said += message.method === "Kuvo.viewport"; return false; }); return said; };
  const before = sizes();
  await quiet(1800);
  assert.equal(sizes(), before);
  await zoom("fit");
  assert.equal((await zoomed(60)).chosen, false);
  assert.deepEqual(kept(), []);

  // A site forgotten in the history takes its zoom along.
  await zoom("out");
  await zoomed(50);
  const web = box.connect(await running.ready());
  assert.equal((await web("DELETE", "kuvo/browser/history/127.0.0.1")).status, 200);
  assert.deepEqual(kept(), []);
});

test("over the relay a page zoomed out sends no more than at 100%", { ...cases, skip: cases.skip || !hasWire() && "Set KUVO_CONFORMANCE_BRIDGE to the stored signed release." }, async t => {
  const { box, relay, here } = await opened(t);
  const record = await box.start().ready();
  const desktop = await relayDesktop(t, relay, box, box.connect(record), Buffer.alloc(32, 91), 401, "Viewer");
  const socket = await desktop.socket("kuvo/browser/view");
  assert.equal(socket.status, 101);
  t.after(() => socket.close());
  let next = 0;
  const seen = [];
  const send = (method, params, id = ++next) => { socket.send(JSON.stringify({ id, method, params }) + "\n"); return id; };
  async function until(found) {
    for (;;) {
      const message = await socket.next();
      assert.ok(!message.end);
      if (message.binary) {
        const at = 4 + message.binary.readUInt32BE();
        const { params } = JSON.parse(message.binary.subarray(4, at));
        seen.push(message.binary.length);
        send("Kuvo.frameAck", { frameId: params.frameId });
      } else {
        const event = JSON.parse(message.text);
        if (found(event)) return event;
      }
    }
  }
  const ask = async (method, params) => { const id = send(method, params); return (await until(message => message.id === id)).result; };
  const targetId = (await until(message => message.method === "Kuvo.pages" && message.params.pages.length)).params.pages[0].targetId;
  // The page's picture once it's still after `change`.
  async function still(what, change) {
    seen.length = 0;
    await change();
    const end = performance.now() + 1200;
    while (performance.now() < end) { await ask("Kuvo.pages"); await quiet(50); }
    assert.ok(seen.length, `${what}: no picture`);
    return seen.at(-1);
  }
  const more = [], STEPS = [90, 80, 75, 67, 50];
  for (const scale of [1, 2]) {
    await ask("Kuvo.view", { targetId, width: 600, height: 760, scale });
    for (const page of ["/notes", "/inbox"]) {
      await ask("Kuvo.go", { targetId, input: here + page });
      await until(message => message.method === "Kuvo.pages" && message.params.pages.some(open => open.url === here + page && !open.loading));
      const zoom = to => () => ask("Kuvo.zoom", { targetId, to });
      await still(`${page} closer`, zoom("in"));
      const whole = await still(`${page} at 100%`, zoom("actual"));
      let now = 100;
      for (const percent of [90, 75, 50]) {
        const out = await still(`${page} at ${percent}%`, async () => { for (const step of STEPS.filter(step => step < now && step >= percent)) { await zoom("out")(); now = step; } });
        t.diagnostic(`${page} at ${scale}x: ${percent}% ${out} bytes, 100% ${whole}`);
        // (A page full of small text is at the relay's most for one picture already: so it stays.)
        if (out > Math.max(whole, page === "/inbox" ? 60000 : 0)) more.push(`${page}, ${percent}% at ${scale}x: ${out} bytes against ${whole}`);
      }
    }
  }
  assert.deepEqual(more, []);
});
