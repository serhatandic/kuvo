// Browser preferences cross the real resident route, with no browser process or real profile.
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { write } from "./adapter.mjs";
import { bench as benchOf } from "./bench.mjs";
import { browserMcp, indexOf, said, openView } from "./browser-mcp.mjs";
import { toolDoor } from "./tool-door.mjs";
import { chosen, saveSettings } from "./settings-store.mjs";

// A conversation here as the box keeps one: a coding agent's.
const stableList = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
const downloads = source => source.asked.filter(address => address !== stableList);
const bench = t => benchOf(t, { agents: true });
function conversation(box, fields) {
  box.agents.seed(fields.id, { title: fields.title, directory: fields.directory });
}

test("browser settings keep independent preferences and validate edits", async t => {
  const { computer } = await bench(t);
  const box = await computer("Browser");
  const ask = box.connect(await box.start().ready());
  const initial = await ask("GET", "kuvo/browser/settings");
  assert.equal(initial.status, 200, initial.text);
  assert.deepEqual(initial.json, {
    searchEngine: "google", searchEngines: [
      {id:"google",title:"Google"}, {id:"duckDuckGo",title:"DuckDuckGo"},
      {id:"bing",title:"Bing"}, {id:"brave",title:"Brave Search"},
      {id:"kagi",title:"Kagi"}, {id:"ecosia",title:"Ecosia"},
    ], offersToSave: true, never: [],
  });
  const changes = {searchEngine:"ecosia", offersToSave:false,
    never:["https://Bank.example.com/login", "bank.example.com"]};
  const saved = await ask("PATCH", "kuvo/browser/settings", changes);
  assert.equal(saved.status, 200, saved.text);
  assert.deepEqual(saved.json, {...initial.json, ...changes, never:["bank.example.com"]});
  assert.deepEqual(chosen(box.home,"browser"),
    {searchEngine:"ecosia",offersToSave:false,never:["bank.example.com"]});
  for (const [invalid, message] of [
    [{searchEngine:"altavista"},"The search engine is one of google, duckDuckGo, bing, brave, kagi, ecosia."],
    [{color:"blue"}, 'There\'s no browser setting "color".'],
    [{offersToSave:"false"},"offersToSave is true or false."],
    [{never:["bad host"]},"never is a list of sites, each a host (example.com)."],
  ]) {
    const answer = await ask("PATCH","kuvo/browser/settings",invalid);
    assert.equal(answer.status,400,answer.text);
    assert.equal(answer.json.message,message);
  }
  assert.deepEqual((await ask("GET","kuvo/browser/settings")).json,saved.json);
  const added = await ask("PUT","kuvo/browser/settings/never/new.example");
  assert.equal(added.status,200,added.text);
  assert.deepEqual(added.json.never,["bank.example.com","new.example"]);
  const removed = await ask("DELETE","kuvo/browser/settings/never/bank.example.com");
  assert.equal(removed.status,200,removed.text);
  assert.deepEqual(removed.json.never,["new.example"]);
});

test("browser history folds visits and keeps a site's icon until forgotten", async t => {
  const { computer } = await bench(t);
  const box = await computer("History");
  const folder = path.join(box.home,"browser");
  const { write } = await import("./adapter.mjs");
  const now = Date.now();
  const png = Buffer.from("89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489", "hex");
  const visits = [
    {url:"https://www.example.org/guide",title:"Guide",at:now-3000},
    {url:"https://example.org/",title:"Example",at:now-2000},
    {url:"https://example.org/another",title:"Another",at:now-1000},
    {url:"https://example.org/",icon:png.toString("base64"),at:now},
    {url:"about:blank",title:"Blank",at:now},
    {url:"http://localhost:5173/",title:"http://localhost:5173/",at:now},
  ];
  write(path.join(folder,"visits.jsonl"),visits.map(v=>JSON.stringify(v)).join("\n")+"\n");
  const ask = box.connect(await box.start().ready());
  const history = await ask("GET","kuvo/browser/history");
  assert.equal(history.status,200,history.text);
  assert.deepEqual(history.json,{sites:[
    {host:"example.org",url:"https://example.org/",title:"Example",visits:3,lastVisit:now-1000,icon:true},
    {host:"localhost:5173",url:"http://localhost:5173/",title:"",visits:1,lastVisit:now,icon:false},
  ]});
  assert.ok(!existsSync(path.join(folder,"visits.jsonl")));
  assert.deepEqual((await ask("GET","kuvo/browser/history")).json,history.json);
  const icon = await ask("GET","kuvo/browser/icons/example.org");
  assert.equal(icon.status,200,icon.text);
  assert.deepEqual(readFileSync(path.join(folder,"icons","example.org")),png);
  const forget = await ask("DELETE","kuvo/browser/history/example.org");
  assert.equal(forget.status,200,forget.text);
  assert.deepEqual(forget.json,{sites:[history.json.sites[1]]});
  assert.equal((await ask("GET","kuvo/browser/icons/example.org")).status,404);
  const clear = await ask("DELETE","kuvo/browser/history");
  assert.equal(clear.status,200,clear.text);
  assert.deepEqual(clear.json,{sites:[]});
  assert.ok(!existsSync(path.join(folder,"history.json")));
});

test("show tools say what they showed without opening the browser", async t => {
  const { computer } = await bench(t);
  const box = await computer("Show");
  const { write } = await import("./adapter.mjs");
  const folder = path.join(box.home,"work");
  const file = path.join(folder,"report.txt");
  write(file,"a report");
  conversation(box,{id:"ses_show",title:"Show",directory:folder});
  const ask = box.connect(await box.start().ready());
  async function tool(name,args,inView) {
    const reply = await ask("POST","kuvo/agent-tools",{name,arguments:args,session:"ses_show",inView});
    assert.equal(reply.status,200,reply.text);
    return reply.json;
  }
  assert.deepEqual(await tool("show_file",{path:file}),{text:`Shown in the conversation: the file ${file}.`,isError:false});
  assert.deepEqual(await tool("show_file",{path:folder}),{text:`${folder} is a folder: show a file in it, or the folder with show_in_panel.`,isError:true});
  assert.deepEqual(await tool("show_in_panel",{path:"report.txt"}),{text:`Give the full path: ${file}`,isError:true});
  assert.deepEqual(await tool("show_in_panel",{path:file},true),{text:`Shown: the file ${file} is open in Kuvo's side panel, beside this conversation.`,isError:false});
  assert.deepEqual(await tool("show_in_panel",{path:folder},false),{text:`Kept for later: the folder ${folder} opens in Kuvo's side panel when the user comes back to this conversation. They're in another one right now, so don't say it's open.`,isError:false});
  assert.deepEqual(await tool("mark_final",{path:file}),{text:`Marked final: ${file}. It's kept at the top of what you made, for the user.`,isError:false});
  assert.deepEqual(await tool("show_widget",{html:"<p>Report</p>"}),{text:"Kuvo can’t show widgets in this conversation. Reply with text or use show_file for a file.",isError:true});
  assert.deepEqual(await tool("show_widget",{html:" "}),{text:"Kuvo can’t show widgets in this conversation. Reply with text or use show_file for a file.",isError:true});
  assert.ok(!existsSync(path.join(box.home,"run","browser.pid")));
});

test("the tool server lists browser and show tools and answers an attributed show call", { timeout: 30000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Tools");
  const { boxBinary, launch, write } = await import("./adapter.mjs");
  const { createInterface } = await import("node:readline");
  const binary = boxBinary();
  const folder = path.join(box.home,"work");
  const file = path.join(folder,"report.txt");
  write(file,"a report");
  conversation(box,{id:"ses_show",title:"Show",directory:folder});
  const resident = box.connect(await box.start().ready());
  assert.equal((await resident("GET","kuvo/info")).status,200);
  let client;
  client = launch(binary.file,["mcp"],{...box.env,KUVO_HOME:box.home,...toolDoor(box.home,"@engine"),KUVO_TOOL_TIMEOUT:"960000"},box.home,"pipe");
  t.after(()=>client.stop());
  const lines = createInterface({input:client.child.stdout})[Symbol.asyncIterator]();
  let id = 0;
  async function ask(method,params={}) {
    client.child.stdin.write(JSON.stringify({jsonrpc:"2.0",id:++id,method,params})+"\n");
    const answer = await lines.next();
    assert.ok(!answer.done,client.log());
    const message = JSON.parse(answer.value);
    assert.equal(message.id,id,answer.value);
    assert.ok(message.result,answer.value);
    return message.result;
  }
  const started = await ask("initialize",{protocolVersion:"2025-06-18"});
  assert.equal(started.serverInfo.name,"kuvo");
  assert.equal(started.protocolVersion,"2025-06-18");
  const {tools} = await ask("tools/list");
  for (const name of ["find_tools","call_tool"]) assert.ok(tools.some(t=>t.name===name),`Missing ${name}`);
  // (The rest aren't listed: find_tools describes them.)
  for (const query of ["browser_navigate browser_snapshot browser_click browser_ask_code","show_file show_in_panel mark_final list_agents"]) {
    const found = await ask("tools/call",{name:"find_tools",arguments:{query}});
    const described = JSON.parse(found.content[0].text.split("\n")[0]);
    for (const name of query.split(" ")) {
      const tool = described.find(t=>t.name===name);
      assert.ok(tool,`Missing ${name}`);
      assert.equal(tool.inputSchema.type,"object");
    }
  }
  // Older tool lists may still name show_widget.
  assert.equal(tools.some(t=>t.name==="show_widget"),false,"show_widget offered");
  const shown = await ask("tools/call",{name:"show_in_panel",arguments:{path:"report.txt"},_meta:{"ai.opencode/sessionID":"ses_show"}});
  assert.deepEqual(shown,{content:[{type:"text",text:`Give the full path: ${file}`}],isError:true});
  assert.ok(!existsSync(path.join(box.home,"run","browser.pid")));
  client.child.stdin.end();
  await client.exited;
});

// A pinned browser source fixture.
async function installation(t, answer = null) {
  const {makeZip,makeRpm,served,startSource}=await import("./stand-ins/browser-source-stand-in.mjs");
  const fs=await import("node:fs");
  const {write,until}=await import("./adapter.mjs");
  const arch=process.arch==="arm64"?"aarch64":"x86_64";
  const windows=process.platform==="win32";
  const zip=makeZip([{name:windows?"chrome-win64/chrome.exe":"chrome-linux64/chrome",data:"#!/bin/sh\nexit 99\n",mode:0o755,deflate:true},{name:windows?"chrome-win64/LICENSE":"chrome-linux64/LICENSE",data:"chrome"}]);
  let pins,files;
  if(windows){
    const {createHash}=await import("node:crypto");
    const url="https://storage.googleapis.com/chrome-for-testing-public/155.0.0.1/win64/chrome-win64.zip";
    pins={win32:{chromium:{version:"155.0.0.1",x86_64:{url,size:zip.length,sha256:createHash("sha256").update(zip).digest("hex")}}}};
    files=new Map([[url,zip]]);
  }else{
    const rpm=makeRpm([{name:"./usr/lib64/libexample.so.1.0",data:"library"},{name:"./usr/lib64/libexample.so.1",link:"libexample.so.1.0"},{name:"./usr/share/fonts/example/Example.ttf",data:"font"},{name:"./usr/share/licenses/example/COPYING",data:"license"},{name:"./usr/bin/example",data:"not needed"}]);
    ({pins,files}=served({linux:{version:"155.0.0.1",aarch64:zip,x86_64:zip,packages:{[arch]:[{name:"example",rpm}]}}}));
  }
  const source=answer?await answer(files):await startSource(files);
  t.after(()=>source.close());
  const {computer}=await bench(t);
  const box=await computer("Installer",undefined,folder=>{
    const pin=path.join(folder,"pins.json");write(pin,JSON.stringify(pins));
    return {KUVO_BROWSER_SOURCE:source.url,KUVO_BROWSER_PINS:pin,KUVO_BROWSER_SYSTEM:windows?"win32":"linux"};
  });
  const ask=box.connect(await box.start().ready());
  const state=async()=>{const answer=await ask("GET","kuvo/browser");assert.equal(answer.status,200,answer.text);return answer.json;};
  const ready=()=>until(async()=>{const status=await state();return status.state==="ready"&&status;},"The browser wasn't installed",30000);
  return {box,ask,state,ready,source,fs,zip,until};
}

function installedBuild(fs,browser){
  const current=path.join(browser,"current");
  return process.platform==="win32"?path.join(browser,fs.readFileSync(current,"utf8").trim()):fs.realpathSync(current);
}

test("the pinned browser is checked and prepared without running Chrome, only once",{timeout:60000},async t=>{
  const {box,ask,ready,source,fs}=await installation(t);
  const status=await ready();
  const {lastChecked,...installationStatus}=status;
  assert.deepEqual(installationStatus,{state:"ready",chromium:"155.0.0.1",installed:"155.0.0.1",progress:null,message:null,retryAt:null});
  const browser=path.join(box.home,"browser"),build=installedBuild(fs,browser);
  if(process.platform==="win32"){
    assert.equal(fs.readFileSync(path.join(build,"chrome.exe"),"utf8"),"#!/bin/sh\nexit 99\n");
    assert.ok((await ask("GET","kuvo/info")).json.features.includes("browser.view"));
    const {execFileSync}=await import("node:child_process");
    const acl=target=>execFileSync("powershell.exe",["-NoProfile","-NonInteractive","-Command",
      "(Get-Acl -LiteralPath $env:KUVO_TEST_ACL).Sddl"],{encoding:"utf8",env:{...process.env,KUVO_TEST_ACL:target}});
    for(const capability of [
      "S-1-15-3-1024-3424233489-972189580-2057154623-747635277-1604371224-316187997-3786583170-1043257646",
      "S-1-15-3-1024-2302894289-466761758-1166120688-1039016420-2430351297-4240214049-4028510897-3317428798",
    ]){
      assert.ok(acl(path.join(build,"chrome.exe")).includes(capability),"The sandbox can read the installed executable");
      assert.ok(!acl(browser).includes(capability),"The browser's private folder is not opened to the sandbox");
    }
  }else{
  assert.equal(fs.readFileSync(path.join(build,"lib","libexample.so.1.0"),"utf8"),"library");
  assert.equal(fs.readlinkSync(path.join(build,"lib","libexample.so.1")),"libexample.so.1.0");
  assert.equal(fs.readFileSync(path.join(build,"fonts","Example.ttf"),"utf8"),"font");
  assert.equal(fs.readFileSync(path.join(build,"licenses","example","COPYING"),"utf8"),"license");
  assert.ok(!fs.existsSync(path.join(build,"usr")));
  }
  assert.ok(!fs.existsSync(path.join(browser,"profile")),"Chrome ran during installation");
  assert.ok(!fs.existsSync(path.join(box.home,"run","browser.pid")));
  await Promise.all([ask("POST","kuvo/browser",{}),ask("POST","kuvo/browser",{})]);
  assert.equal(downloads(source).length,process.platform==="win32"?1:2,"Only the pinned downloads");
  assert.equal(installedBuild(fs,browser),build);
});

test("a different checksum is refused before the browser is unpacked",{timeout:60000},async t=>{
  const {startSource}=await import("./stand-ins/browser-source-stand-in.mjs");
  const {box,state,fs,until}=await installation(t,files=>startSource(files,address=>{
    if(!address.endsWith(".zip"))return null;
    const corrupted=Buffer.from(files.get(address));corrupted[0]^=1;
    return {status:200,body:corrupted};
  }));
  const failed=await until(async()=>{const status=await state();return status.state==="failed"&&status;},"The changed archive wasn't refused",30000);
  assert.match(failed.message,/checksum/);
  assert.ok(failed.retryAt>Date.now());
  assert.ok(!fs.existsSync(path.join(box.home,"browser","current")));
  assert.ok(!fs.existsSync(path.join(box.home,"browser","profile")));
});

test("an interrupted download can be asked for again and is published once",{timeout:60000},async t=>{
  const http=await import("node:http");
  const {once}=await import("node:events");
  let ranges=[],zipRequests=0, interrupt;
  const {box,ask,state,ready,fs,until}=await installation(t,async files=>{
    const server=http.createServer((request,response)=>{
      const address=`https://${request.url.slice(1)}`;
      const body=files.get(address);
      if(!body){response.writeHead(404);response.end();return;}
      if(address.endsWith(".zip")){
        zipRequests++;
        if(zipRequests===1){
          response.writeHead(200,{"content-length":body.length});
          response.flushHeaders();
          response.write(body.subarray(0,Math.floor(body.length/2)));
          interrupt=()=>response.destroy();
          return;
        }
        if(request.headers.range){
          ranges.push(request.headers.range);
          const from=Number(/^bytes=(\d+)-$/.exec(request.headers.range)?.[1]);
          response.writeHead(206,{"content-length":body.length-from,"content-range":`bytes ${from}-${body.length-1}/${body.length}`});
          response.end(body.subarray(from));return;
        }
      }
      response.writeHead(200,{"content-length":body.length});response.end(body);
    });
    server.listen(0,"127.0.0.1");await once(server,"listening");
    return {url:`http://127.0.0.1:${server.address().port}`,close:()=>new Promise(resolve=>server.close(resolve))};
  });
  await until(async()=>{const status=await state();return interrupt && status.state==="downloading" && status.progress>0;},"The first part wasn't downloaded",30000);
  await Promise.all([ask("POST","kuvo/browser",{}),ask("POST","kuvo/browser",{})]);
  assert.equal(zipRequests,1,"One setup while a transfer is in progress");
  interrupt();
  await until(async()=>{const status=await state();return status.state==="failed"&&status;},"The partial download wasn't reported",30000);
  assert.equal((await ask("POST","kuvo/browser",{now:true})).status,202);
  assert.equal((await ready()).installed,"155.0.0.1");
  assert.equal(zipRequests,2);
  assert.equal(ranges.length,1,"The second transfer resumed instead of starting over");
  assert.ok(fs.existsSync(path.join(installedBuild(fs,path.join(box.home,"browser")),process.platform==="win32"?"chrome.exe":"chrome")));
});

test("a failed first browser download reports why and observes its retry time",{timeout:60000},async t=>{
  const {startSource}=await import("./stand-ins/browser-source-stand-in.mjs");
  const {ask,state,source,until}=await installation(t,files=>startSource(files,address=>address.endsWith(".zip")?{status:503,body:Buffer.from("fixture offline")}:null));
  const failed=await until(async()=>{const status=await state();return status.state==="failed"&&status.retryAt>Date.now()&&status;},"The download failure was not reported",30000);
  assert.match(failed.message,/download|reach|503/i);
  assert.ok(failed.retryAt>Date.now());
  const count=downloads(source).length;
  await ask("POST","kuvo/browser",{});
  const {lastChecked:beforeCheck,...before}=failed,{lastChecked:afterCheck,...after}=await state();
  assert.deepEqual(after,before);
  assert.equal(downloads(source).length,count,"The download is not retried during backoff");
});

async function webPage(t,requests=[],download, cookies=[]){
  const http=await import("node:http"),{once}=await import("node:events");
  const png=Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+7b4kAAAAASUVORK5CYII=","base64");
  const main=`<!doctype html><meta charset=utf-8><title>Browser fixture</title><link rel=icon href=/favicon.ico><h1>Local browser fixture</h1><button style="position:fixed;left:320px;top:10px;width:100px;height:40px;z-index:9" onclick="confirm('Fixture question')">Ask a question</button><button onclick="document.getElementById('clicked').textContent='Clicked locally'">Click me</button><p id=clicked>Waiting</p><input placeholder="Type here" oninput="document.getElementById('typed').textContent=this.value"><p id=typed>Nothing typed</p><label>Attach <input style="position:fixed;left:20px;top:60px;width:220px;z-index:9" type=file name=attachment onchange="const file=this.files[0];file.text().then(text=>document.getElementById('attached').textContent=file.name+': '+text)"></label><p id=attached>Nothing attached</p><a href=/download>Download example</a><a href=/login>Sign-in fixture</a><div style="height:1800px"></div><p>Bottom of fixture</p>`;
  const login=`<!doctype html><title>Ask fixture</title><h1>Sign-in fixture</h1><button style="position:fixed;left:20px;top:10px;width:120px;height:32px;z-index:9" onclick="navigator.credentials.get({publicKey:{challenge:new Uint8Array(32)}}).catch(e=>document.getElementById('passkey').textContent=e.name)">Use passkey</button><p id=passkey></p><button onclick="navigator.credentials.get({mediation:'conditional',publicKey:{challenge:new Uint8Array(32)}}).catch(e=>document.getElementById('passkey').textContent=e.name)">Look for passkeys quietly</button><label>Username <input autocomplete=username name=username></label><label>Password <input type=password autocomplete=current-password name=password></label><button onclick="document.getElementById('done').textContent='Sign-in entered'">Submit sign-in</button><p id=done></p><label>One-time code <input autocomplete=one-time-code name=code oninput="document.getElementById('codeDone').textContent='Code entered'"></label><p id=codeDone></p>`;
  const server=http.createServer((req,res)=>{requests.push(req.url);if(req.url==="/")cookies.push(req.headers.cookie);if(req.url==="/pictures"){
    res.setHeader("content-type","text/html");
    res.end('<title>Browser fixture</title><h1>Fixture</h1><script>let i=0;function tick(){document.querySelector("h1").textContent="Frame "+i++;requestAnimationFrame(tick)}tick()</script>');
    return;
  }if(req.url==="/once"){
    res.writeHead(200,{"content-type":"text/html","cache-control":"no-store"});
    res.end(requests.filter(path=>path==="/once").length===1
      ? `<!doctype html><title>Receipt</title><button onclick="document.title='Revealed';this.textContent='One-time detail'">Reveal</button>`
      : "<title>Gone</title>Already read");
    return;
  }if(req.url==="/download"){if(download)return download(res);res.writeHead(200,{"content-type":"application/octet-stream","content-disposition":"attachment; filename=example.txt"});res.end("local download");}else if(req.url==="/favicon.ico"){res.writeHead(200,{"content-type":"image/png"});res.end(png);}else{res.writeHead(200,{"content-type":"text/html",...(req.url==="/session"?{"cache-control":"no-store"}:{}),...(req.url==="/cookie"?{"set-cookie":"fixture_login=synthetic; Max-Age=3600; Path=/"}:{})});res.end(req.url==="/session"?`<!doctype html><title>Session fixture</title><p>${req.headers.cookie?.split(/;\s*/).includes("fixture_login=synthetic")?"Saved site session":"No saved site session"}</p>`:req.url.startsWith("/panel-")?`<!doctype html><title>Panel sign-in</title><form method="post"><input name="username" autocomplete="username"><input name="password" type="password" autocomplete="current-password"><button type="submit">Sign in</button></form>`:req.url==="/login"?login:req.url==="/frame"?`<!doctype html><title>Frame fixture</title><iframe style="position:fixed;inset:0;width:450px;height:280px;border:0" allow="publickey-credentials-get *" src="http://127.0.0.1:${server.address().port}/login"></iframe>`:main);}});
  server.listen(0,"127.0.0.1");await once(server,"listening");t.after(()=>new Promise(resolve=>server.close(resolve)));
  return `http://localhost:${server.address().port}`;
}

// The Chrome executable is a read-only fixture. The profile, downloads,
// temporary files and every user setting it sees live in the scratch home.
const chromeBuild=process.env.KUVO_CONFORMANCE_CHROME_BUILD;
test("real Chrome reports a desktop window before and after a viewer resizes it",{timeout:60000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t), fs=await import("node:fs"), http=await import("node:http");
  const {once}=await import("node:events"), {until}=await import("./adapter.mjs");
  const reports=[];
  const server=http.createServer((req,res)=>{
    if(req.url.startsWith("/report?")){
      reports.push(JSON.parse(decodeURIComponent(req.url.slice(8))));
      res.writeHead(204).end();
      return;
    }
    res.writeHead(200,{"content-type":"text/html"});
    res.end(`<!doctype html><title>Desktop</title><script>
      function report(){
        const {width,height,availWidth,availHeight}=screen;
        fetch('/report?'+encodeURIComponent(JSON.stringify({width,height,availWidth,availHeight,
          innerWidth,innerHeight,outerWidth,outerHeight,webdriver:navigator.webdriver,permission:Notification.permission})));
      }
      // Chrome reports zero outer dimensions while parsing the head.
      onload=()=>requestAnimationFrame(()=>{
        report();
        onresize=()=>requestAnimationFrame(report);
      });
    </script>`);
  });
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  t.after(()=>new Promise(resolve=>server.close(resolve)));
  const box=await computer("Desktop");
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const record=await box.start().ready();
  const view=await openView(record);
  try{
    const pages=await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.length);
    const targetId=pages.params.active||pages.params.pages[0].targetId;
    view.send({id:1,method:"Kuvo.go",params:{targetId,input:`http://127.0.0.1:${server.address().port}/`}});
    assert.ok((await view.until(m=>m.id===1)).result);
    function check(r){
      const detail=JSON.stringify(r);
      assert.equal(r.webdriver,false,detail);
      assert.equal(r.permission,"default",detail);
      assert.ok(r.width>=r.availWidth&&r.availWidth>=r.outerWidth&&r.outerWidth>=r.innerWidth,detail);
      assert.ok(r.height>=r.availHeight&&r.availHeight>=r.outerHeight&&r.outerHeight>r.innerHeight,detail);
    }
    const initial=await until(()=>reports[0],"Missing initial window size",10000);
    check(initial);
    for(const [id,width,height,scale] of [[2,900,640,1],[3,1600,1000,2]]){
      view.send({id,method:"Kuvo.view",params:{targetId,width,height,scale,maxFps:5}});
      assert.ok((await view.until(m=>m.id===id)).result);
      const resized=await until(()=>reports.find(r=>r.innerWidth===width&&r.innerHeight===height),
        ()=>`Missing ${width}x${height} window in ${JSON.stringify(reports)}`,10000);
      check(resized);
      assert.equal(resized.width-resized.availWidth,initial.width-initial.availWidth);
      assert.equal(resized.height-resized.availHeight,initial.height-initial.availHeight);
    }
    t.diagnostic(JSON.stringify(reports));
  }finally{await view.close();}
});

// Hold one screencast start on the way to real Chrome until the fixture has seen all
// three inputs. A viewer that serializes them behind capture hits the fixture’s one-second deadline.
async function pictureFixture(t, animated = false, refuseVisibleSize = false) {
  const fs = await import("node:fs");
  const {write, until} = await import("./adapter.mjs");
  const {computer, relay} = await bench(t);
  const box = await computer("Pictures", undefined, () => ({KUVO_BROWSER_IDLE:"1"}));
  const build = path.join(box.home, "browser", "current");
  const log = path.join(box.home, "browser", "home", "pictures.jsonl");
  const chrome = fs.realpathSync(chromeBuild);
  write(path.join(build,"chromium-version"), fs.readFileSync(path.join(chrome,"chromium-version")));
  write(path.join(build,"chrome"), `#!${process.execPath}
const fs = require("node:fs");
const child = require("node:child_process").spawn(${JSON.stringify(path.join(chrome,"chrome"))}, process.argv.slice(2), {stdio:["ignore","inherit","inherit","pipe",4]});
child.on("exit", code => process.exit(code ?? 1));
let pending = "", held, inputs = 0;
function release() {
  if (!held) return;
  fs.appendFileSync("pictures.jsonl", JSON.stringify({method:"released",inputs})+"\\n");
  child.stdio[3].write(held+"\\0");
  held = null;
}
const stream = fs.createReadStream(null, {fd:3,encoding:"utf8"});
stream.on("end", () => child.stdio[3].end());
stream.on("data", chunk => {
  const parts = (pending + chunk).split("\\0");
  pending = parts.pop();
  for (const part of parts) {
    const request = JSON.parse(part);
    const {method, params} = request;
    if (${refuseVisibleSize} && method === "Emulation.setVisibleSize") {
      // Let real Chrome issue the method-not-found reply, including the session and call ID.
      fs.appendFileSync("pictures.jsonl", JSON.stringify({method})+"\\n");
      child.stdio[3].write(JSON.stringify({...request,method:"Emulation.missingVisibleSize"})+"\\0");
      continue;
    }
    if (method === "Page.startScreencast" || method === "Page.captureScreenshot" || method.startsWith("Input.")) {
      fs.appendFileSync("pictures.jsonl", JSON.stringify({method,params,at:performance.now()})+"\\n");
      if (method.startsWith("Input.")) inputs++;
      else if (inputs === 0 && !held && fs.existsSync("hold")) { held = part; setTimeout(release, 1000); continue; }
    }
    child.stdio[3].write(part+"\\0");
    if (inputs >= 3) release();
  }
});
`);
  fs.chmodSync(path.join(build,"chrome"), 0o755);
  const record = await box.start().ready();
  const view = await openView(record, true);
  t.after(() => view.close());
  const targetId = (await view.until(m => m.method === "Kuvo.pages" && m.params.pages.length)).params.pages[0].targetId;
  const url = await webPage(t) + (animated ? "/pictures" : "");
  view.send({id:1,method:"Kuvo.go",params:{targetId,input:url}});
  assert.ok((await view.until(m => m.id === 1)).result);
  await view.until(m => m.method === "Kuvo.pages" && m.params.pages.some(p => p.title === "Browser fixture"));
  const calls = () => fs.existsSync(log) ? fs.readFileSync(log,"utf8").split("\n").slice(0, -1).map(JSON.parse) : [];
  return {box, relay, record, view, targetId, calls, until, hold:() => write(path.join(path.dirname(log),"hold"),"1")};
}

const pictureCases = {timeout:60000, skip:!chromeBuild || process.platform === "win32"};
test("clicks, keys and wheel reach Chrome while a picture is pending", pictureCases, async t => {
  const {view,targetId,calls,until,hold} = await pictureFixture(t,true);
  hold();
  view.send({method:"Kuvo.view",params:{targetId,width:400,height:240,scale:2}});
  await until(() => calls().length, "No capture");
  const start = performance.now();
  for (const [id,params] of [
    [2,{kind:"mouse",type:"mousePressed",x:10,y:10,button:"left",clickCount:1}],
    [3,{kind:"key",type:"keyDown",key:"a",code:"KeyA"}],
    [4,{kind:"wheel",x:10,y:10,deltaX:0,deltaY:50}],
  ]) view.send({id,method:"Kuvo.input",params:{targetId,...params}});
  for (const id of [2,3,4]) assert.ok((await view.until(m => m.id === id)).result);
  t.diagnostic("Input batch acknowledged in "+Math.round(performance.now()-start)+" ms");
  assert.equal(calls().find(c => c.method === "released").inputs, 3);
  assert.deepEqual(calls().slice(0,4).map(c => c.method), ["Page.startScreencast","Input.dispatchMouseEvent","Input.dispatchKeyEvent","Input.dispatchMouseEvent"]);
  await view.until(m => m.binary);
});

function dimensions(binary) {
  const n = binary.readUInt32BE();
  const {width,height,frameId} = JSON.parse(binary.subarray(4,4+n)).params;
  const jpeg = binary.subarray(4+n);
  const sof = jpeg.indexOf(Buffer.from("ffc0","hex"));
  assert.ok(sof > 0);
  assert.deepEqual([jpeg.readUInt16BE(sof+7),jpeg.readUInt16BE(sof+5)], [width,height]);
  return {width,height,frameId};
}
test("overview returns a bounded preview only for the requested document without starting a stream", pictureCases, async t => {
  const {view,targetId,calls} = await pictureFixture(t);
  view.send({id:2,method:"Kuvo.pages"});
  const pages = (await view.until(m => m.id === 2)).result.pages;
  const url = pages.find(page => page.targetId === targetId).url;
  async function preview(id, address) {
    view.send({id,method:"Kuvo.preview",params:{targetId,url:address}});
    return (await view.until(m => m.id === id)).result.preview;
  }
  const picture = await preview(3,url);
  assert.equal(picture.targetId,targetId);
  const jpeg = Buffer.from(picture.data,"base64");
  const sof = jpeg.indexOf(Buffer.from("ffc0","hex"));
  assert.ok(sof > 0);
  const width = jpeg.readUInt16BE(sof+7), height = jpeg.readUInt16BE(sof+5);
  assert.ok(width > 0 && width <= 512 && height > 0 && height <= 384,JSON.stringify({width,height}));
  assert.equal((await preview(4,url+"old")).data,null);
  assert.deepEqual(calls().map(c=>c.method),["Page.captureScreenshot"]);
});
test("Chrome can refuse setVisibleSize and still show the page and receive input", pictureCases, async t => {
  const {view,targetId,calls} = await pictureFixture(t, false, true);
  let id = 1;
  async function ask(method, params) {
    view.send({id:++id,method,params:{targetId,...params}});
    const answer = await view.until(m => m.id === id);
    assert.ok(answer.result, JSON.stringify(answer.error));
  }
  await ask("Kuvo.view", {width:800,height:400,scale:2});
  assert.ok(calls().some(c => c.method === "Emulation.setVisibleSize"));
  for (const [percent,to,steps] of [[100,"actual",0],[50,"out",5],[100,"actual",1],[200,"in",5]]) {
    for (let step = 0; step < steps; step++) await ask("Kuvo.zoom", {to});
    let viewport;
    for (;;) {
      const message = await view.until(m => m.method === "Kuvo.viewport" || m.binary);
      if (!message.binary) { viewport = message.params; continue; }
      const {width,height,frameId} = dimensions(message.binary);
      view.send({method:"Kuvo.frameAck",params:{frameId}});
      if (viewport?.percent !== percent) continue;
      assert.deepEqual([viewport.width,viewport.height], [80000/percent,40000/percent]);
      assert.deepEqual([width,height], percent === 200 ? [800,400] : [1600,800]);
      break;
    }
    // The fixed button in the fixture opens a dialog synchronously on mouseup.
    const click = {kind:"mouse",x:370,y:30,button:"left",clickCount:1};
    await ask("Kuvo.input", {...click,type:"mousePressed"});
    view.send({method:"Kuvo.input",params:{targetId,...click,type:"mouseReleased"}});
    await view.until(m => m.method === "Kuvo.dialog" && m.params.targetId === targetId);
    await ask("Kuvo.dialogAnswer", {accept:false});
  }
});
test("local browser pictures match the display on both sides of 600 points", pictureCases, async t => {
  const {view,targetId,calls} = await pictureFixture(t);
  const sizes = [];
  const panels = [[400,2],[600,2],[601,2],[1200,2],[500,1.25],[480,3]];
  for (const [width,scale] of panels) {
    view.send({id:width,method:"Kuvo.view",params:{targetId,width,height:240,scale}});
    assert.ok((await view.until(m => m.id === width)).result);
    // Chrome may have queued the previous surface before resize completed.
    let picture;
    for (let attempt = 0; attempt < 4; attempt++) {
      picture = dimensions((await view.until(m => m.binary)).binary);
      if (picture.width === width*scale && picture.height === 240*scale) break;
      view.send({method:"Kuvo.frameAck",params:{frameId:picture.frameId}});
    }
    sizes.push([picture.width,picture.height,calls().at(-1).params.quality]);
    view.send({method:"Kuvo.frameAck",params:{frameId:picture.frameId}});
  }
  assert.equal(calls().filter(c=>c.method==="Page.startScreencast").length,panels.length);
  assert.equal(calls().filter(c=>c.method==="Page.captureScreenshot").length,0);
  t.diagnostic(JSON.stringify(sizes));
  assert.deepEqual(sizes, panels.map(([w,scale]) => [w*scale,240*scale,88]));
});
test("relay browser pictures keep their size and frame limit alongside a local viewer", pictureCases, async t => {
  const {box,relay,record,view,targetId,calls} = await pictureFixture(t,true);
  const {relayDesktop} = await import("./paired.mjs");
  const desktop = await relayDesktop(t,relay,box,box.connect(record),Buffer.alloc(32,91),401,"Viewer");
  const remote = await desktop.socket("kuvo/browser/view");
  assert.equal(remote.status,101);
  t.after(() => remote.close());
  const send = message => remote.send(JSON.stringify(message)+"\n");
  async function resize(width,height) {
    send({id:width,method:"Kuvo.view",params:{targetId,width,height,scale:2,maxFps:60}});
    for (;;) {
      const message = await remote.next();
      assert.ok(!message.end);
      if (message.text && JSON.parse(message.text).id === width) {
        assert.ok(JSON.parse(message.text).result);
        return;
      }
    }
  }
  async function frame() {
    for (;;) {
      const message = await remote.next();
      assert.ok(!message.end);
      if (message.binary) {
        const picture = dimensions(message.binary);
        send({method:"Kuvo.frameAck",params:{frameId:picture.frameId}});
        return [picture.width,picture.height];
      }
    }
  }
  async function settled(width,height) {
    let size;
    for (let i=0; i<4; i++) {
      size=await frame();
      if(size[0]===width && size[1]===height) break;
    }
    assert.deepEqual(size,[width,height]);
  }
  for (const width of [400,600,601,1200]) {
    await resize(width,240);
    await settled(width*2,240*2);
    assert.equal(calls().at(-1).params.quality,75);
  }
  const times = [performance.now()];
  for (let i = 0; i < 5; i++) { await frame(); times.push(performance.now()); }
  t.diagnostic("Five relay intervals in "+Math.round(times[5]-times[0])+" ms");
  assert.ok(times[5]-times[0] >= 3000/15);
  view.send({id:2,method:"Kuvo.view",params:{targetId,width:600,height:240,scale:2}});
  assert.ok((await view.until(m => m.id === 2)).result);
  await resize(400,160);
  await settled(800,320);
  // The local viewer's first frame can still belong to the page surface from
  // before its own resize. Wait for its size once, then require stable frames.
  let first;
  for (let attempt = 0; attempt < 4; attempt++) {
    first = dimensions((await view.until(m => m.binary)).binary);
    view.send({method:"Kuvo.frameAck",params:{frameId:first.frameId}});
    if (first.width === 1200 && first.height === 480) break;
  }
  assert.deepEqual([first.width,first.height],[1200,480]);
  for (let i = 0; i < 3; i++) {
    const picture = dimensions((await view.until(m => m.binary)).binary);
    assert.deepEqual([picture.width,picture.height],[1200,480]);
    view.send({method:"Kuvo.frameAck",params:{frameId:picture.frameId}});
  }
});

test("browser_text keeps the last row of a long page in the result file", { timeout: 90000, skip: !chromeBuild }, async t => {
  const { computer } = await bench(t);
  const fs = await import("node:fs");
  const { pathToFileURL } = await import("node:url");
  const { write } = await import("./adapter.mjs");
  const box = await computer("Chrome");
  const work = path.join(box.home, "work");
  const file = path.join(work, "rows.html");
  const rows = Array.from({ length: 1200 }, (_, i) => `project-${i} 2026-12-14 account-${i}`).join("\n");
  write(file, `<!doctype html><pre>${rows}</pre>`);
  conversation(box, { id: "ses_browser", title: "Browser", directory: work });
  fs.mkdirSync(path.join(box.home, "browser"), { recursive: true });
  fs.symlinkSync(fs.realpathSync(chromeBuild), path.join(box.home, "browser", "current"), "junction");
  const ask = box.connect(await box.start().ready());
  assert.equal((await ask("GET", "kuvo/info")).status, 200);
  const mcp = await browserMcp(box);
  try {
    said(await mcp.call("browser_navigate", { url: pathToFileURL(file).href }));
    const text = said(await mcp.call("browser_text"));
    assert.ok(Buffer.byteLength(text) < 6000, Buffer.byteLength(text));
    const saved = text.split("\n").at(-1);
    assert.ok(path.isAbsolute(saved));
    t.diagnostic(`browser_text returned ${Buffer.byteLength(text)} bytes for ${fs.statSync(saved).size} bytes on disk`);
    assert.equal(fs.readFileSync(saved, "utf8").trim(), rows);
  } finally {
    await mcp.close();
  }
});

test("real Chrome reads, acts, prints, uploads, downloads, changes tabs and streams its view",{timeout:180000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t);const fs=await import("node:fs");const {write,until}=await import("./adapter.mjs");
  const pageRequests=[],url=await webPage(t,pageRequests);
  const box=await computer("Chrome",undefined,()=>({KUVO_BROWSER_IDLE:"15",KUVO_BROWSER_TAB_IDLE:"3600"}));
  const work=path.join(box.home,"bots","bot_browser","workspace"),upload=path.join(work,"local.txt"),pdf=path.join(work,"page.pdf");
  write(upload,"local upload");conversation(box,{id:"ses_browser",title:"Browser",directory:work});
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const resident=box.start(),record=await resident.ready(),ask=box.connect(record);
  assert.equal((await ask("GET","kuvo/info")).status,200);
  const processes=async()=>{const cp=await import("node:child_process");if(process.platform==="win32"){
      const profile=path.join(box.home,"browser","profile");
      const list=cp.execFileSync("powershell.exe",["-NoProfile","-NonInteractive","-Command",
        "Get-CimInstance Win32_Process -Filter \"Name='chrome.exe'\" | Where-Object { $_.CommandLine -and $_.CommandLine.Contains($env:KUVO_TEST_PROFILE) } | Select-Object -ExpandProperty ProcessId"],
        {encoding:"utf8",env:{...process.env,KUVO_TEST_PROFILE:profile}});
      return list.trim().split(/\s+/).filter(Boolean).length;
    }
    const list=cp.execFileSync("/bin/ps",["-axww","-o","command="],{encoding:"utf8"});return list.split("\n").filter(line=>line.includes(`--user-data-dir=${path.join(box.home,"browser","profile")}`)).length;};
  assert.equal(await processes(),0,"opening the resident leaves Chrome stopped");
  const mcp=await browserMcp(box);
  assert.equal(await processes(),0,"listing tools leaves Chrome stopped");
  let view,problem,browsing=0;
  try{
    let page=said(await mcp.call("browser_navigate",{url}));assert.match(page,/Page: Browser fixture/);assert.match(page,/Local browser fixture/);
    browsing=await processes();assert.ok(browsing>0);
    const text=said(await mcp.call("browser_text"));assert.match(text,/Bottom of fixture/);
    page=said(await mcp.call("browser_snapshot"));
    page=said(await mcp.call("browser_click",{index:indexOf(page,/Click me/)}));assert.match(page,/Clicked locally/);
    page=said(await mcp.call("browser_type",{index:indexOf(page,/Type here/),text:"Typed locally"}));assert.match(page,/Typed locally/);
    page=said(await mcp.call("browser_upload",{index:indexOf(page,/name="attachment"/),files:[upload]}));assert.match(page,/local.txt/);
    page=said(await mcp.call("browser_click",{index:indexOf(page,/Download example/)}));
    const downloadDiagnostic=()=>{
      const folder=path.join(box.home,"browser","downloads");
      const log=path.join(box.home,"run","browser.log");
      return "The download wasn't kept; files: "+JSON.stringify(fs.existsSync(folder)?fs.readdirSync(folder):[])
        +"; Chrome: "+(fs.existsSync(log)?fs.readFileSync(log,"utf8").slice(-4000):"no log")+"; Kuvo: "+resident.log().slice(-4000);
    };
    await until(()=>fs.existsSync(path.join(box.home,"browser","downloads","example.txt")),downloadDiagnostic,15000);
    assert.equal(fs.readFileSync(path.join(box.home,"browser","downloads","example.txt"),"utf8"),"local download");
    page=said(await mcp.call("browser_click",{index:indexOf(page,/Download example/)}));
    await until(()=>fs.existsSync(path.join(box.home,"browser","downloads","example 2.txt")),"The second download didn't get its own name",15000);
    assert.equal(fs.readFileSync(path.join(box.home,"browser","downloads","example 2.txt"),"utf8"),"local download");
    assert.equal(fs.readFileSync(path.join(box.home,"browser","downloads","example.txt"),"utf8"),"local download");
    const picture=await mcp.call("browser_screenshot");const image=picture.content.find(c=>c.type==="image");assert.equal(image.mimeType,"image/png");assert.deepEqual(Buffer.from(image.data,"base64").subarray(0,8),Buffer.from("89504e470d0a1a0a","hex"));
    assert.match(said(await mcp.call("browser_save_pdf",{path:pdf})),/Saved the page as a/);assert.equal(fs.readFileSync(pdf).subarray(0,5).toString(),"%PDF-");
    page=said(await mcp.call("browser_scroll",{direction:"down",pages:2}));assert.match(page,/Scroll: [1-9]\d* px above/);
    assert.match(said(await mcp.call("browser_wait",{text:"Bottom of fixture"})),/is on the page/);
    page=said(await mcp.call("browser_new_tab",{url:url+"/login"}));assert.match(page,/Ask fixture/);
    let tabs=said(await mcp.call("browser_tabs"));assert.match(tabs,/Browser fixture/);assert.match(tabs,/Ask fixture.*\(in use\)/);
    const mainTab=Number(/\[(\d+)\].*Browser fixture/.exec(tabs)[1]);
    const loginTab=Number(/\[(\d+)\].*Ask fixture/.exec(tabs)[1]);
    assert.match(said(await mcp.call("browser_tabs",{action:"switch",tab:mainTab})),/Browser fixture/);
    page=said(await mcp.call("browser_tabs",{action:"switch",tab:loginTab}));assert.match(page,/Ask fixture/);
    // The real ask route receives synthetic credentials. Neither secret is
    // part of the model-facing reply or numbered snapshot.
    const username=indexOf(page,/name="username"/),password=indexOf(page,/name="password"/);
    await box.agents.holdTurn("ses_browser",{name:"browser_sign_in",callId:"call_browser_signin",args:{username,password}});
    const signIn=mcp.call("browser_sign_in",{username,password});
    const signAsk=await Promise.race([signIn.then(result=>{throw new Error("Sign-in returned before an ask: "+JSON.stringify(result));}),until(async()=>{const result=await ask("GET","kuvo/asks");return result.json?.asks?.find(a=>a.kind==="signIn");},()=>{const file=path.join(box.home,"run","browser-asks.json");const asks=fs.existsSync(file)?JSON.parse(fs.readFileSync(file,"utf8")).asks.map(a=>a.kind):[];return "No sign-in ask; disk asks: "+JSON.stringify(asks)+"; MCP: "+mcp.client.log();},45000)]);
    assert.equal((await ask("POST",`kuvo/asks/${signAsk.id}`,{answer:"signIn",username:"fixture-user",password:"fixture-secret"})).status,200);
    page=said(await signIn);assert.match(page,/Filled .*for/);assert.doesNotMatch(page,/fixture-secret|fixture-user/);
    await box.agents.finishTurn("ses_browser");
    const code=mcp.call("browser_ask_code",{index:indexOf(page,/name="code"/),prompt:"Fixture code"});
    const codeAsk=await until(async()=>{const result=await ask("GET","kuvo/asks");return result.json?.asks?.find(a=>a.kind==="code");},"No code ask",20000);
    assert.equal((await ask("POST",`kuvo/asks/${codeAsk.id}`,{answer:"code",code:"123456"})).status,200);
    page=said(await code);assert.match(page,/Typed the code/);assert.doesNotMatch(page,/123456/);
    const closed=said(await mcp.call("browser_tabs",{action:"close",tab:loginTab}));
    assert.match(closed,/Closed tab/);
    const remaining=await until(async()=>{const tabs=said(await mcp.call("browser_tabs"));return !/Ask fixture/.test(tabs)&&tabs;},"Closed tab stayed in the list",10000);
    assert.match(remaining,/Browser fixture/);
    assert.equal((await ask("GET","kuvo/browser/view")).status,426);
    view=await openView(record);
    const pages=await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.length>0);
    const target=pages.params.active||pages.params.pages[0].targetId;
    view.send({id:1,method:"Kuvo.view",params:{targetId:target,width:480,height:320,maxFps:10}});
    const openedView=await view.until(m=>m.id===1);assert.ok(openedView.result,JSON.stringify(openedView));
    const viewport=await view.until(m=>m.method==="Kuvo.viewport"&&m.params.targetId===target&&m.params.width===480);
    assert.equal(viewport.params.height,320);
    const frame=await view.until(m=>m.binary);
    const length=frame.binary.readUInt32BE(0),header=JSON.parse(frame.binary.subarray(4,4+length));
    assert.equal(header.method,"Kuvo.frame");assert.equal(header.params.targetId,target);assert.ok(header.params.width>0&&header.params.height>0);
    assert.deepEqual(frame.binary.subarray(4+length,7+length),Buffer.from("ffd8ff","hex"));
    view.send({method:"Kuvo.frameAck",params:{frameId:header.params.frameId}});
    // The local page has a fixed button that opens a synchronous dialog.
    // Its answer cannot wait behind the input call it holds.
    view.send({id:4,method:"Kuvo.input",params:{targetId:target,kind:"mouse",type:"mousePressed",x:370,y:30,button:"left",clickCount:1}});
    const press=await view.until(m=>m.id===4);assert.ok(press.result,JSON.stringify(press));
    view.send({id:5,method:"Kuvo.input",params:{targetId:target,kind:"mouse",type:"mouseReleased",x:370,y:30,button:"left",clickCount:1}});
    await view.until(m=>m.method==="Kuvo.dialog"&&m.params.targetId===target);
    view.send({id:6,method:"Kuvo.dialogAnswer",params:{targetId:target,accept:true}});
    const answer=await view.until(m=>m.id===6);assert.ok(answer.result,JSON.stringify(answer));
    const release=await view.until(m=>m.id===5);assert.ok(release.result,JSON.stringify(release));
    const viewerURL=url+"/viewer";
    view.send({id:2,method:"Kuvo.go",params:{targetId:target,input:viewerURL}});
    const navigatedView=await view.until(m=>m.id===2);assert.ok(navigatedView.result,JSON.stringify(navigatedView));
    const nextFrame=await view.until(m=>m.binary && !m.binary.subarray(4+m.binary.readUInt32BE(0)).equals(frame.binary.subarray(4+length)));
    const nextLength=nextFrame.binary.readUInt32BE(0),nextHeader=JSON.parse(nextFrame.binary.subarray(4,4+nextLength));
    assert.ok(nextHeader.params.frameId!==header.params.frameId);
    assert.notDeepEqual(nextFrame.binary.subarray(4+nextLength),frame.binary.subarray(4+length));
    view.send({method:"Kuvo.frameAck",params:{frameId:nextHeader.params.frameId}});
    // The frame can show the dialog closing or a partially loaded page.
    // Wait for the new document before clicking its file input.
    await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.some(p=>p.targetId===target&&p.url===viewerURL&&p.title==="Browser fixture"&&!p.loading));
    view.send({id:7,method:"Kuvo.input",params:{targetId:target,kind:"mouse",type:"mousePressed",x:40,y:70,button:"left",clickCount:1}});
    assert.ok((await view.until(m=>m.id===7)).result);
    view.send({id:8,method:"Kuvo.input",params:{targetId:target,kind:"mouse",type:"mouseReleased",x:40,y:70,button:"left",clickCount:1}});
    await view.until(m=>m.method==="Kuvo.fileChooser"&&m.params.targetId===target);
    view.send({id:9,method:"Kuvo.upload",params:{targetId:target,files:[{name:"viewer.txt",data:Buffer.from("viewer upload").toString("base64")}]}});
    assert.ok((await view.until(m=>m.id===9)).result);
    assert.ok((await view.until(m=>m.id===8)).result);
    await until(async()=>said(await mcp.call("browser_snapshot")).includes("viewer.txt: viewer upload"),"The viewer's chosen bytes did not reach the page",15000);
    const watched=await mcp.call("browser_screenshot");
    const png=Buffer.from(watched.content.find(c=>c.type==="image").data,"base64");
    assert.deepEqual([png.readUInt32BE(16),png.readUInt32BE(20)],[480,320]);
    assert.ok(!view.has(m=>m.method==="Kuvo.viewport"&&m.params.targetId===target&&m.params.by==="agent"));
    const history=await ask("GET","kuvo/browser/history");assert.equal(history.status,200);assert.ok(history.json.sites.some(s=>s.host===new URL(url).host));
    await view.close();view=null;
    saveSettings(box.home, {});
    write(path.join(box.home,"bin","integrations.json"),JSON.stringify({integrations:[{id:"fixture",title:"Fixture",summary:"Local fixture",kind:"Social",symbol:"at",site:url,how:"In the browser",way:"browser",signInCookie:{domain:"localhost",name:"fixture_login"}}]}));
    const signedIn=async()=>{const result=await ask("GET","kuvo/integrations");assert.equal(result.status,200,result.text);return result.json.integrations.find(i=>i.id==="fixture")?.siteSignedIn;};
    await mcp.call("browser_navigate",{url:url+"/cookie"});
    // Restored tabs may reload; leave both on pages that don't issue cookies.
    assert.match(said(await mcp.call("browser_navigate",{url:url+"/session"})),/Saved site session/);
    await mcp.call("browser_new_tab",{url:url.replace("localhost","127.0.0.1")+"/cookie"});
    assert.match(said(await mcp.call("browser_navigate",{url:url.replace("localhost","127.0.0.1")+"/session"})),/Saved site session/);
    assert.equal(await signedIn(),true);
    const sites=await ask("GET","kuvo/browser/sites");
    assert.ok(sites.json.sites.some(s=>s.site==="localhost"&&s.kinds.includes("cookies")));
    assert.ok(sites.json.sites.some(s=>s.site==="127.0.0.1"&&s.kinds.includes("cookies")));
    const removed=await ask("DELETE","kuvo/browser/sites/localhost");
    assert.equal(removed.status,200,removed.text);
    assert.ok(!removed.json.sites.some(s=>s.site==="localhost"));
    assert.ok(removed.json.sites.some(s=>s.site==="127.0.0.1"&&s.kinds.includes("cookies")));
    assert.equal(await signedIn(),false);
    await until(async()=>!fs.existsSync(path.join(box.home,"run","browser.pid"))&&await processes()===0,"Chrome did not sleep with MCP still connected",45000);
    assert.match(said(await mcp.call("browser_navigate",{url})),/Browser fixture/);
    assert.ok(await processes()>0,"the same MCP connection woke Chrome again");
    // A fresh navigation must send the cookie kept before Chrome went idle;
    // the session endpoint only reads it and never sets a new cookie.
    assert.match(said(await mcp.call("browser_navigate",{url:url.replace("localhost","127.0.0.1")+"/session"})),/Saved site session/);
    assert.match(said(await mcp.call("browser_navigate",{url:url+"/session"})),/No saved site session/);
  }catch(error){
    problem=error;
    const log=path.join(box.home,"run","browser.log");
    t.diagnostic("Browser on failure: "+(fs.existsSync(log)?fs.readFileSync(log,"utf8").slice(-4000):"no Chrome log")+"; resident: "+resident.log().slice(-4000));
    t.diagnostic("Fixture page requests: "+JSON.stringify(pageRequests));
    throw error;
  }
  finally{
    await view?.close();await mcp.close();
    try {await until(async()=>!fs.existsSync(path.join(box.home,"run","browser.pid"))&&await processes()===0,()=>{let pid="none";try{pid=fs.readFileSync(path.join(box.home,"run","browser.pid"),"utf8");}catch{}return "The idle test Chrome didn't exit; keeper PID file: "+pid+"; socket still exists: "+fs.existsSync(path.join(box.home,"run","browser.sock"));},45000);}
    catch(error){ if(problem) console.error("Browser cleanup:",error.message); else throw error; }
    t.diagnostic(`Chrome processes with the fixture profile: cold 0, tool listing 0, browsing ${browsing}, after idle ${await processes()}`);
  }
});

// Kuvo's own secret files (#5588): the vault, `run/` (the app's line password, the link's keys),
// the desktop's pairing identity, the agents' and the engine's sign-ins. Kuvo's browser never opens
// them, asked straight or through a shortcut, a link or a redirect, in Full Access too; what
// people and bots open in Kuvo's folder still opens. Real Chrome, a real resident.
test("Kuvo's browser never opens Kuvo's own secret files, by a shortcut, a link or a redirect, even in Full Access",{timeout:120000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs");
  const {pathToFileURL}=await import("node:url");
  const {write,until}=await import("./adapter.mjs");
  const box=await computer("Secrets",undefined,()=>({KUVO_BROWSER_IDLE:"15"}));
  const work=path.join(box.home,"work");write(path.join(work,"fixture.txt"),"fixture");
  conversation(box,{id:"ses_browser",title:"Browser",directory:work});
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const record=await box.start().ready(),ask=box.connect(record);
  await ask("GET","kuvo/info");
  // The app's line password, and a made-up vault value on disk.
  const line=path.join(box.home,"run","serve.json");
  const password=JSON.parse(fs.readFileSync(line,"utf8")).password;assert.ok(password);
  const vaulted=path.join(box.home,"box","vault","made-up.txt");write(vaulted,"made-up-vault-value");
  const report=path.join(box.home,"bots","bot_scout","report.html");write(report,"<title>Report</title><p>A bot's report</p>");
  write(path.join(work,"link.html"),`<title>Links</title><a href="${pathToFileURL(line).href}">Kuvo's line</a>`);
  write(path.join(work,"redirect.html"),`<title>Redirect</title><script>location.replace(${JSON.stringify(pathToFileURL(vaulted).href)})</script>`);
  fs.symlinkSync(line,path.join(work,"shortcut.json"));
  const mcp=await browserMcp(box);
  const words=result=>result.content.filter(c=>c.type==="text").map(c=>c.text).join("\n");
  const refused=/is one of Kuvo’s own private files \(what keeps your vault, your sign-ins and your computers’ connections safe\), which Kuvo’s browser never opens/;
  try{
    // What a bot made in Kuvo's folder opens as ever.
    assert.match(said(await mcp.call("browser_navigate",{url:pathToFileURL(report).href})),/A bot's report/);
    // Asked straight, or through a shortcut in the project: not opened, and said why.
    for(const file of [line,path.join(work,"shortcut.json")]){
      const answer=await mcp.call("browser_navigate",{url:pathToFileURL(file).href});
      assert.equal(answer.isError,true,words(answer));
      assert.match(words(answer),refused);
    }
    // Through a page's link, or a page that sends the browser on: the page put in its place
    // says why, and nothing of the file reaches the agent.
    let page=said(await mcp.call("browser_navigate",{url:pathToFileURL(path.join(work,"link.html")).href}));
    const clicked=await mcp.call("browser_click",{index:indexOf(page,/Kuvo's line/)});
    assert.match(words(clicked),refused);
    assert.ok(!words(clicked).includes(password));
    const sent=await mcp.call("browser_navigate",{url:pathToFileURL(path.join(work,"redirect.html")).href});
    assert.match(words(sent),refused);
    assert.doesNotMatch(words(sent),/made-up-vault-value/);
    const tabs=words(await mcp.call("browser_tabs"));
    assert.match(tabs,/One of Kuvo’s own private files, not opened/);
    assert.doesNotMatch(tabs,/made-up-vault-value/);
  }finally{
    await mcp.close();
    await until(()=>!fs.existsSync(path.join(box.home,"run","browser.pid")),"The fixture browser did not idle",45000);
  }
});

test("a site asking for a passkey is reported to tools, viewers and asks until the page leaves",{timeout:90000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs");
  const {write,until}=await import("./adapter.mjs");
  const url=await webPage(t);
  const box=await computer("Passkeys",undefined,()=>({KUVO_BROWSER_IDLE:"15"}));
  const work=path.join(box.home,"work");write(path.join(work,"fixture.txt"),"fixture");
  conversation(box,{id:"ses_browser",title:"Browser",directory:work});
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const record=await box.start().ready(),ask=box.connect(record);
  await ask("GET","kuvo/info");
  const mcp=await browserMcp(box);
  let view,later;
  try{
    let page=said(await mcp.call("browser_navigate",{url:url+"/login"}));
    view=await openView(record);
    const pages=await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.length);
    const target=pages.params.active||pages.params.pages[0].targetId;
    page=said(await mcp.call("browser_click",{index:indexOf(page,/Look for passkeys quietly/)}));
    assert.match(page,/NotAllowedError/);
    assert.doesNotMatch(page,/This site asked for a passkey/);
    page=said(await mcp.call("browser_snapshot"));
    said(await mcp.call("browser_click",{index:indexOf(page,/Use passkey/)}));
    const asked=await view.until(m=>m.method==="Kuvo.passkeyAsked");
    page=said(await mcp.call("browser_snapshot"));
    assert.match(page,/This site asked for a passkey, which this browser can't use/);
    assert.match(page,/NotAllowedError/);
    assert.deepEqual(asked.params,{targetId:target,host:"http://localhost"});
    later=await openView(record);
    const hello=await later.until(m=>m.method==="Kuvo.hello");
    assert.deepEqual(hello.params.passkeys,{[target]:"http://localhost"});
    const pending=mcp.call("browser_ask_user",{instruction:"Sign in another way"});
    const userAsk=await until(async()=>{const result=await ask("GET","kuvo/asks");return result.json?.asks?.find(a=>a.kind==="action");},"No action ask",20000);
    assert.equal(userAsk.passkey,true);
    assert.equal((await ask("POST",`kuvo/asks/${userAsk.id}`,{answer:"declined"})).status,200);
    await pending;
    await mcp.call("browser_navigate",{url:url.replace("localhost","127.0.0.1")+"/login"});
    assert.deepEqual((await view.until(m=>m.method==="Kuvo.passkeyCleared")).params,{targetId:target});
    assert.doesNotMatch(said(await mcp.call("browser_snapshot")),/This site asked for a passkey/);
    const outstanding=mcp.call("browser_ask_user",{instruction:"Sign in"});
    const otherAsk=await until(async()=>{const result=await ask("GET","kuvo/asks");return result.json?.asks?.find(a=>a.kind==="action");},"No second action ask",20000);
    assert.equal(otherAsk.passkey,undefined);
    view.send({id:1,method:"Kuvo.view",params:{targetId:target,width:480,height:320}});
    assert.ok((await view.until(m=>m.id===1)).result);
    for(const [id,type] of [[2,"mousePressed"],[3,"mouseReleased"]]){
      view.send({id,method:"Kuvo.input",params:{targetId:target,kind:"mouse",type,x:80,y:25,button:"left",clickCount:1}});
      assert.ok((await view.until(m=>m.id===id)).result);
    }
    assert.deepEqual((await view.until(m=>m.method==="Kuvo.passkeyAsked")).params,{targetId:target,host:"http://127.0.0.1"});
    const marked=await until(async()=>{const result=await ask("GET","kuvo/asks");return result.json?.asks?.find(a=>a.id===otherAsk.id&&a.passkey===true);},"The existing ask was not marked",20000);
    assert.equal(marked.host,"http://127.0.0.1");
    assert.equal((await ask("POST",`kuvo/asks/${marked.id}`,{answer:"done"})).status,200);
    await outstanding;
    // A cross-site sign-in frame reports its containing page's site, not the
    // frame's host. The frame is served by the same local fixture.
    assert.match(said(await mcp.call("browser_navigate",{url:url+"/frame"})),/Frame fixture/);
    await view.until(m=>m.method==="Kuvo.passkeyCleared");
    for(const [id,type] of [[4,"mousePressed"],[5,"mouseReleased"]]){
      view.send({id,method:"Kuvo.input",params:{targetId:target,kind:"mouse",type,x:80,y:25,button:"left",clickCount:1}});
      assert.ok((await view.until(m=>m.id===id)).result);
    }
    assert.deepEqual((await view.until(m=>m.method==="Kuvo.passkeyAsked")).params,{targetId:target,host:"http://localhost"});
    assert.match(said(await mcp.call("browser_snapshot")),/This site asked for a passkey/);
  }finally{
    await later?.close();await view?.close();await mcp.close();
    await until(()=>!fs.existsSync(path.join(box.home,"run","browser.pid")),"The fixture browser did not idle",45000);
  }
});

test("a cold browser view opens Chrome and restores the page after the resident restarts",{timeout:90000,skip:!chromeBuild},async t=>{
  const {computer,relay}=await bench(t),fs=await import("node:fs"),{boxBinary,until}=await import("./adapter.mjs");
  const box=await computer("Cold view",undefined,()=>({KUVO_BROWSER_IDLE:"15"}));
  const cookies=[];
  const url=await webPage(t,[],undefined,cookies);
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const binary=boxBinary();
  let resident,keeper,releases,record,view;
  const pid=path.join(box.home,"run","browser.pid");
  try{
  if(process.platform==="win32"){
    // Windows cannot deliver SIGTERM to the resident: its real keeper asks
    // the supervised worker to finish before switching releases.
    const {twoReleases,keptListener}=await import("./claude.mjs");
    const {boxCommand}=await import("./adapter.mjs");
    releases=twoReleases(binary,box.home,box.env,relay);
    await releases.control(["select",releases.old]);
    keeper=boxCommand(binary,box.home,box.env,relay,["keep"]);
    record=await keptListener(box.home,keeper);
  }else{
    resident=box.start();record=await resident.ready();
  }
  let ask=box.connect(record);
  await ask("GET","kuvo/info");
  assert.ok(!fs.existsSync(pid));
    view=await openView(record);
    await view.until(m=>m.method==="Kuvo.hello");
    assert.ok(fs.existsSync(pid));
    const pages=await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.length);
    const target=pages.params.active||pages.params.pages[0].targetId;
    view.send({id:10,method:"Kuvo.go",params:{targetId:target,input:url+"/cookie"}});
    assert.ok((await view.until(m=>m.id===10)).result);
    await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.some(p=>p.url===url+"/cookie"&&!p.loading));
    view.send({id:1,method:"Kuvo.go",params:{targetId:target,input:new URL(url).host}});
    assert.ok((await view.until(m=>m.id===1)).result);
    await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.some(p=>p.url.replace(/\/$/,"")===url));
    assert.ok(cookies.at(-1)?.includes("fixture_login=synthetic"));
    await view.close();view=null;
    const checkSignIn = () => {
      for (const file of ["browser.log","pages.json"]) {
        assert.equal(fs.readFileSync(path.join(box.home,"run",file)).includes("fixture_login=synthetic"),false);
      }
    };
    if(releases){
      const {keptListener}=await import("./claude.mjs");
      await releases.control(["select",releases.next]);
      record=await keptListener(box.home,keeper,record.pid);
    }else{
      await resident.stop();
      checkSignIn();
      resident=box.start();record=await resident.ready();
    }
    cookies.length=0;
    ask=box.connect(record);
    await ask("GET","kuvo/info");
    view=await openView(record);
    const restored=await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.some(p=>p.url.replace(/\/$/,"")===url));
    assert.ok(restored.params.pages.some(p=>p.url.replace(/\/$/,"")===url));
    assert.ok(cookies.at(-1)?.includes("fixture_login=synthetic"));
    checkSignIn();
  }finally{
    await view?.close();
    try { await until(()=>!fs.existsSync(pid),"The fixture browser did not idle after the view closed",45000); }
    finally {
      if(keeper){try{await releases.control(["off"]);}finally{await keeper.stop();}}
    }
  }
});

test("a bot keeps the viewed form across foreground changes and the end of a turn",
  {timeout:90000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs"),{write}=await import("./adapter.mjs");
  const box=await computer("Form");
  const session="ses_browser",id="bot_form",folder=path.join(box.home,"bots",id);
  write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name:"Form",job:"",created:"2026-10-01T09:00:00Z"}));
  write(path.join(folder,"session"),session);
  conversation(box,{id:session,title:"Form",directory:box.home});
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const record=await box.start().ready();
  await box.connect(record)("GET","kuvo/info");
  const url=await webPage(t),mcp=await browserMcp(box),tabs=await watchTabs(record);
  try {
    await box.agents.holdTurn(session);
    const {targetId}=await tabs.ask("Kuvo.newPanelTab",{panel:"",tab:"form"});
    await tabs.ask("Kuvo.view",{targetId,width:480,height:320,session});
    await tabs.ask("Kuvo.go",{targetId,input:url+"/"});
    await tabs.told(f=>tabs.page(f,targetId)?.title==="Browser fixture"&&!tabs.page(f,targetId).loading);
    // Another panel selects its own tab. The form is still being shown and shared.
    const other=await watchTabs(record);
    try {
      await other.ask("Kuvo.newPanelTab",{panel:"",tab:"elsewhere"});
      const shot=await mcp.call("browser_screenshot");
      const png=Buffer.from(shot.content.find(part=>part.type==="image").data,"base64");
      const after=await tabs.ask("Kuvo.pages");
      assert.equal(tabs.page(after,after.active).url,url+"/","the bot took a picture of a different page");
      assert.equal(after.active,targetId);
      assert.deepEqual([png.readUInt32BE(16),png.readUInt32BE(20)],[480,320]);
      const snapshot=said(await mcp.call("browser_snapshot"));
      const input={index:indexOf(snapshot,/Type here/),text:"draft"};
      assert.match(said(await mcp.call("browser_type",input)),/draft/);
      await box.agents.finishTurn(session);
      await box.agents.holdTurn(session);
      await other.ask("Kuvo.newPanelTab",{panel:"",tab:"third"});
      assert.match(said(await mcp.call("browser_snapshot")),/draft/);
      const kept=tabs.page(await tabs.ask("Kuvo.pages"),targetId);
      assert.equal(kept.url,url+"/");
      assert.equal(kept.session,null);
      await box.agents.finishTurn(session);
    } finally {await other.close();}
  } finally {await tabs.close();await mcp.close();}
});

test("a bot reuses the viewed personal tab by ID and its own tab stays separate after disconnect",
  {timeout:90000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs"),{until}=await import("./adapter.mjs");
  const box=await computer("Panel tabs",undefined,()=>({KUVO_BROWSER_IDLE:"5"}));
  conversation(box,{id:"ses_browser", title:"Browser", directory:box.home});
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const resident=box.start(),record=await resident.ready(),ask=box.connect(record);
  await ask("GET","kuvo/info");
  const mcp=await browserMcp(box);
  const url=await webPage(t);
  let first,second,discovery;
  try {
    discovery=await openView(record,false,"?panelTabs=ses_panel");
    assert.deepEqual((await discovery.until(m=>m.method==="Kuvo.panelTabs")).params.tabs,[]);
    await discovery.close();discovery=null;
    assert.ok(!fs.existsSync(path.join(box.home,"run","browser.pid")),"discovery doesn't launch Chrome");
    first=await openView(record);
    first.send({id:1,method:"Kuvo.newPanelTab",params:{panel:"ses_panel",tab:"one"}});
    const a=(await first.until(m=>m.id===1)).result.targetId;
    first.send({id:2,method:"Kuvo.go",params:{targetId:a,input:url}});
    assert.ok((await first.until(m=>m.id===2)).result);
    second=await openView(record);
    second.send({id:1,method:"Kuvo.newPanelTab",params:{panel:"ses_panel",tab:"two"}});
    const b=(await second.until(m=>m.id===1)).result.targetId;
    assert.notEqual(a,b);
    second.send({id:9,method:"Kuvo.newPanelTab",params:{panel:"ses_panel",tab:"two"}});
    assert.equal((await second.until(m=>m.id===9)).result.targetId,b,"retry does not create another tab");
    await second.until(m=>m.method==="Kuvo.pages"&&m.params.pages.some(p=>p.targetId===a&&p.url.replace(/\/$/,"")===url)&&m.params.pages.some(p=>p.targetId===b&&p.url==="about:blank"));
    first.send({id:20,method:"Kuvo.view",params:{targetId:a,width:480,height:320,session:"ses_browser"}});
    assert.ok((await first.until(m=>m.id===20)).result);
    const factsNow=async id=>{
      first.send({id,method:"Kuvo.pages"});
      return (await first.until(m=>m.id===id)).result;
    };
    const before=await factsNow(21);
    assert.equal(before.active,a);
    const ids=before.pages.map(page=>page.targetId);
    const listed=said(await mcp.call("browser_tabs"));
    const personal=Number(listed.split("\n").find(line=>line.includes(url))?.match(/^\[(\d+)\]/)?.[1]);
    assert.equal(ids[personal-1],a);
    said(await mcp.call("browser_snapshot"));
    const reused=await factsNow(22);
    assert.equal(reused.active,a);
    assert.deepEqual(reused.pages.map(page=>page.targetId),ids);
    said(await mcp.call("browser_new_tab",{url:url+"?agent"}));
    assert.notEqual((await factsNow(23)).active,a);
    said(await mcp.call("browser_tabs",{action:"switch",tab:personal}));
    said(await mcp.call("browser_snapshot"));
    assert.equal((await factsNow(24)).active,a);
    said(await mcp.call("browser_tabs",{action:"close",tab:personal}));
    assert.ok((await factsNow(25)).pages.some(page=>page.targetId===a&&page.panelTab==="one"));
    first.send({id:3,method:"Kuvo.pages"});
    const facts=(await first.until(m=>m.id===3)).result.pages;
    assert.equal(facts.find(p=>p.targetId===b).url,"about:blank");
    assert.ok(facts.some(p=>p.url.includes("?agent")&&!p.panel));
    await second.close();second=null;
    discovery=await openView(record,false,"?panelTabs=ses_panel");
    assert.deepEqual((await discovery.until(m=>m.method==="Kuvo.panelTabs")).params.tabs,["one","two"]);
    await discovery.close();discovery=null;
    first.send({id:4,method:"Kuvo.closePanelTab",params:{tab:"two"}});
    assert.ok((await first.until(m=>m.id===4)).result);
    first.send({id:5,method:"Kuvo.pages"});
    const remaining=(await first.until(m=>m.id===5)).result.pages;
    assert.ok(remaining.some(p=>p.targetId===a));
    assert.ok(!remaining.some(p=>p.targetId===b));
    first.send({id:6,method:"Kuvo.newPanelTab",params:{panel:"ses_panel",tab:"two"}});
    assert.ok((await first.until(m=>m.id===6)).error);
    assert.ok(remaining.some(p=>p.url.includes("?agent")));
    // The stable ID also survives Chrome's ordinary idle shutdown.
    await first.close();first=null;
    await until(()=>!fs.existsSync(path.join(box.home,"run","browser.pid")),"Chrome stayed open",30000);
    discovery=await openView(record,false,"?panelTabs=ses_panel");
    assert.deepEqual((await discovery.until(m=>m.method==="Kuvo.panelTabs")).params.tabs,["one"]);
    await discovery.close();discovery=null;
    first=await openView(record);
    const restored=await first.until(m=>m.method==="Kuvo.pages"&&m.params.pages.some(p=>p.panelTab==="one"&&p.url.replace(/\/$/,"")===url));
    assert.notEqual(restored.params.pages.find(p=>p.panelTab==="one").targetId,a);
  } finally {
    await discovery?.close();await second?.close();await first?.close();await mcp.close();
  }
});

// Chrome names a page only when asked: the target fact it sends as the page commits carries the
// host in place of a title it hasn't read yet, and nothing follows once the page's <title> is read.
// A viewer's tab is named after its page once loaded, every time, and never goes back to the host.
test("a loaded page's tab keeps its own title, and an untitled page is named after its host",{timeout:90000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs"),http=await import("node:http"),{once}=await import("node:events");
  const server=http.createServer((req,res)=>{res.writeHead(200,{"content-type":"text/html"});res.end(req.url==="/untitled"?"<!doctype html><h1>No title here</h1>":`<!doctype html><title>${req.url==="/second"?"Second page":"Served for B"}</title><h1>A titled page</h1>`);});
  server.listen(0,"127.0.0.1");await once(server,"listening");t.after(()=>new Promise(resolve=>server.close(resolve)));
  const host=`127.0.0.1:${server.address().port}`,url=`http://${host}/`;
  const box=await computer("Titles",undefined,()=>({KUVO_BROWSER_IDLE:"15"}));
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const record=await box.start().ready();
  await box.connect(record)("GET","kuvo/info");
  let view,id=10;
  try{
    view=await openView(record);
    const first=await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.length);
    const target=first.params.active||first.params.pages[0].targetId;
    // Every fact a viewer is told about the tab, in order, while it goes to `address` and settles.
    const visit=async(address,title)=>{
      const seen=[];
      const take=m=>{const page=m.params.pages.find(p=>p.targetId===target);if(page)seen.push([page.url,page.title]);};
      view.send({id:++id,method:"Kuvo.go",params:{targetId:target,input:address}});
      assert.ok((await view.until(m=>m.id===id)).result);
      try{
        while(!seen.some(([u,n])=>u===address&&n===title))take(await view.until(m=>m.method==="Kuvo.pages"));
      }catch(error){assert.fail(`The tab at ${address} never said ${JSON.stringify(title)}; it said ${JSON.stringify(seen)}`);}
      // Later facts may come (loading ends), but none takes the title back.
      await new Promise(resolve=>setTimeout(resolve,1500));
      while(view.has(m=>m.method==="Kuvo.pages"))take(await view.until(m=>m.method==="Kuvo.pages"));
      const after=seen.slice(seen.findIndex(([u,n])=>u===address&&n===title));
      assert.deepEqual(after.filter(([u,n])=>u!==address||n!==title),[],`after its title, the tab said ${JSON.stringify(seen)}`);
      view.send({id:++id,method:"Kuvo.pages"});
      const now=(await view.until(m=>m.id===id)).result.pages.find(p=>p.targetId===target);
      assert.deepEqual([now.url,now.title],[address,title]);
    };
    await visit(url,"Served for B");
    // An untitled page is named after its address, as Chrome names it, not after the page before.
    await visit(url+"untitled",`${host}/untitled`);
    await visit(url+"second","Second page");
  }finally{
    await view?.close();
  }
});

// Give Chrome time to report the first title while the page is loading. A synchronous
// replacement inside load can suppress that page's load event altogether. Forward
// in the next task so both visits reach Kuvo, even if Chrome has moved on when asked.
test("a page that moves on as it loads is in history under its own title, and so is the next",{timeout:90000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs"),http=await import("node:http"),{once}=await import("node:events"),{until}=await import("./adapter.mjs");
  let port,finish;
  const titled=new Promise(resolve=>{finish=resolve;});
  const server=http.createServer(async(req,res)=>{
    if(req.url==="/forward.js"){
      await titled;
      res.writeHead(200,{"content-type":"text/javascript"});
      return res.end(`addEventListener("load",()=>setTimeout(()=>location.replace("http://127.0.0.1:${port}/next"),0))`);
    }
    res.writeHead(200,{"content-type":"text/html"});
    res.end(req.url==="/next"?"<!doctype html><title>Next page</title><h1>Next</h1>":
      '<!doctype html><title>Moving page</title><h1>Moving on</h1><script async src="/forward.js"></script>');
  });
  server.listen(0,"127.0.0.1");await once(server,"listening");port=server.address().port;t.after(()=>new Promise(resolve=>server.close(resolve)));
  const box=await computer("Moving",undefined,()=>({KUVO_BROWSER_IDLE:"15"}));
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const record=await box.start().ready(),ask=box.connect(record);
  await ask("GET","kuvo/info");
  let view;
  try{
    view=await openView(record);
    const first=await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.length);
    const target=first.params.active||first.params.pages[0].targetId;
    view.send({id:1,method:"Kuvo.go",params:{targetId:target,input:`http://localhost:${port}/`}});
    assert.ok((await view.until(m=>m.id===1)).result);
    await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.some(p=>p.targetId===target&&p.url===`http://localhost:${port}/`&&p.title==="Moving page"));
    finish();
    await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.some(p=>p.targetId===target&&p.url===`http://127.0.0.1:${port}/next`&&p.title==="Next page"));
    let sites=[];
    try{
      await until(async()=>{sites=(await ask("GET","kuvo/browser/history")).json.sites;return sites.length===2;},"two sites in history",10000);
    }catch{}
    assert.deepEqual(sites.map(s=>[s.host,s.title]).sort(),[[`127.0.0.1:${port}`,"Next page"],[`localhost:${port}`,"Moving page"]]);
  }finally{
    finish();
    await view?.close();
  }
});

// How the box keeps its browser's tabs, against a stand-in Chrome the test steers (Windows has no
// executable fixture for Chrome's pipe). The box, its view socket and its tools are real.
const tabCases = {timeout:60000,skip:process.platform==="win32"};
// (`confirmed`: whether the person confirmed Full Access on it, as the mode a scenario gives its session needs.)
async function tabsBench(t, idle = "15", failures, { confirmed, ...fields } = {}) {
  const {tabsBrowser}=await import("./stand-ins/browser-tabs-stand-in.mjs");
  const {computer}=await bench(t);
  const box=await computer("Tabs",undefined,()=>({KUVO_BROWSER_IDLE:idle}));
  if (confirmed ?? fields.metadata) await confirmModes(box);
  box.agents.seed("ses_browser", {title:"Browser",directory:box.home, ...fields});
  const chrome=tabsBrowser(box.home, failures);
  const record=await box.start().ready();
  await box.connect(record)("GET","kuvo/info");
  return {box,record,chrome};
}
/** A viewer, and what it's told of the tabs: each `Kuvo.pages`, in order. */
async function watchTabs(record) {
  const view=await openView(record);
  let id=0;
  const ask=async(method,params={})=>{const mine=++id;view.send({id:mine,method,params});const answer=await view.until(m=>m.id===mine);assert.ok(answer.result,JSON.stringify(answer));return answer.result;};
  // How the tabs stand, as last told. `told` reads on from there, in order, until `check` holds: an
  // older fact is never taken for a later one.
  let facts=null;
  const next=async()=>facts=(await view.until(m=>m.method==="Kuvo.pages")).params;
  const told=async check=>{
    try {while(!facts||!check(facts))await next();}
    catch(error){throw new Error("Last tab facts: "+JSON.stringify(facts),{cause:error});}
    return facts;
  };
  const page=(facts,target)=>facts.pages.find(p=>p.targetId===target);
  return {view,ask,next,told,page,close:()=>view.close()};
}
const site="http://tabs.test";

const noSandbox = "[1:1:FATAL:content/browser/zygote_host/zygote_host_impl_linux.cc:133] No usable sandbox!";
for (const failure of ["user namespace available, browser failed for another reason", noSandbox])
  test("a passing Chrome start failure keeps protection on the next attempt: " + failure,
    { ...tabCases, skip: process.platform === "win32" || process.geteuid() === 0 }, async t => {
      const {box,record} = await tabsBench(t, "15", [failure]);
      const tabs = await watchTabs(record);
      try {
        await tabs.told(f => f.active);
        assert.equal(readFileSync(path.join(box.home,"browser","home","attempts"), "utf8"), "on\non\n");
      } finally { await tabs.close(); }
    });

// The Linux container run also covers a kernel that denies namespace creation
// and a system helper installed (or deliberately misconfigured) in the image.
test("the computer describes browser protection only while Chrome runs without it",
  { ...tabCases, skip: process.platform !== "linux" }, async t => {
    const {openLine,until} = await import("./adapter.mjs");
    const blocked = process.env.KUVO_TEST_BROWSER_BLOCKED === "1";
    const root = process.geteuid() === 0;
    const {box,record,chrome} = await tabsBench(t, "1", blocked ? [noSandbox,noSandbox] : []);
    const read = async () => {
      const page = await box.connect(record)("GET","kuvo/settings/computer");
      assert.equal(page.status, 200, page.text);
      return page.json.line;
    };
    assert.equal(await read(), undefined);
    const stream = await openLine(record,"?lines=1","kuvo/settings/tabs/overview/events",{},45000);
    t.after(() => stream.close());
    const frames = stream.frames();
    const ready = await until(async () => {
      const tab = (await frames.next()).value;
      return tab.retryAfter === 10000 && tab.sections[0];
    }, "the computer never finished loading");
    assert.equal(ready.line, undefined);
    const tabs = await watchTabs(record);
    try {
      await tabs.told(f => f.active);
      const started = await chrome.step("launch");
      assert.equal(started.protected, !(root || blocked));
      const helper = process.env.KUVO_TEST_BROWSER_HELPER;
      if (helper !== undefined) assert.equal(started.helper, helper || null);
      const line = await read();
      if (root || blocked) {
        assert.match(line, /Chrome/);
        const update = (await frames.next()).value;
        assert.equal(update.firstLine,line);
        assert.deepEqual(update.sections,[]);
        assert.ok(Buffer.byteLength(JSON.stringify(update)) < 200);
      } else assert.equal(line, undefined);
    } finally { await tabs.close(); }
    await chrome.stopped();
    if (root || blocked) assert.equal((await frames.next()).value.firstLine, "");
    assert.equal(await read(), undefined);
    if (blocked && !root) {
      const again = await watchTabs(record);
      try {
        await again.told(f => f.active);
        assert.equal((await chrome.step("launch")).protected, true);
        assert.equal(await read(), undefined);
      } finally { await again.close(); }
    }
  });

for(const replaced of [true,false])test(replaced
  ? "a redirect keeps the original title when the navigation entry is already replaced"
  : "a redirect keeps the title reported before the tab changes address",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t),tabs=await watchTabs(record);
  try{
    const id=(await tabs.told(f=>f.active)).active;
    const url=site+"/",next="http://other.test/receipt";
    await chrome.step("redirect",{id,url,title:"Moving page",next,replaced});
    await tabs.told(f=>tabs.page(f,id)?.title==="Page /receipt"&&!tabs.page(f,id).loading);
    const {sites}=(await box.connect(record)("GET","kuvo/browser/history")).json;
    assert.deepEqual(sites.map(s=>[s.url,s.title,s.visits]).sort(),[[next,"Page /receipt",1],[url,"Moving page",1]]);
    assert.equal((await chrome.step("calls"))["Runtime.enable"]??0,0,"ordinary browsing subscribed to the runtime");
  }finally{await tabs.close();}
});

test("the browser opens files outside a session's folder only while the session has Full Access here",tabCases,async t=>{
  const {box,record}=await tabsBench(t,"15",undefined,{confirmed:false,permissions:[],metadata:{kuvo:{approval:"fullAccess",applied:"fullAccess"}}});
  const {pathToFileURL}=await import("node:url");
  const ask=box.connect(record),mcp=await browserMcp(box),app={"x-kuvo-from":"app"};
  const url=pathToFileURL(path.resolve("/kuvo-fixture-elsewhere/notes.html")).href;
  const opens=async()=>{
    const answer=await mcp.call("browser_navigate",{url}),words=answer.content.map(c=>c.text??"").join("\n");
    if(answer.isError)assert.match(words,/is outside this conversation's folder, and this session asks before reading files elsewhere/);
    return !answer.isError;
  };
  const change=async(route,body)=>{const answer=await ask("PATCH",route,body,app);assert.equal(answer.status,200,answer.text);};
  try{
    // Set to it, on a computer where the person hasn't confirmed it: as one that moved here is.
    assert.equal(await opens(),false);
    await change("kuvo/approval",{fullAccess:true});
    assert.equal(await opens(),true);
    await change("kuvo/approval",{fullAccess:false});
    assert.equal(await opens(),false);
    await change("kuvo/approval",{fullAccess:true});
    const chosen=await ask("PUT","kuvo/sessions/ses_browser/approval",{approval:"askFirst"},app);assert.equal(chosen.status,200,chosen.text);
    assert.equal(await opens(),false);
  }finally{await mcp.close();}
});

test("an agent sees the most recently used local pane on a shared page",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t);
  const mcp=await browserMcp(box);
  const first=await watchTabs(record),second=await watchTabs(record);
  try{
    said(await mcp.call("browser_navigate",{url:site+"/article"}));
    const [{targetId}]=await chrome.step("tabs");
    const read=async()=>said(await mcp.call("browser_snapshot"));
    await first.ask("Kuvo.view",{targetId,width:400,height:700,scale:2});
    await second.ask("Kuvo.view",{targetId,width:900,height:600,scale:1});
    assert.match(await read(),/900x600 @1 zoom 1/);
    await first.ask("Kuvo.input",{targetId,kind:"mouse",type:"mouseMoved",x:100,y:50});
    assert.match(await read(),/400x700 @2 zoom 1/);
    await first.ask("Kuvo.view",{});
    assert.match(await read(),/900x600 @1 zoom 1/);
  }finally{await first.close();await second.close();await mcp.close();}
});

test("a watched tab keeps its viewport through a click and resizes before the next read",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t),{until}=await import("./adapter.mjs");
  const mcp=await browserMcp(box);
  const tabs=await watchTabs(record);
  try{
    said(await mcp.call("browser_navigate",{url:site+"/shop"}));
    const [{targetId:id}]=await chrome.step("tabs");
    const view=(width,height,scale,zoom)=>tabs.ask("Kuvo.view",{targetId:id,width,height,scale,zoom});
    await view(420,720,2,1.25);
    await tabs.view.until(m=>m.binary);
    const cast=(await chrome.step("log")).find(c=>c.method==="Page.startScreencast").params;
    assert.deepEqual([cast.maxWidth,cast.maxHeight],[840,1440]);
    await chrome.step("click",{id,click:"hold"});
    const click=mcp.call("browser_click",{index:1});
    await until(()=>chrome.step("clicking",{id}),"The agent did not reach the click");
    await view(500,700,2,1);
    await view(640,760,1.5,1);
    const widths=async()=>(await chrome.step("log")).filter(c=>c.method==="Emulation.setDeviceMetricsOverride").map(c=>c.params.width);
    const during=await widths();
    await chrome.step("releaseClick",{id});
    const result=said(await click);
    assert.deepEqual(during,[1280,420]);
    assert.match(result,/420x720 @2 zoom 1\.25/);
    assert.deepEqual(await widths(),[1280,420,640]);
    assert.match(said(await mcp.call("browser_snapshot")),/640x760 @1\.5 zoom 1/);
    await tabs.ask("Kuvo.view",{});
    assert.match(said(await mcp.call("browser_snapshot")),/1280x800 @2 zoom 1/);
  }finally{await tabs.close();await mcp.close();}
});

test("a zoom chosen as a page opens survives its document arriving and a panel resize",tabCases,async t=>{
  const {record,chrome}=await tabsBench(t);
  const tabs=await watchTabs(record);
  try{
    const targetId=(await tabs.told(f=>f.active)).active;
    const show=width=>tabs.ask("Kuvo.view",{targetId,width,height:760});
    const zoom=to=>tabs.ask("Kuvo.zoom",{targetId,to});
    await show(600);
    const url=site+"/notes";
    await chrome.step("commitOnResize",{id:targetId,url});
    await tabs.told(f=>tabs.page(f,targetId).url===url);
    const closer=zoom("in");
    await tabs.told(f=>tabs.page(f,targetId).loading);
    await tabs.told(f=>!tabs.page(f,targetId).loading);
    await chrome.step("finishResize",{id:targetId});
    await closer;
    await show(660);
    await zoom("actual");
    const layouts=(await chrome.step("log")).filter(c=>c.method==="Emulation.setDeviceMetricsOverride");
    assert.deepEqual(layouts.map(({params:p})=>[p.width,p.deviceScaleFactor]),
      [[600,1],[545,1.1],[600,1.1],[660,1]]);
  }finally{await tabs.close();}
});

test("a link followed in a page offers Back, and the page loads until its last frame stops",tabCases,async t=>{
  const {record,chrome}=await tabsBench(t);
  const tabs=await watchTabs(record);
  try{
    const id=(await tabs.told(f=>f.pages.length===1)).active;
    await tabs.ask("Kuvo.go",{targetId:id,input:site+"/first"});
    await tabs.ask("Kuvo.go",{targetId:id,input:site+"/second"});
    await tabs.ask("Kuvo.go",{targetId:id,back:true});
    await tabs.told(f=>{const p=tabs.page(f,id);return p.url===site+"/first"&&p.canGoForward;});
    // Nothing is asked of the box: the page itself goes on, which leaves nothing to go forward to.
    await chrome.step("follow",{id,url:site+"/linked"});
    await tabs.told(f=>{const p=tabs.page(f,id);return p.url===site+"/linked"&&p.title==="Page /linked"&&p.canGoBack&&!p.canGoForward&&!p.loading;});
    for(const frameId of [id,"ad"])await chrome.step("tell",{id,method:"Page.frameStartedLoading",params:{frameId}});
    await tabs.told(f=>tabs.page(f,id).loading);
    await chrome.step("tell",{id,method:"Page.frameStoppedLoading",params:{frameId:"ad"}});
    // (Told after the frame's stop: whatever it changed is known by now.)
    await chrome.step("open",{url:site+"/other"});
    const meanwhile=await tabs.told(f=>f.pages.length===2);
    assert.equal(tabs.page(meanwhile,id).loading,true,"a frame that stops doesn't stop its page");
    await chrome.step("tell",{id,method:"Page.frameStoppedLoading",params:{frameId:id}});
    await tabs.told(f=>!tabs.page(f,id).loading);
  }finally{await tabs.close();}
});

test("a new popup holds local files before its first request",tabCases,async t=>{
  const {record,chrome}=await tabsBench(t),{until}=await import("./adapter.mjs");
  const tabs=await watchTabs(record);
  try{
    const opener=(await tabs.told(f=>f.active)).active;
    const id=await chrome.step("open",{url:"",opener});
    const session="session-"+id;
    await chrome.step("attached",{id:opener,session,targetId:id,type:"page"});
    const setup=await until(async()=>{
      const commands=(await chrome.step("log")).filter(c=>c.sessionId===session);
      const run=commands.findIndex(c=>c.method==="Runtime.runIfWaitingForDebugger");
      return run>=0&&commands.slice(0,run);
    },"The popup never resumed");
    assert.ok(setup.some(c=>c.method==="Fetch.enable"&&c.params.patterns.some(p=>p.urlPattern==="file://*")));
    assert.ok(setup.some(c=>c.method==="Emulation.setUserAgentOverride"&&c.params.userAgentMetadata));

    // If Chrome refuses interception, even a new page with no address must stay paused.
    const denied=await chrome.step("open",{url:"",opener});
    await chrome.step("refuseHold",{id:denied});
    await chrome.step("attached",{id:opener,session:"session-"+denied,targetId:denied,type:"page"});
    await until(async()=>!(await chrome.step("tabs")).some(p=>p.targetId===denied),"Unprotected popup stayed open");
    assert.ok(!(await chrome.step("log")).some(c=>c.sessionId==="session-"+denied&&c.method==="Runtime.runIfWaitingForDebugger"));
  }finally{await tabs.close();}
});

test("a local page can open an allowed file in a new tab but a protected file never runs",{timeout:60000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs"),{pathToFileURL}=await import("node:url");
  const {write}=await import("./adapter.mjs");
  const box=await computer("FilePopup");
  const work=path.join(box.home,"work"),shop=path.join(work,"index.html");
  const allowed=pathToFileURL(path.join(work,"allowed.html"));
  const secret=pathToFileURL(path.join(box.home,"box","vault","fixture.html"));
  write(path.join(work,"allowed.html"),"<title>Allowed</title>");
  write(path.join(box.home,"box","vault","fixture.html"),'<title>Protected</title><script>opener.postMessage("ran","*")</script>');
  write(shop,`<title>Ready</title><script>
    const files=["${allowed}","${secret}"];
    addEventListener("message",e=>{if(e.data==="ran")document.title="Unexpected"});
    </script><button style="position:fixed;inset:0" onclick="window.open(files.shift(), '_blank', files.length ? 'noopener' : '')">Open</button>`);
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const record=await box.start().ready();
  const tabs=await watchTabs(record);
  try{
    const targetId=(await tabs.told(f=>f.active)).active;
    await tabs.ask("Kuvo.view",{targetId,width:480,height:320});
    await tabs.ask("Kuvo.go",{targetId,input:pathToFileURL(shop).href});
    await tabs.told(f=>tabs.page(f,targetId)?.title==="Ready"&&!tabs.page(f,targetId).loading);
    for(const file of [allowed,secret]){
      await tabs.ask("Kuvo.view",{targetId,width:480,height:320});
      for(const type of ["mousePressed","mouseReleased"])
        await tabs.ask("Kuvo.input",{targetId,kind:"mouse",type,x:200,y:150,button:"left",clickCount:1});
      const opened=await tabs.told(f=>f.pages.some(p=>p.url===file.href&&p.title&&!p.title.endsWith(".html")&&!p.loading));
      const popup=opened.pages.find(p=>p.url===file.href);
      if(file===allowed)assert.equal(popup.title,"Allowed");
      else assert.notEqual(popup.title,"Protected");
      await tabs.ask("Kuvo.closeTab",{targetId:popup.targetId});
    }
    assert.equal(tabs.page(await tabs.ask("Kuvo.pages"),targetId).title,"Ready");
  }finally{await tabs.close();}
});

test("a local HTML preview opens in an isolated browser context and blocks loopback and files outside its folder",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t);
  const fs=await import("node:fs"),{write,until}=await import("./adapter.mjs"),{pathToFileURL}=await import("node:url");
  const work=path.join(box.home,"work");
  const html=path.join(work,"index.html"),asset=path.join(work,"asset.png"),outside=path.join(box.home,"outside.txt");
  write(html,"<title>Preview</title>");
  write(asset,"asset");
  write(outside,"outside");
  const tabs=await watchTabs(record);
  try {
    const {targetId}=await tabs.ask("Kuvo.newPreviewTab",{panel:"ses_preview",tab:"preview-one",path:html});
    await tabs.told(f=>tabs.page(f,targetId)?.panelTab==="preview-one");
    const listed=await chrome.step("tabs");
    const preview=listed.find(tab=>tab.targetId===targetId);
    assert.ok(preview.browserContextId,"the preview tab lives in a browser context of its own");
    assert.ok(listed.some(tab=>!tab.browserContextId),"the default profile's tab has no browser context id");
    assert.notEqual(preview.browserContextId,listed.find(tab=>!tab.browserContextId).browserContextId);
    assert.equal((await chrome.step("calls"))["Target.createBrowserContext"],1);
    const decided=async(requestId,address)=>{
      await chrome.step("paused",{id:targetId,requestId,url:address});
      return until(async()=>(await chrome.step("fetch")).find(outcome=>outcome.requestId===requestId),`request ${requestId} wasn't decided`);
    };
    for(const [requestId,address] of [
      ["loopback-v4","http://127.0.0.1:9/"],
      ["loopback-v6","http://[::1]:9/"],
      ["loopback-name","http://localhost:9/"],
      ["unspecified-v4","http://0.0.0.0:9/"],
      ["loopback-mapped","http://[::ffff:127.0.0.1]:9/"],
      ["outside-folder",pathToFileURL(outside).href],
      ["other-host","file://other.test/share/page.html"],
      ["unparseable","not a url"],
    ]) {
      assert.equal((await decided(requestId,address)).blocked,true,address);
    }
    assert.equal((await decided("inside-folder",pathToFileURL(asset).href)).blocked,false);
    // A popup from a preview is closed before it runs; a worker is held with the preview's file
    // rules before it runs.
    const commandLog=()=>chrome.step("log");
    const beforePopup=(await commandLog()).length;
    await chrome.step("attached",{id:targetId,session:"popup-session",targetId:"popup-1",type:"page"});
    await until(async()=>(await commandLog()).slice(beforePopup).some(command=>command.method==="Target.closeTarget"&&command.params.targetId==="popup-1"),"The preview's popup wasn't closed");
    const popupCommands=(await commandLog()).slice(beforePopup);
    assert.ok(!popupCommands.some(command=>command.method==="Runtime.runIfWaitingForDebugger"&&command.sessionId==="popup-session"));
    const beforeWorker=(await commandLog()).length;
    await chrome.step("attached",{id:targetId,session:"worker-1",targetId:"worker-1",type:"worker"});
    const workerLog=await until(async()=>{
      const found=(await commandLog()).slice(beforeWorker).filter(command=>command.sessionId==="worker-1");
      return found.some(command=>command.method==="Runtime.runIfWaitingForDebugger")&&found;
    },"The preview's worker wasn't run");
    const enableAt=workerLog.findIndex(command=>command.method==="Fetch.enable");
    const autoAt=workerLog.findIndex(command=>command.method==="Target.setAutoAttach");
    const runAt=workerLog.findIndex(command=>command.method==="Runtime.runIfWaitingForDebugger");
    assert.ok(enableAt>=0&&autoAt>=0&&runAt>=0&&enableAt<runAt&&autoAt<runAt,JSON.stringify(workerLog));
    tabs.view.send({id:999,method:"Kuvo.newPreviewTab",params:{panel:"ses_preview",tab:"preview-folder",path:work}});
    assert.ok((await tabs.view.until(m=>m.id===999)).error,"a folder is not a regular HTML file");
  } finally {await tabs.close();}
});

test("a local HTML preview loads its sibling file but its network fetch and WebSocket fail",{timeout:90000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs"),http=await import("node:http"),{once}=await import("node:events"),{pathToFileURL}=await import("node:url");
  const {write}=await import("./adapter.mjs");
  const box=await computer("Preview network",undefined,()=>({KUVO_BROWSER_IDLE:"15"}));
  const work=path.join(box.home,"work");
  write(path.join(work,"sibling.js"),'window.siblingLoaded="yes";');
  let hits=0;
  const server=http.createServer((request,response)=>{hits++;response.end("server");});
  server.listen(0,"127.0.0.1");await once(server,"listening");
  t.after(()=>new Promise(resolve=>{server.closeAllConnections();server.close(resolve);}));
  const port=server.address().port;
  write(path.join(work,"popup.html"),`<!doctype html><title>Popup loaded</title><script>fetch("http://127.0.0.1:${port}/popup").catch(()=>{});</script>`);
  const html=path.join(work,"index.html");
  write(html,`<!doctype html><title>Loading</title><script src="sibling.js"></script><script>
    const result={};
    async function run(){
      result.fetch=await fetch("http://127.0.0.1:${port}/fetch").then(()=>"opened",()=>"blocked");
      result.socket=await new Promise(resolve=>{
        const ws=new WebSocket("ws://127.0.0.1:${port}/ws");
        let done=false;const end=value=>{if(!done){done=true;resolve(value);}};
        ws.onopen=()=>end("opened");ws.onerror=()=>end("blocked");ws.onclose=()=>end("blocked");
        setTimeout(()=>end("blocked"),4000);
      });
      result.sibling=window.siblingLoaded==="yes"?"loaded":"failed";
      result.rtc=["RTCPeerConnection","webkitRTCPeerConnection","RTCDataChannel"].every(name=>typeof window[name]==="undefined")?"disabled":"available";
      window.open("popup.html","_blank","noopener");
      await new Promise(resolve=>setTimeout(resolve,700));
      document.title=JSON.stringify(result);
    }
    run();
  </script>`);
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const record=await box.start().ready();
  await box.connect(record)("GET","kuvo/info");
  const view=await openView(record);
  try{
    await view.until(m=>m.method==="Kuvo.hello");
    view.send({id:1,method:"Kuvo.newPreviewTab",params:{panel:"ses_preview",tab:"real-preview",path:html}});
    const created=await view.until(m=>m.id===1);
    assert.ok(created.result,JSON.stringify(created));
    const targetId=created.result.targetId;
    const pages=await view.until(m=>m.method==="Kuvo.pages"&&m.params.pages.some(p=>p.targetId===targetId&&p.title.includes('"sibling"')));
    const page=pages.params.pages.find(p=>p.targetId===targetId);
    assert.equal(page.url,pathToFileURL(html).href);
    assert.deepEqual(JSON.parse(page.title),{fetch:"blocked",socket:"blocked",sibling:"loaded",rtc:"disabled"});
    view.send({id:2,method:"Kuvo.pages"});
    const all=await view.until(m=>m.id===2);
    assert.ok(all.result,"pages facts");
    assert.ok(!all.result.pages.some(p=>p.url.endsWith("/popup.html")||p.title==="Popup loaded"),"the noopener popup never loaded: "+JSON.stringify(all.result.pages));
    assert.equal(hits,0,"the preview reached the loopback server");
  }finally{await view.close();}
});

test("closing a popup goes back to the page that opened it, and an older fact doesn't bring a closed tab back",tabCases,async t=>{
  const {record,chrome}=await tabsBench(t);
  const tabs=await watchTabs(record);
  try{
    const first=(await tabs.told(f=>f.pages.length===1)).active;
    const other=await chrome.step("open",{url:site+"/other"});
    const popup=await chrome.step("open",{url:site+"/popup",opener:first});
    await tabs.told(f=>f.pages.length===3);
    await tabs.ask("Kuvo.view",{targetId:popup,width:480,height:320});
    await tabs.told(f=>f.active===popup);
    await tabs.ask("Kuvo.view",{targetId:null});
    await chrome.step("closes",{id:popup});
    assert.equal((await tabs.told(f=>!tabs.page(f,popup))).active,first,"its opener, not the newest tab");
    // Gone from Chrome and from the box's list, then a fact from before it closed arrives.
    const info=await chrome.step("vanishes",{id:other});
    await tabs.ask("Kuvo.go",{targetId:first,reload:true});
    await tabs.told(f=>!tabs.page(f,other));
    await chrome.step("tell",{method:"Target.targetInfoChanged",params:{targetInfo:info}});
    await chrome.step("tell",{method:"Target.targetDestroyed",params:{targetId:other}});
    const last=await chrome.step("open",{url:site+"/last"});
    for(let facts=null;!facts||!tabs.page(facts,last);){facts=await tabs.next();assert.ok(!tabs.page(facts,other),"the closed tab came back");}
  }finally{await tabs.close();}
});

test("a title a shown page changes later names its tab, even with no new picture",tabCases,async t=>{
  const {record,chrome}=await tabsBench(t),{until}=await import("./adapter.mjs");
  const tabs=await watchTabs(record);
  try{
    const id=(await tabs.told(f=>f.pages.length===1)).active;
    await tabs.ask("Kuvo.go",{targetId:id,input:site+"/inbox"});
    await tabs.ask("Kuvo.view",{targetId:id,width:480,height:320});
    // Its pictures, each taken as the app takes one: the next only comes once it's said drawn.
    const picture=async()=>{const m=await tabs.view.until(m=>m.binary);const length=m.binary.readUInt32BE(0);tabs.view.send({method:"Kuvo.frameAck",params:{frameId:JSON.parse(m.binary.subarray(4,4+length)).params.frameId}});};
    await picture();
    await chrome.step("title",{id,title:"(2) Inbox",draws:true});
    await picture();
    await tabs.told(f=>tabs.page(f,id).title==="(2) Inbox");
    await chrome.step("title",{id,title:"(3) Inbox",draws:false});
    await tabs.told(f=>tabs.page(f,id).title==="(3) Inbox");
    assert.equal((await chrome.step("calls"))["Page.captureScreenshot"]??0,0);
  }finally{await tabs.close();}
});

test("after Chrome sleeps, an agent goes on in the tab it was on, which is the one in use",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t,"1");
  const mcp=await browserMcp(box);
  let tabs;
  try{
    said(await mcp.call("browser_navigate",{url:site+"/first"}));
    said(await mcp.call("browser_new_tab",{url:site+"/second"}));
    said(await mcp.call("browser_tabs",{action:"switch",tab:1}));
    await chrome.stopped();
    tabs=await watchTabs(record);
    const facts=await tabs.told(f=>f.pages.length===2&&f.pages.every(p=>p.url.startsWith(site)));
    assert.equal(tabs.page(facts,facts.active).url,site+"/first");
    said(await mcp.call("browser_snapshot"));
    assert.equal((await tabs.ask("Kuvo.pages")).active,facts.active);
  }finally{await tabs?.close();await mcp.close();}
});

test("an agent whose popup closes itself goes on in the page that opened it",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t),{until}=await import("./adapter.mjs");
  const mcp=await browserMcp(box);
  let tabs;
  try{
    said(await mcp.call("browser_navigate",{url:site+"/shop"}));
    const [{targetId:shop}]=await chrome.step("tabs");
    const opened=async()=>{
      await chrome.step("click",{id:shop,click:site+"/sign-in"});
      said(await mcp.call("browser_click",{index:1}));
      await chrome.step("click",{id:shop,click:null});
      return (await chrome.step("tabs")).find(tab=>tab.openerId===shop).targetId;
    };
    // Its own click closes it.
    await chrome.step("click",{id:await opened(),click:"close"});
    said(await mcp.call("browser_click",{index:1}));
    assert.deepEqual((await chrome.step("tabs")).map(p=>p.targetId),[shop]);
    // It closes while the user has it, and the agent waits for it.
    const popup=await opened();
    tabs=await watchTabs(record);
    await tabs.ask("Kuvo.hold",{targetId:popup,on:true});
    const listed=async()=>(await chrome.step("calls"))["Target.getTargets"],before=await listed();
    const waiting=mcp.call("browser_snapshot");
    await until(async()=>await listed()>before,"The agent didn't look for its tab");
    await chrome.step("closes",{id:popup});
    said(await waiting);
    assert.equal((await tabs.ask("Kuvo.pages")).active,shop);
  }finally{await tabs?.close();await mcp.close();}
});

// The same through a real Chrome, with pages of the test's own on loopback: what a page does by
// itself (a later title, a link, a popup that closes itself) is told as the stand-in tells it.
test("real Chrome keeps its tabs current as pages rename themselves, follow links and close popups",{timeout:90000,skip:!chromeBuild},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs"),http=await import("node:http"),{once}=await import("node:events");
  const whole="position:fixed;inset:0;font-size:60px";
  const pages={
    "/":`<title>Inbox</title><button style="${whole}" onclick="this.textContent='Two new';setTimeout(()=>document.title='(2) Inbox')">None new</button>`,
    "/links":`<title>Links</title><a style="${whole}" href="/opener">Go on</a>`,
    "/opener":`<title>Opener</title><button style="${whole}" onclick="window.open('/popup')">Open</button>`,
    "/popup":`<title>Popup</title><button style="${whole}" onclick="window.close()">Close</button>`,
  };
  const server=http.createServer((req,res)=>{res.writeHead(200,{"content-type":"text/html"});res.end("<!doctype html>"+(pages[req.url]??""));});
  server.listen(0,"127.0.0.1");await once(server,"listening");t.after(()=>new Promise(resolve=>{server.closeAllConnections();server.close(resolve);}));
  const url=`http://127.0.0.1:${server.address().port}`;
  const box=await computer("Real tabs",undefined,()=>({KUVO_BROWSER_IDLE:"5"}));
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const record=await box.start().ready();
  await box.connect(record)("GET","kuvo/info");
  const tabs=await watchTabs(record);
  try{
    const id=(await tabs.told(f=>f.pages.length===1)).active;
    const show=targetId=>tabs.ask("Kuvo.view",{targetId,width:480,height:320});
    const click=async targetId=>{for(const type of ["mousePressed","mouseReleased"])tabs.view.send({method:"Kuvo.input",params:{targetId,kind:"mouse",type,x:200,y:150,button:"left",clickCount:1}});};
    const at=(target,address,title)=>tabs.told(f=>{const p=tabs.page(f,target);return p&&p.url===url+address&&p.title===title&&!p.loading;});
    await tabs.ask("Kuvo.go",{targetId:id,input:url+"/"});
    await at(id,"/","Inbox");
    await show(id);
    await click(id);
    await at(id,"/","(2) Inbox");
    await tabs.ask("Kuvo.go",{targetId:id,input:url+"/links"});
    await at(id,"/links","Links");
    await tabs.ask("Kuvo.go",{targetId:id,back:true});
    await tabs.told(f=>tabs.page(f,id).url===url+"/"&&tabs.page(f,id).canGoForward);
    await tabs.ask("Kuvo.go",{targetId:id,forward:true});
    await at(id,"/links","Links");
    await click(id);
    await tabs.told(f=>{const p=tabs.page(f,id);return p.url===url+"/opener"&&p.canGoBack&&!p.canGoForward;});
    await at(id,"/opener","Opener");
    // Another tab, newer than the opener: the popup still gives way to the page that opened it.
    await tabs.ask("Kuvo.newPanelTab",{panel:"ses_panel",tab:"one"});
    await show(id);
    await click(id);
    const popup=(await tabs.told(f=>f.pages.some(p=>p.opener===id&&p.title==="Popup"))).pages.find(p=>p.opener===id).targetId;
    await at(popup,"/popup","Popup");
    await show(popup);
    await tabs.told(f=>f.active===popup);
    // Wait for the popup itself to draw after its viewport changes.
    await tabs.view.until(m=>m.binary && JSON.parse(m.binary.subarray(4,4+m.binary.readUInt32BE())).params.targetId===popup);
    await click(popup);
    assert.equal((await tabs.told(f=>!tabs.page(f,popup))).active,id);
  }finally{await tabs.close();}
});

// Tiny WebSocket client for the same authenticated loopback boundary as the app.
test("site data lists and removes only matching sites without starting Chrome", {timeout:60000}, async t=>{
  const {computer}=await bench(t);
  const fs=await import("node:fs"),{DatabaseSync}=await import("node:sqlite");
  const box=await computer("Site data");
  const profile=path.join(box.home,"browser","profile","Default"),network=path.join(profile,"Network");
  fs.mkdirSync(network,{recursive:true});
  const file=path.join(network,"Cookies"), db=new DatabaseSync(file);
  db.exec("CREATE TABLE cookies(host_key TEXT,name TEXT,path TEXT,expires_utc INTEGER,has_expires INTEGER,is_persistent INTEGER,value TEXT)");
  const expires=(Date.now()+86400000+11644473600000)*1000;
  const insert=db.prepare("INSERT INTO cookies VALUES(?,?, '/',?,1,1,'fixture')");
  for(const [host,name] of [[".example.test","fixture-login"],["api.example.test","fixture-setting"],["other.test","theme"]])insert.run(host,name,expires);
  insert.run("expired.test","expired",expires-172800000000);
  db.close();
  const indexed=path.join(profile,"IndexedDB");
  for(const name of ["https_api.example.test_0.indexeddb.leveldb","https_other.test_0.indexeddb.leveldb"])fs.mkdirSync(path.join(indexed,name),{recursive:true});
  const ask=box.connect(await box.start().ready());
  assert.deepEqual((await ask("GET","kuvo/browser/sites")).json,{sites:[{site:"example.test",kinds:["cookies","storage"]},{site:"other.test",kinds:["cookies","storage"]}]});
  assert.equal((await ask("DELETE","kuvo/browser/sites/test")).status,400);
  assert.deepEqual((await ask("DELETE","kuvo/browser/sites/example.test")).json,{sites:[{site:"other.test",kinds:["cookies","storage"]}]});
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(box.home,"browser","clear-sites.json"),"utf8")).sort(),["api.example.test","example.test"]);
  assert.ok(!fs.existsSync(path.join(indexed,"https_api.example.test_0.indexeddb.leveldb")));
  assert.ok(fs.existsSync(path.join(indexed,"https_other.test_0.indexeddb.leveldb")));
  assert.deepEqual((await ask("DELETE","kuvo/browser/sites")).json,{sites:[]});
  assert.ok(!fs.existsSync(indexed));
  assert.ok(!fs.existsSync(path.join(box.home,"run","browser.pid")));
});

test("a Mac opens only its registered browser app, once, and forwards the browser tool", {timeout:90000,skip:process.platform!=="darwin"}, async t=>{
  const {computer,relay}=await bench(t),fs=await import("node:fs");
  const {boxBinary,startBox,request,write,until}=await import("./adapter.mjs");
  const http=await import("node:http"),crypto=await import("node:crypto"),{once}=await import("node:events");
  const box=await computer("Mac browser"),binary=boxBinary();
  write(path.join(box.home,"box","kind"),"mac\n");
  const bundle=path.join(box.env.HOME,"Fixture Browser.app"), desktop=path.join(box.env.HOME,"Fixture Desktop.app");
  const password="fixture-helper-password",token="fixture-browser-tool-token";
  let starts=0, calls=0, record, tools, refuseOpen=false, ambiguous=false;
  const app={"x-kuvo-from":"app"},mac={"x-kuvo-from":"mac"};
  const host=http.createServer(async(req,res)=>{
    let body="";for await(const chunk of req)body+=chunk;
    const value=JSON.parse(body||"{}");
    res.setHeader("content-type","application/json");
    if(req.url==="/hello"){
      const proof=crypto.createHmac("sha256",password).update(`kuvo-host-hello\0${value.nonce}\0${host.address().address}:${host.address().port}`).digest("hex");
      res.end(JSON.stringify({proof}));
    }else if(req.url==="/app/open" && req.headers.authorization==="Bearer "+password){
      starts++;
      assert.equal(value.bundle,bundle);
      if(refuseOpen){res.statusCode=500;res.end(JSON.stringify({message:"fixture refused"}));return;}
      const answer=await request(record,"POST","kuvo/box/app",{bundle,tools},app);
      assert.equal(answer.status,200,answer.text);
      res.end("{}");
    }else if(req.url==="/tools" && req.headers.authorization==="Bearer "+token){
      calls++;
      assert.equal(value.method,"tools/call");
      assert.equal(value.params.name,"browser_snapshot");
      assert.equal(req.headers["x-kuvo-session"],"ses_browser");
      if(ambiguous){res.end("{}");return;}
      res.end(JSON.stringify({jsonrpc:"2.0",id:value.id,result:{content:[{type:"text",text:"Fixture Mac browser"}],isError:false}}));
    }else{res.statusCode=403;res.end("{}");}
  });
  host.listen(0,"127.0.0.1");await once(host,"listening");
  t.after(()=>{host.close();host.closeAllConnections();});
  const url=`http://127.0.0.1:${host.address().port}`;
  tools={url:url+"/tools",token};
  const child=startBox({binary,home:box.home,relay,env:box.env,mac:true});
  t.after(()=>child.stop());record=await child.ready();
  // The resident publishes its port before wiring its routes.
  await until(async()=>{try{return (await request(record,"GET","kuvo/info")).status===200;}catch{return false;}},()=>`Mac resident did not answer: ${child.log()}`,15000,100);
  write(path.join(box.home,"run","host.json"),JSON.stringify({url,password}));
  const ask=async(method,route,body,headers)=>{
    try{return await request(record,method,route,body,headers);}
    catch(error){throw new Error(`${method} ${route}: ${error.message}; resident exit ${child.child.exitCode}/${child.child.signalCode}`,{cause:error});}
  };
  try{
  assert.equal((await ask("POST","kuvo/box/app",{desktop},app)).status,200);
  assert.equal((await ask("POST","kuvo/box/app/open",{},mac)).status,503);
  assert.equal(starts,0,"The desktop app is not the browser app");
  assert.equal((await ask("POST","kuvo/box/app",{bundle,tools},app)).status,200);
  assert.equal((await ask("POST","kuvo/box/app",{tools:null},app)).status,200);
  const opened=await Promise.all([ask("POST","kuvo/box/app/open",{},mac),ask("POST","kuvo/box/app/open",{},mac)]);
  assert.ok(opened.every(r=>r.status===200),JSON.stringify(opened.map(r=>r.json)));
  assert.equal(starts,1);
  assert.equal((await ask("POST","kuvo/box/app/open",{gone:"older-fixture-token"},mac)).status,200);
  assert.equal(starts,1,"A stale report cannot retire a newer registration");
  const mcp=await browserMcp(box);
  try{
    assert.equal(said(await mcp.call("browser_snapshot")),"Fixture Mac browser");assert.equal(calls,1);
    ambiguous=true;
    const result=await mcp.call("browser_snapshot");
    assert.equal(result.isError,true);
    assert.equal(calls,2,"An ambiguous app result must not be replayed");
    assert.ok(!fs.existsSync(path.join(box.home,"run","browser.pid")));
    ambiguous=false;
  }finally{await mcp.close();}
  assert.equal((await ask("POST","kuvo/box/app",{updating:true},app)).status,200);
  const waiting=ask("POST","kuvo/box/app/open",{},mac);
  await until(async()=>(await ask("GET","kuvo/box/app",undefined,mac)).json.opening===true,"Browser calls did not wait for the update");
  assert.equal(starts,1,"An update must not launch the app");
  assert.equal((await ask("POST","kuvo/box/app",{tools},app)).status,200);
  assert.equal((await waiting).status,200);
  assert.equal(starts,1);
  assert.equal((await ask("POST","kuvo/box/app",{tools:null},app)).status,200);
  refuseOpen=true;
  const failed=await ask("POST","kuvo/box/app/open",{},mac);
  assert.equal(failed.status,503);
  assert.match(failed.json.message,/fixture refused/);
  const rested=await ask("POST","kuvo/box/app/open",{},mac);
  assert.equal(rested.status,503);
  assert.equal(rested.json.message,failed.json.message);
  assert.equal(starts,2,"A failed opening rests instead of launching again");
  assert.equal((await ask("POST","kuvo/box/app",{tools},app)).status,200);
  assert.equal((await ask("POST","kuvo/box/app/open",{},mac)).status,200);
  assert.equal(starts,2);
  assert.equal((await ask("GET","kuvo/browser/view")).status,426);
  assert.ok(!fs.existsSync(path.join(box.home,"run","browser.pid")));
  }catch(error){t.diagnostic(child.log());throw error;}
});

test("a Mac reports browser availability through the relay without starting Chrome",{timeout:45000,skip:process.platform!=="darwin"},async t=>{
  const {hasWire,loadWire,relayDesktop}=await import("./paired.mjs");
  if(!hasWire())return t.skip("The TypeScript wire fixture is not available");
  const {computer,relay}=await bench(t),{write,boxBinary}=await import("./adapter.mjs"),{randomBytes,createHmac}=await import("node:crypto");
  const http=await import("node:http"),{once}=await import("node:events");
  const box=await computer("Mac relay",undefined,()=>({OPENCODE_PASSWORD:"fixture-local-password"}));
  write(path.join(box.home,"box","kind"),"mac\n");
  const wire=await loadWire(box.home,box.env),secret=randomBytes(32),password="fixture-host-password";
  const keys={key:wire.newKey().toString("base64url"),secret:secret.toString("base64url"),sign:wire.newSigningSeed()};
  const host=http.createServer(async(req,res)=>{
    const chunks=[];for await(const chunk of req)chunks.push(chunk);
    const value=JSON.parse(Buffer.concat(chunks).toString()||"{}");
    res.setHeader("content-type","application/json");
    res.setHeader("x-kuvo-host-version","1");
    if(req.url==="/hello"){
      res.end(JSON.stringify({proof:createHmac("sha256",password).update(`kuvo-host-hello\0${value.nonce}\0${req.headers.host}`).digest("hex")}));
    }else if(req.url==="/link/identity"&&req.headers.authorization==="Bearer "+password)res.end(JSON.stringify(keys));
    else{res.statusCode=403;res.end("{}");}
  });
  host.listen(0,"127.0.0.1");await once(host,"listening");
  t.after(()=>{host.close();host.closeAllConnections();});
  write(path.join(box.home,"run","host.json"),JSON.stringify({formatVersion:1,url:`http://127.0.0.1:${host.address().port}`,password}));
  const ask=box.connect(await box.start().ready());
  assert.equal((await ask("GET","kuvo/info")).status,200);
  const desktop=await relayDesktop(t,relay,box,ask,randomBytes(32),401,"Browser viewer",{relaySecret:secret});
  const socket=await desktop.socket("kuvo/browser/view");
  try{
    assert.equal(socket.status,101);
    const message=JSON.parse((await socket.next()).text);
    assert.equal(message.method,"Kuvo.error");
    assert.equal(message.params.kind,"failed");
    assert.match(message.params.message,/Only a machine's own Kuvo folder/);
  }finally{socket.close();}
  assert.ok(!existsSync(path.join(box.home,"run","browser.pid")));
});

test("the shared capture clock backs off still images and keeps the input wake-up floor", async()=>{
  const {framePolicy}=await import("../../box/resources/browser/frame-policy.js");
  const policy=framePolicy();
  assert.equal(policy.due(0),true);
  assert.equal(policy.captured("first",0,10),true);
  assert.equal(policy.due(99),false);
  assert.equal(policy.due(100),true);
  assert.equal(policy.captured("first",100,10),false);
  assert.equal(policy.due(349),false);
  assert.equal(policy.due(350),true);
  policy.dirty();
  assert.equal(policy.due(199),false);
  assert.equal(policy.due(200),true);
  assert.equal(policy.captured("changed",200,10),true);
});

// Only the pinned browser download and Chrome's DevTools pipe are stand-ins.
// The box, installer, launcher, MCP relay, and browser tool run for real.
function chromeScript(version, broken=false) {
  return `#!${process.execPath}
const fs=require("node:fs");
const version=${JSON.stringify(version)};
if(process.argv.includes("--version")){console.log("Google Chrome for Testing "+version);process.exit(0);}
fs.appendFileSync("launch-fixture.jsonl",JSON.stringify(version)+"\\n");
if(${broken}){
  const profile=process.argv.find(arg=>arg.startsWith("--user-data-dir=")).slice("--user-data-dir=".length);
  fs.writeFileSync(require("node:path").join(profile,"migration-fixture"),"changed by failed trial");
  process.exit(99);
}
fs.writeFileSync("permission-fixture.jsonl","");
let url="about:blank",title="",text="",pending="",loader=0,manualPassword="",submitBinding="";
let casting=false;
function frame(){if(casting)fs.writeSync(4,JSON.stringify({method:"Page.screencastFrame",sessionId:"fixture-session",params:{sessionId:1,data:Buffer.from(url).toString("base64")}})+"\\0");}
const info=()=>({targetId:"page",type:"page",url,title});
const answer=async({id,method,params,sessionId})=>{
  let result={};
  switch(method){
    case "Browser.getVersion":result={product:"Chrome/"+version};break;
    case "Target.getTargets":result={targetInfos:[info()]};break;
    case "Target.getTargetInfo":result={targetInfo:info()};break;
    case "Target.attachToTarget":result={sessionId:"fixture-session"};break;
    case "Page.getFrameTree":case "Page.getResourceTree":result={frameTree:{frame:{id:"frame",loaderId:String(loader),url}}};break;
    case "Page.createIsolatedWorld":result={executionContextId:1};break;
    case "Page.startScreencast":casting=true;frame();break;
    case "Page.captureScreenshot":result={data:Buffer.from(url).toString("base64")};break;
    case "Browser.setPermission":
      fs.appendFileSync("permission-fixture.jsonl",JSON.stringify(params)+"\\n");break;
    case "Browser.setDownloadBehavior":
      fs.writeFileSync("download-fixture.json",JSON.stringify(params));
      if(fs.existsSync("exercise-downloads")){
        const send=(method,params)=>fs.writeSync(4,JSON.stringify({method,params})+"\\0");
        for(const [i,kind] of ["active","held","canceled","complete","second"].entries()){
          const guid="12345678-1234-4123-8123-12345678900"+i;
          const done=i>=3;
          send("Browser.downloadWillBegin",{guid,suggestedFilename:kind+".txt"});
          const file=require("node:path").join(params.downloadPath,guid+(done?"":".crdownload"));
          if(!fs.existsSync(file))fs.writeFileSync(file,"data");
          if(kind==="held")fs.openSync(file,"a");
          send("Browser.downloadProgress",{guid,state:"inProgress",receivedBytes:4});
          if(kind!=="active")send("Browser.downloadProgress",{guid,state:done?"completed":"canceled",receivedBytes:4});
        }
      }
      break;
    case "Page.navigate":
      if(fs.readFileSync("permission-fixture.jsonl","utf8").trim().split("\\n").length!==4)throw Error("Permissions were not set before navigation");
      url=params.url;loader++;manualPassword="";submitBinding="";
      if(url.endsWith("/interrupt") || url.endsWith("/resume")){
        const guid="12345678-1234-4123-8123-123456789000";
        const state=url.endsWith("/interrupt")?"canceled":"inProgress";
        if(state==="inProgress"){
          const {downloadPath}=JSON.parse(fs.readFileSync("download-fixture.json"));
          fs.appendFileSync(require("node:path").join(downloadPath,guid+".crdownload"),"more");
        }
        fs.writeSync(4,JSON.stringify({method:"Browser.downloadProgress",params:{guid,state,receivedBytes:4}})+"\\0");
      }
      if(url.endsWith("/replace-partial")){
        const guid="12345678-1234-4123-8123-123456789000";
        for(const state of ["inProgress","canceled"])fs.writeSync(4,JSON.stringify({
          method:"Browser.downloadProgress",params:{guid,state,receivedBytes:4}
        })+"\\0");
      }
      const body=await (await fetch(url)).text();
      title=/<title>([^<]*)/.exec(body)?.[1]||"";
      text=/<h1>([^<]*)/.exec(body)?.[1]||"";frame();
      break;
    case "Runtime.addBinding":
      if(params.name.startsWith("kuvoManualSubmit_"))submitBinding=params.name;
      break;
    case "Runtime.removeBinding":
      if(params.name===submitBinding)submitBinding="";
      break;
    case "Input.insertText":
      if(url.includes("/panel-"))manualPassword+=params.text;
      break;
    case "Input.dispatchKeyEvent":
      if(url.includes("/panel-")&&params.key==="Enter"&&submitBinding){
        fs.writeSync(4,JSON.stringify({method:"Runtime.bindingCalled",sessionId,params:{name:submitBinding,payload:submitBinding.slice("kuvoManualSubmit_".length),executionContextId:1}})+"\\0");
      }
      break;
    case "Runtime.evaluate": {
      const expression=params.expression;
      let value=expression==="document.readyState"?"complete":expression.includes("kuvoHandlers")?{url,title,text}:[];
      if(expression.includes("__kuvoManualOffer")){
        value=url.includes("/panel-")&&!manualPassword;
        if(value&&expression.includes("set(password,")){
          const correct=expression.includes('set(password,"fixture-panel-saved-password")');
          fs.writeFileSync("panel-fill-fixture.json",JSON.stringify({passwordFilled:correct}));
          manualPassword="fixture-panel-saved-password";
        }
      }
      if(expression.includes("__kuvoManualTyping")){
        if(expression.includes("form.addEventListener('submit'")){
          value=url.includes("/panel-")&&manualPassword==="fixture-panel-new-password"
            &&expression.includes('password.value !== "fixture-panel-new-password"')
            ?{username:"manual-fixture-user"}:null;
        }else{
          value=url.includes("/panel-")&&!manualPassword;
        }
      }
      if(expression.includes("return kindOf(element);")) value=expression.includes('"index":2')?"password":"text";
      if(expression.includes("'value').set.call(element, value)")){
        // The CDP stand-in sees only synthetic fixture inputs. Record a
        // boolean, never the value the browser's fill script received.
        const correct=expression.includes('"value":"fixture-vault-password"');
        fs.writeFileSync("vault-fill-fixture.json",JSON.stringify({passwordFilled:correct}));
        value="ok";
      }
      result={result:{value}};break;
    }
  }
  fs.writeSync(4,JSON.stringify({id,result})+"\\0");
  if(method==="Browser.close")process.exit(0);
};
const input=fs.createReadStream(null,{fd:3});
let work=Promise.resolve();
input.on("data",bytes=>{
  pending+=bytes.toString();
  const frames=pending.split("\\0");pending=frames.pop();
  for(const frame of frames)work=work.then(()=>answer(JSON.parse(frame))).catch(e=>{console.error(e);process.exit(1);});
});
input.on("end",()=>process.exit(0));
`;
}

async function macBrowserDownload(t, {older=false, corrupt=false, stale=false, kind="mac", hold=false, lowDisk=false, offline=false, retryMs}={}) {
  const fs=await import("node:fs"),{write}=await import("./adapter.mjs");
  const {makeZip,served,startSource}=await import("./stand-ins/browser-source-stand-in.mjs");
  const executable="Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing";
  const platform=process.arch==="arm64"?"mac-arm64":"mac-x64";
  const zip=makeZip([{name:"chrome-"+platform+"/"+executable,data:chromeScript("158.0.8127.91"),mode:0o755}]);
  const {pins,files}=served({darwin:{version:"158.0.8127.91",aarch64:zip,x86_64:zip}});
  let release;
  const gate=hold?new Promise(resolve=>{release=resolve;}):Promise.resolve();
  if(lowDisk)for(const arch of ["aarch64","x86_64"])pins.darwin.chromium[arch].size=Number.MAX_SAFE_INTEGER;
  let attempts=0;
  const source=await startSource(files,async address=>{
    if(!files.has(address))return null;
    await gate;
    if(offline && ++attempts===1)return {disconnect:true};
    if(!corrupt)return null;
    const body=Buffer.from(files.get(address));body[0]^=1;return {status:200,body};
  });
  t.after(()=>{release?.();return source.close();});
  const {computer}=await bench(t);
  const box=await computer("Mac Chrome",undefined,folder=>{
    const pin=path.join(folder,"pins.json");write(pin,JSON.stringify(pins));
    return {OPENCODE_PASSWORD:"fixture-local-password",KUVO_TEST_NO_PEERS:"1",KUVO_BROWSER_SOURCE:source.url,KUVO_BROWSER_PINS:pin,KUVO_BROWSER_SYSTEM:"darwin",...(retryMs?{KUVO_TEST_BROWSER_RETRY_MS:String(retryMs)}:{})};
  });
  write(path.join(box.home,"box","kind"),kind+"\n");
  if(older){
    const build=path.join(box.home,"browser","155.0.8059.79-mac-fixture");
    write(path.join(build,"chromium-version"),"155.0.8059.79\n");
    write(path.join(build,"chrome"),chromeScript("155.0.8059.79"));
    fs.chmodSync(path.join(build,"chrome"),0o755);
    fs.symlinkSync(build,path.join(box.home,"browser","current"));
  }
  if(stale){
    write(path.join(box.home,"run","app.json"),JSON.stringify({bundle:path.join(box.env.HOME,"Retired Browser.app")}));
    // The former app was unavailable on its last opening attempt.
    write(path.join(box.home,"run","app-open-failed.json"),JSON.stringify({at:Date.now(),message:"The retired browser did not open."}));
  }
  const requests=[],url=await webPage(t,requests);
  conversation(box,{id:"ses_browser",title:"Browser",directory:box.home});
  const record=await box.start().ready(),ask=box.connect(record);
  const info=await ask("GET","kuvo/info");
  const mcp=await browserMcp(box);
  return {box,ask,info,mcp,url,source,fs,executable,record,requests,release};
}

function downloadStorage(ask,until) {
  const row=async()=>{
    const reply=await ask("GET","kuvo/settings/storage");
    assert.equal(reply.status,200,reply.text);
    return reply.json.groups.flatMap(g=>g.rows).find(r=>r.id==="browser-downloads");
  };
  const remove=was=>ask("POST","kuvo/settings/storage/browser-downloads/delete",{was});
  const ready=()=>until(async()=>{
    const current=await row();
    return current?.aside==="8 bytes" && current;
  },"Storage did not count both verified files");
  return {row,remove,ready};
}

test("Browser downloads keep Chrome's payload however it replaces its reservation in the staging folder",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t);
  const fs=await import("node:fs");
  const tabs=await watchTabs(record);
  const file=name=>path.join(box.home,"browser","downloads",name),staging=path.join(box.home,"browser","in-progress"),raw=name=>path.join(staging,name);
  const tell=(method,params)=>chrome.step("tell",{method,params});
  try {
    const {targetId:id}=await tabs.ask("Kuvo.newPanelTab",{panel:"",tab:"downloads"});
    // Chrome's events arrive in order. Wait for the next frame event to
    // reach the viewer before changing the file the box just observed.
    const progress=async(guid,loading)=>{
      await tell("Browser.downloadProgress",{guid,state:"inProgress",receivedBytes:4});
      await chrome.step("tell",{id,method:loading?"Page.frameStartedLoading":"Page.frameStoppedLoading",params:{frameId:id}});
      await tabs.told(f=>tabs.page(f,id)?.loading===loading);
    };
    // "late" and "streaming" are a download still arriving: Chrome counts bytes the file
    // doesn't show yet. The staging folder is only Chrome's, so each is its download.
    for(const [i,kind] of ["reserve","replace","newer","grew","late","streaming"].entries()){
      const guid="12345678-1234-4123-8123-12345678900"+i;
      const partial=raw(guid+".crdownload"),name=kind+".txt";
      await tell("Browser.downloadWillBegin",{guid,suggestedFilename:name});
      if(kind!=="newer")fs.writeFileSync(raw("incoming"),kind==="streaming"?"da":"data");
      fs.writeFileSync(partial,kind==="replace"?"mine":"");
      await progress(guid,true);
      if(kind==="newer")fs.writeFileSync(raw("incoming"),"data");
      if(kind==="grew")fs.appendFileSync(partial,"mine");
      if(kind==="late")await progress(guid,false);
      fs.renameSync(raw("incoming"),partial);
      if(kind!=="late")await progress(guid,false);
      if(kind==="streaming")fs.appendFileSync(partial,"ta");
      fs.renameSync(partial,raw(guid));
      await tell("Browser.downloadProgress",{guid,state:"completed",receivedBytes:4,totalBytes:4});
      const event=await tabs.view.until(m=>["Kuvo.downloaded","Kuvo.downloadFailed"].includes(m.method));
      assert.equal(event.method,"Kuvo.downloaded",kind);
      assert.equal(fs.readFileSync(file(name),"utf8"),"data");
      assert.equal(fs.existsSync(raw(guid)),false);
    }
    assert.equal(JSON.parse(fs.readFileSync(path.join(box.home,"browser","completed-downloads-v1.json"))).length,6);
  } finally {await tabs.close();}
});

test("Browser downloads keep each small Chrome file under the name reported to the viewer",{
  timeout:90000,skip:!chromeBuild,
},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs");
  const {write}=await import("./adapter.mjs");
  const box=await computer("Chrome");
  const browser=path.join(box.home,"browser"),folder=path.join(browser,"downloads");
  write(path.join(folder,"example.txt"),"existing");
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(browser,"current"),"junction");
  const record=await box.start().ready();
  await box.connect(record)("GET","kuvo/info");
  const url=await webPage(t);
  const tabs=await watchTabs(record);
  try {
    const {targetId}=await tabs.ask("Kuvo.newPanelTab",{panel:"",tab:"downloads"});
    for(let i=2;i<=9;i++){
      await tabs.ask("Kuvo.go",{targetId,input:url+"/download"});
      const event=await tabs.view.until(m=>["Kuvo.downloaded","Kuvo.downloadFailed"].includes(m.method));
      assert.equal(event.method,"Kuvo.downloaded");
      const name="example "+i+".txt";
      assert.equal(event.params.name,name);
      assert.equal(event.params.path,path.join(folder,name));
      assert.equal(fs.readFileSync(event.params.path,"utf8"),"local download");
    }
    assert.equal(fs.readFileSync(path.join(folder,"example.txt"),"utf8"),"existing");
    assert.equal(fs.readdirSync(folder).length,9);
    assert.equal(JSON.parse(fs.readFileSync(path.join(browser,"completed-downloads-v1.json"))).length,8);
  } finally {await tabs.close();}
});

test("Browser downloads verify a real Chrome completion and remove only that file",{
  timeout:60000,skip:!chromeBuild,
},async t=>{
  const {computer}=await bench(t),fs=await import("node:fs");
  const {write,until}=await import("./adapter.mjs");
  const box=await computer("Chrome");
  const browser=path.join(box.home,"browser"),file=name=>path.join(browser,"downloads",name);
  write(file("older.txt"),"older");
  fs.utimesSync(file("older.txt"),1,1);
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(browser,"current"),"junction");
  conversation(box,{id:"ses_browser",title:"Browser",directory:box.home});
  const resident=box.start(),ask=box.connect(await resident.ready());
  assert.equal((await ask("GET","kuvo/info")).status,200);
  const {row,remove}=downloadStorage(ask,until);
  let response,started=0;
  const url=await webPage(t,[],res=>{
    const name=started++===0?"example.txt":"stream.txt";
    res.writeHead(200,{"content-type":"application/octet-stream","content-disposition":"attachment; filename="+name});
    if(name==="example.txt")return res.end("local download");
    response=res;
    res.write(Buffer.alloc(65536,65));
  });
  const mcp=await browserMcp(box);
  try{
    const page=said(await mcp.call("browser_navigate",{url}));
    said(await mcp.call("browser_click",{index:indexOf(page,/Download example/)}));
    await until(()=>fs.existsSync(file("example.txt")),()=>[
      "Chrome did not finish the download",started,fs.readdirSync(file("")),resident.log().slice(-1000),
    ].join(" "),15000);
    assert.equal(fs.readFileSync(file("example.txt"),"utf8"),"local download");
    const current=await until(async()=>{
      const r=await row();
      return r?.aside==="14 bytes" && r;
    },"Chrome's completed download was not verified");
    const again=said(await mcp.call("browser_snapshot"));
    said(await mcp.call("browser_click",{index:indexOf(again,/Download example/)}));
    const staging=path.join(browser,"in-progress");
    const partial=await until(()=>fs.readdirSync(staging).find(name=>name.endsWith(".crdownload")),
      "Chrome did not start the partial file");
    const during=await row();
    assert.equal(during.aside,"14 bytes");
    assert.equal((await remove(during.revision)).status,200);
    assert.equal(await row(),undefined);
    assert.ok(!fs.existsSync(file("example.txt")));
    assert.ok(fs.existsSync(path.join(staging,partial)));
    response.end("end");
    await until(()=>fs.existsSync(file("stream.txt")),"Chrome did not finish the partial file");
    assert.ok(!fs.existsSync(path.join(staging,partial)));
    await until(async()=>(await row())!==undefined,"Chrome's streamed download was not verified");
    assert.deepEqual(fs.readFileSync(file("stream.txt")),Buffer.concat([Buffer.alloc(65536,65),Buffer.from("end")]));
    assert.equal(fs.readFileSync(file("older.txt"),"utf8"),"older");
  }finally{response?.end();await mcp.close();}
});

const onMac={timeout:90000,skip:process.platform!=="darwin"};
async function downloadFixture(t){
  const {box,ask,mcp,url,fs}=await macBrowserDownload(t);
  t.after(()=>mcp.close());
  const {write,until}=await import("./adapter.mjs");
  const browser=path.join(box.home,"browser"),file=name=>path.join(browser,"downloads",name),staging=path.join(browser,"in-progress");
  const navigate=async(suffix="")=>{
    assert.match(said(await mcp.call("browser_navigate",{url:url+suffix})),/Local browser fixture/);
  };
  const launch=async()=>{
    write(path.join(browser,"home","exercise-downloads"),"yes");
    await navigate();
    return storage.ready();
  };
  const storage=downloadStorage(ask,until);
  return {...storage,ask,browser,file,staging,fs,write,launch,navigate};
}

test("Browser downloads survive launch past seven days and manual cleanup leaves older files alone",onMac,async t=>{
  const {file,fs,write,launch,remove,row}=await downloadFixture(t);
  write(file("invoice.pdf"),"invoice");
  fs.utimesSync(file("invoice.pdf"),1,1);
  const before=await launch();
  assert.equal(fs.readFileSync(file("invoice.pdf"),"utf8"),"invoice");
  assert.equal((await remove(before.revision)).status,200);
  assert.equal(await row(),undefined);
  assert.ok(!fs.existsSync(file("complete.txt")));
  assert.equal(fs.readFileSync(file("invoice.pdf"),"utf8"),"invoice");
});

test("Browser downloads keep an active partial across cleanup, interruption and resume",onMac,async t=>{
  const {staging,fs,launch,remove,navigate}=await downloadFixture(t);
  const before=await launch();
  const partial=path.join(staging,"12345678-1234-4123-8123-123456789000.crdownload");
  assert.equal((await remove(before.revision)).status,200);
  assert.equal(fs.readFileSync(partial,"utf8"),"data");
  await navigate("/interrupt");
  await navigate("/resume");
  assert.equal(fs.readFileSync(partial,"utf8"),"datamore");
});

test("a canceled download can finish after the browser restarts without another begin event",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t,"1");
  const fs=await import("node:fs");
  const staging=path.join(box.home,"browser","in-progress");
  const guid="12345678-1234-4123-8123-12345678900c";
  const partial=path.join(staging,guid+".crdownload");
  const first=await watchTabs(record);
  try {
    await first.ask("Kuvo.newPanelTab",{panel:"",tab:"downloads"});
    await chrome.step("tell",{method:"Browser.downloadWillBegin",params:{guid,suggestedFilename:"notes.txt"}});
    fs.writeFileSync(partial,"start");
    await chrome.step("tell",{method:"Browser.downloadProgress",params:{guid,state:"canceled",receivedBytes:5}});
    await first.view.until(m=>m.method==="Kuvo.downloadFailed");
  } finally { await first.close(); }
  await chrome.stopped();
  const second=await watchTabs(record);
  try {
    await second.ask("Kuvo.newPanelTab",{panel:"",tab:"after"});
    assert.equal(fs.readFileSync(partial,"utf8"),"start");
    fs.appendFileSync(partial,"end");
    fs.renameSync(partial,path.join(staging,guid));
    await chrome.step("tell",{method:"Browser.downloadProgress",params:{guid,state:"completed",receivedBytes:8}});
    const event=await second.view.until(m=>m.method==="Kuvo.downloaded");
    assert.equal(event.params.session,undefined);
    assert.equal(fs.readFileSync(event.params.path,"utf8"),"startend");
  } finally { await second.close(); }
});

test("a completed download left in progress is rescued into downloads at the next launch",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t,"1");
  const fs=await import("node:fs");
  const downloads=path.join(box.home,"browser","downloads"),staging=path.join(box.home,"browser","in-progress");
  const guid="12345678-1234-4123-8123-12345678900a";
  const first=await watchTabs(record);
  try {
    await first.ask("Kuvo.newPanelTab",{panel:"",tab:"downloads"});
    await first.close();
    await chrome.stopped();
    fs.mkdirSync(staging,{recursive:true});
    fs.writeFileSync(path.join(staging,guid),"finished");
    fs.writeFileSync(path.join(staging,"12345678-1234-4123-8123-12345678900b.crdownload"),"unfinished");
    fs.writeFileSync(path.join(staging,"notes"),"mine");
    const second=await watchTabs(record);
    try {
      await second.ask("Kuvo.newPanelTab",{panel:"",tab:"after"});
      assert.equal(fs.readFileSync(path.join(downloads,guid),"utf8"),"finished");
      assert.ok(!fs.existsSync(path.join(staging,guid)));
      assert.equal(fs.readFileSync(path.join(staging,"12345678-1234-4123-8123-12345678900b.crdownload"),"utf8"),"unfinished");
      assert.equal(fs.readFileSync(path.join(staging,"notes"),"utf8"),"mine");
      // It can be cleaned up from Storage like any other download.
      assert.equal(JSON.parse(fs.readFileSync(path.join(box.home,"browser","completed-downloads-v1.json"))).length,1);
    } finally { await second.close(); }
  } finally { await first.close(); }
});

test("Browser downloads leave an older unrelated GUID file in downloads alone while naming Chrome's",onMac,async t=>{
  const {file,fs,write,navigate,ready,browser}=await downloadFixture(t);
  const guid="12345678-1234-4123-8123-123456789003";
  write(file(guid),"mine");
  write(path.join(browser,"home","exercise-downloads"),"yes");
  await navigate();
  const storage=await ready();
  assert.equal(storage.aside,"8 bytes");
  assert.equal(fs.readFileSync(file(guid),"utf8"),"mine");
  assert.equal(fs.readFileSync(file("complete.txt"),"utf8"),"data");
});

test("Browser downloads keep hard links and outside links even after a verified download changes",onMac,async t=>{
  const {browser,file,fs,write,launch,remove,row}=await downloadFixture(t);
  const before=await launch();
  const outside=path.join(browser,"outside");
  write(outside,"mine");
  fs.symlinkSync("../outside",file("link"));
  fs.linkSync(file("complete.txt"),path.join(browser,"copy"));
  assert.equal((await remove(before.revision)).status,409);
  const current=await row();
  assert.equal(current.aside,"4 bytes");
  assert.equal((await remove(current.revision)).status,200);
  assert.equal(fs.readFileSync(file("complete.txt"),"utf8"),"data");
  assert.equal(fs.readFileSync(file("link"),"utf8"),"mine");
  assert.equal(fs.readFileSync(outside,"utf8"),"mine");
});

test("Browser downloads reject a fabricated receipt made from file metadata",onMac,async t=>{
  const {createHash}=await import("node:crypto");
  const {browser,file,fs,write,row,remove,launch}=await downloadFixture(t);
  const before=await launch();
  write(file("notes"),"mine");
  const m=fs.statSync(file("notes"),{bigint:true});
  const digest=createHash("sha256").update([m.dev,m.ino,"Some("+m.birthtimeNs+")",m.mtimeNs,m.ctimeNs,m.size,"notes"].join(":")).digest("hex");
  const ledger=path.join(browser,"completed-downloads-v1.json");
  write(ledger,JSON.stringify([...JSON.parse(fs.readFileSync(ledger)),digest]));
  const current=await row();
  assert.equal(current.aside,before.aside);
  assert.equal((await remove(current.revision)).status,200);
  assert.equal(fs.readFileSync(file("notes"),"utf8"),"mine");
});

test("Browser downloads show no size or delete action for unreadable verification records",onMac,async t=>{
  const {browser,launch,write,row,remove}=await downloadFixture(t);
  const before=await launch();
  write(path.join(browser,"completed-downloads-v1.json"),"{");
  const failed=await row();
  assert.equal(failed.tone,"warning");
  assert.equal(failed.aside,undefined);
  assert.equal(failed.actions,undefined);
  assert.notEqual((await remove(before.revision)).status,200);
});

test("Storage deletes only confirmed completed browser downloads",{timeout:90000,skip:process.platform!=="darwin"},async t=>{
  const {box,ask,mcp,url,fs}=await macBrowserDownload(t);
  const {write,until}=await import("./adapter.mjs");
  const browser=path.join(box.home,"browser"),file=name=>path.join(browser,"downloads",name),staging=path.join(browser,"in-progress");
  const temp=i=>path.join(staging,"12345678-1234-4123-8123-12345678900"+i+".crdownload");
  const {row,remove,ready}=downloadStorage(ask,until);
  try{
    write(path.join(browser,"home","exercise-downloads"),"yes");
    write(file("older.txt"),"old");
    write(file("notes"),"mine");
    write(file("unknown.crdownload"),"mine");
    const outside=path.join(box.home,"outside");
    write(outside,"safe");
    fs.symlinkSync(outside,file("link"));
    for(const name of ["older.txt","unknown.crdownload"])fs.utimesSync(file(name),1,1);
    assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    assert.ok(fs.existsSync(file("older.txt")),"an older completed download survives launch");
    await until(()=>fs.existsSync(file("second.txt")),"Chrome did not finish both downloads");
    const before=await ready();
    // The active, held and canceled partials stay in Kuvo's staging folder, not in downloads.
    assert.equal(before.actions[0].confirm.button,"Delete Downloads");
    assert.equal(fs.readFileSync(temp(2),"utf8"),"data","canceled and closed can still resume");
    const held=fs.openSync(file("second.txt"),"a");
    try{
      const result=await remove(before.revision);
      assert.equal(result.status,200,result.text);
      assert.ok(!fs.existsSync(file("complete.txt")));
      assert.equal((await row()).aside,"4 bytes");
    }finally{fs.closeSync(held);}
    assert.equal((await remove(before.revision)).status,409);
    assert.equal((await remove((await row()).revision)).status,200);
    assert.equal(await row(),undefined);
    assert.ok(fs.existsSync(temp(0)) && fs.existsSync(temp(1)),"active and held files stay");
    for(const name of ["older.txt","notes","unknown.crdownload"])assert.ok(fs.existsSync(file(name)));
    assert.ok(fs.lstatSync(file("link")).isSymbolicLink());
    assert.equal(fs.readFileSync(outside,"utf8"),"safe");
  }finally{await mcp.close();}
});

test("Storage protects replacements and refuses a linked downloads folder",{timeout:90000,skip:process.platform!=="darwin"},async t=>{
  const {box,ask,mcp,url,fs}=await macBrowserDownload(t);
  const {write,until}=await import("./adapter.mjs");
  const browser=path.join(box.home,"browser"),folder=path.join(browser,"downloads"),staging=path.join(browser,"in-progress");
  const {row,remove,ready}=downloadStorage(ask,until);
  try{
    write(path.join(browser,"home","exercise-downloads"),"yes");
    assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    const before=await ready();
    const partial=path.join(staging,"12345678-1234-4123-8123-123456789000.crdownload");
    write(path.join(staging,"mine"),"mine");
    fs.renameSync(path.join(staging,"mine"),partial);
    assert.match(said(await mcp.call("browser_navigate",{url:url+"/replace-partial"})),/Local browser fixture/);
    assert.equal(fs.readFileSync(partial,"utf8"),"mine");
    const replacement=path.join(folder,"complete.txt");
    write(path.join(folder,"other"),"mine");
    fs.renameSync(path.join(folder,"other"),replacement);
    assert.equal((await remove(before.revision)).status,409);
    const current=await row();
    assert.equal(current.aside,"4 bytes");
    const outside=path.join(box.home,"outside");
    fs.renameSync(folder,outside);
    fs.symlinkSync(outside,folder);
    assert.equal((await row()).tone,"warning");
    assert.notEqual((await remove(current.revision)).status,200);
    assert.equal(fs.readFileSync(path.join(outside,"complete.txt"),"utf8"),"mine");
    assert.ok(fs.existsSync(path.join(outside,"second.txt")));
  }finally{await mcp.close();}
});

for(const older of [false,true])test(older?"a Mac upgrades its older browser in the background":"a fresh Mac prepares its browser before first use",{timeout:90000,skip:process.platform!=="darwin"},async t=>{
  const {box,ask,info,mcp,url,source,fs,executable,record,requests}=await macBrowserDownload(t,{older});
  const {until}=await import("./adapter.mjs");
  try{
    const before=await until(async()=>{const status=(await ask("GET","kuvo/browser")).json;return status.state==="ready"&&status.installed==="158.0.8127.91"&&status;},"The browser was not prepared before first use",30000);
    assert.equal(downloads(source).length,1);
    assert.ok(!fs.existsSync(path.join(box.home,"run","browser.pid")));
    if(!older){
      // The GPUI desktop registers itself, not a native browser driver.
      assert.equal((await ask("POST","kuvo/box/app",{desktop:path.join(box.env.HOME,"Fixture Desktop.app")},{"x-kuvo-from":"app"})).status,200);
    }
    const result=await mcp.call("browser_navigate",{url});
    t.diagnostic(JSON.stringify({before,result}));
    assert.match(said(result),/Local browser fixture/);
    assert.ok(requests.includes("/"),"Chrome stand-in reached the local page");
    assert.equal(before.chromium,"158.0.8127.91");
    assert.equal(before.installed,"158.0.8127.91");
    assert.ok(info.json.features.includes("browser.view"));
    const browser=path.join(box.home,"browser");
    await until(async()=>{const status=(await ask("GET","kuvo/browser")).json;return status.state==="ready"&&status.installed==="158.0.8127.91";},"The pinned browser did not become current",30000);
    const build=fs.realpathSync(path.join(browser,"current"));
    assert.equal(fs.readFileSync(path.join(build,"chromium-version"),"utf8").trim(),"158.0.8127.91");
    assert.equal(downloads(source).length,1);
    const {execFileSync}=await import("node:child_process");
    assert.doesNotMatch(execFileSync("/usr/bin/xattr",["-lr",build],{encoding:"utf8"}),/com\.apple\.quarantine/);
    assert.ok(fs.existsSync(path.join(build,executable)));
    const permissions=fs.readFileSync(path.join(browser,"home","permission-fixture.jsonl"),"utf8").trim().split("\n").map(JSON.parse);
    assert.deepEqual(permissions.sort((a,b)=>a.permission.name.localeCompare(b.permission.name)),["camera","geolocation","microphone","notifications"].map(name=>({permission:{name},setting:name==="notifications"?"prompt":"denied"})));
    assert.equal(JSON.parse(fs.readFileSync(path.join(browser,"home","download-fixture.json"),"utf8")).downloadPath,path.join(browser,"in-progress"));
    const view=await openView(record);
    try{
      await view.until(message=>message.method==="Kuvo.hello");
      const address=new URL(url).href;
      const pages=await view.until(message=>message.method==="Kuvo.pages"&&message.params.pages.some(page=>page.url===address));
      assert.equal(pages.params.pages.find(page=>page.url===address).title,"Browser fixture");
    }finally{await view.close();}
  }finally{await mcp.close();}
});

test("first use joins the background browser download",{timeout:90000,skip:process.platform!=="darwin"},async t=>{
  const {ask,mcp,url,source,release,fs,box}=await macBrowserDownload(t,{hold:true});
  const {until}=await import("./adapter.mjs");
  try{
    await until(()=>downloads(source).length===1,"The background download did not start",30000);
    let finished=false;
    let progress;
    const pending=mcp.call("browser_navigate",{url},notice=>{progress=notice;}).then(result=>{finished=true;return result;});
    await until(()=>progress,"The browser tool did not report progress",15000);
    assert.deepEqual(progress,{progressToken:"browser-test",progress:0,message:"Getting the browser ready…"});
    const status=(await ask("GET","kuvo/browser")).json;
    assert.equal(status.message,"Getting the browser ready…");
    assert.equal(finished,false);
    assert.ok(!fs.existsSync(path.join(box.home,"run","browser.pid")));
    release();
    assert.match(said(await pending),/Local browser fixture/);
    assert.equal(downloads(source).length,1);
  }finally{release();await mcp.close();}
});

for(const onUse of [false,true])test(onUse?"first use retries a failed background download":"a failed background download retries automatically after backoff",{timeout:90000,skip:process.platform!=="darwin"},async t=>{
  const {ask,mcp,url,source}=await macBrowserDownload(t,{offline:true,...(!onUse?{retryMs:10000}:{})});
  const {until}=await import("./adapter.mjs");
  try{
    const failed=await until(async()=>{const status=(await ask("GET","kuvo/browser")).json;return status.state==="failed"&&status;},"The offline failure was not reported",30000);
    assert.ok(failed.retryAt>Date.now());
    assert.equal(downloads(source).length,1);
    assert.equal((await ask("POST","kuvo/browser",{})).json.state,"failed");
    assert.equal(downloads(source).length,1);
    if(onUse)assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    else await until(async()=>{const status=(await ask("GET","kuvo/browser")).json;return status.state==="ready"&&status.installed==="158.0.8127.91";},"The browser did not retry automatically",25000);
    assert.equal(downloads(source).length,2);
  }finally{await mcp.close();}
});

test("a fresh Mac with too little disk space fetches no browser archive",{timeout:90000,skip:process.platform!=="darwin"},async t=>{
  const {ask,mcp,source,fs,box}=await macBrowserDownload(t,{lowDisk:true});
  const {until}=await import("./adapter.mjs");
  try{
    const failed=await until(async()=>{const status=(await ask("GET","kuvo/browser")).json;return status.state==="failed"&&status;},"Low disk was not reported",30000);
    assert.match(failed.message,/isn't room/);
    assert.equal(downloads(source).length,0);
    assert.ok(!fs.existsSync(path.join(box.home,"browser","current")));
  }finally{await mcp.close();}
});

test("a Mac refuses a changed browser checksum",{timeout:90000,skip:process.platform!=="darwin"},async t=>{
  const {box,ask,mcp,url,source,fs}=await macBrowserDownload(t,{corrupt:true});
  try{
    const result=await mcp.call("browser_navigate",{url});
    assert.equal(result.isError,true);
    assert.match(result.content[0].text,/checksum/);
    assert.equal((await ask("GET","kuvo/browser")).json.state,"failed");
    assert.equal(downloads(source).length,1);
    assert.ok(!fs.existsSync(path.join(box.home,"browser","current")));
  }finally{await mcp.close();}
});

test("a Mac keeps its older browser working if the new download fails",{timeout:90000,skip:process.platform!=="darwin"},async t=>{
  const {box,ask,mcp,url,source,fs}=await macBrowserDownload(t,{older:true,corrupt:true});
  const {until}=await import("./adapter.mjs");
  try{
    assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    const failed=await until(async()=>{const state=(await ask("GET","kuvo/browser")).json;return state.state==="failed"&&state;},"The update failure was not reported",30000);
    assert.match(failed.message,/checksum/);
    assert.equal(failed.installed,"155.0.8059.79");
    assert.equal(downloads(source).length,1);
    const build=fs.realpathSync(path.join(box.home,"browser","current"));
    assert.equal(fs.readFileSync(path.join(build,"chromium-version"),"utf8").trim(),"155.0.8059.79");
    assert.match(said(await mcp.call("browser_snapshot")),/Local browser fixture/);
  }finally{await mcp.close();}
});

test("a Mac with a retired app browser registration uses its own Chrome",{timeout:90000,skip:process.platform!=="darwin"},async t=>{
  const {mcp,url,source}=await macBrowserDownload(t,{stale:true});
  try{
    assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    assert.equal(downloads(source).length,1);
  }finally{await mcp.close();}
});


test("a Mac recorded as a machine prepares the new pin and can browse",{timeout:90000,skip:process.platform!=="darwin"},async t=>{
  const {box,ask,mcp,url,source,fs}=await macBrowserDownload(t,{older:true,kind:"machine"});
  const {until}=await import("./adapter.mjs");
  try{
    assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    const ready=await until(async()=>{const status=(await ask("GET","kuvo/browser")).json;return status.state==="ready"&&status.installed==="158.0.8127.91"&&status;},"The machine did not prepare the new pin",30000);
    assert.equal(ready.chromium,"158.0.8127.91");
    assert.equal(downloads(source).length,1);
    const build=fs.realpathSync(path.join(box.home,"browser","current"));
    assert.equal(fs.readFileSync(path.join(build,"chromium-version"),"utf8").trim(),"158.0.8127.91");
    assert.match(said(await mcp.call("browser_snapshot")),/Local browser fixture/);
  }finally{await mcp.close();}
});

// Stable follows a public channel separately from the pinned install. Both
// Google's list and its archive are served from loopback in a scratch home;
// Chrome itself is the same executable pipe stand-in as the Mac scenario.
const floorVersion="158.0.8127.91",stableVersion="159.0.0.12";
function googleCrc32c(bytes) {
  let crc=0xffffffff;
  for(const byte of bytes){
    crc^=byte;
    for(let bit=0;bit<8;bit++)crc=(crc&1)?(crc>>>1)^0x82f63b78:crc>>>1;
  }
  const result=Buffer.alloc(4);
  result.writeUInt32BE((crc^0xffffffff)>>>0);
  return result.toString("base64");
}

// A real ad-hoc-signed Mach-O app, not a script masquerading as one: the
// signed launcher runs the same CDP fixture in a sealed resource. ZIP keeps
// the executable signature and CodeResources; official CfT has no resource seal.
async function macStableZip(t,platform,version,broken,tampered,makeZip) {
  const fs=await import("node:fs"),{scratch,write}=await import("./adapter.mjs");
  const {execFileSync}=await import("node:child_process");
  const folder=scratch();
  t.after(()=>fs.rmSync(folder,{recursive:true,force:true}));
  const top=path.join(folder,"chrome-"+platform);
  const app=path.join(top,"Google Chrome for Testing.app");
  const executable=path.join(app,"Contents","MacOS","Google Chrome for Testing");
  const script=path.join(app,"Contents","Resources","chrome.js");
  write(script,chromeScript(version,broken));
  write(path.join(app,"Contents","Info.plist"),`<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Google Chrome for Testing</string>
<key>CFBundleIdentifier</key><string>run.kuvo.chrome-fixture</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>${version}</string>
</dict></plist>`);
  const source=path.join(folder,"launcher.c");
  write(source,`#include <unistd.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <limits.h>
int main(int argc, char **argv) {
  char file[PATH_MAX];
  if (!realpath(argv[0], file)) return 1;
  char *slash = strrchr(file, '/');
  if (!slash) return 1;
  *slash = 0;
  char script[PATH_MAX];
  if (snprintf(script, sizeof(script), "%s/../Resources/chrome.js", file) >= sizeof(script)) return 1;
  char **args = calloc(argc + 2, sizeof(char *));
  if (!args) return 1;
  args[0] = ${JSON.stringify(process.execPath)};
  args[1] = script;
  for (int i = 1; i < argc; i++) args[i + 1] = argv[i];
  execv(args[0], args);
  return 1;
}`);
  fs.mkdirSync(path.dirname(executable),{recursive:true});
  execFileSync("/usr/bin/clang",[source,"-o",executable]);
  execFileSync("/usr/bin/codesign",["--force","--sign","-",app]);
  execFileSync("/usr/bin/codesign",["--verify","--deep","--strict",app]);
  if(tampered)fs.appendFileSync(script,"\n// Changed after signing.\n");
  const entries=[];
  function collect(dir){
    for(const entry of fs.readdirSync(dir,{withFileTypes:true})){
      const file=path.join(dir,entry.name);
      if(entry.isDirectory())collect(file);
      else entries.push({name:path.relative(folder,file),data:fs.readFileSync(file),mode:fs.statSync(file).mode&0o777});
    }
  }
  collect(top);
  return makeZip(entries);
}

async function stableBrowser(t,{outcome="success",older=false,holdList=false,legacy=false,vaultMachine=false}={}) {
  const fs=await import("node:fs"),{write,until}=await import("./adapter.mjs");
  const {createHash}=await import("node:crypto");
  const {makeZip,makeRpm,served,startSource}=await import("./stand-ins/browser-source-stand-in.mjs");
  const mac=process.platform==="darwin",system=mac?"darwin":"linux",arch=process.arch==="arm64"?"aarch64":"x86_64";
  const platform=mac?(arch==="aarch64"?"mac-arm64":"mac-x64"):(arch==="aarch64"?"linux-arm64":"linux64");
  const executable=mac?"Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing":"chrome";
  const zip=(version,broken=false)=>makeZip([{name:"chrome-"+platform+"/"+executable,data:chromeScript(version,broken),mode:0o755}]);
  const pinnedZip=zip(floorVersion);
  const rpm=makeRpm([{name:"./usr/lib64/libexample.so.1",data:"fixture library"}]);
  const {pins,files}=served({[system]:{version:floorVersion,aarch64:pinnedZip,x86_64:pinnedZip,...(!mac?{packages:{[arch]:[{name:"example",rpm}]}}:{})}});
  const stableUrl=`https://storage.googleapis.com/chrome-for-testing-public/${stableVersion}/${platform}/chrome-${platform}.zip`;
  const advertisedUrl=outcome==="foreign"?stableUrl.replace("storage.googleapis.com","example.test"):stableUrl;
  const manifest=Buffer.from(JSON.stringify({timestamp:"2026-11-30T00:00:00Z",channels:{Stable:{channel:"Stable",version:stableVersion,revision:"12345",downloads:{chrome:[{platform,url:advertisedUrl}]}}}}));
  const releaseVersion=outcome==="wrongVersion"?"159.0.0.11":stableVersion;
  const archive=outcome==="badLayout"?makeZip([{name:"other/not-chrome",data:"bad layout"}]):
    mac?await macStableZip(t,platform,releaseVersion,outcome==="failedStart",outcome==="badSeal",makeZip):
    zip(releaseVersion,outcome==="failedStart");
  const corrupted=Buffer.from(archive);
  corrupted[0]^=1;
  let release;
  const gate=holdList?new Promise(resolve=>{release=resolve;}):Promise.resolve();
  const source=await startSource(files,async address=>{
    if(address===stableList){
      await gate;
      return outcome==="offline"?{disconnect:true}:{status:200,headers:{"content-type":"application/json","content-length":manifest.length},body:manifest};
    }
    if(address===stableUrl||address===advertisedUrl){
      const hashes=[];
      if(outcome!=="missingCrc")hashes.push(`crc32c=${googleCrc32c(archive)}`);
      if(outcome!=="missingMd5")hashes.push(`md5=${createHash("md5").update(outcome==="badMd5"?corrupted:archive).digest("base64")}`);
      return {status:200,headers:{"content-type":"application/zip","content-length":archive.length,"x-goog-hash":hashes.join(",")},body:outcome==="badHash"?corrupted:archive};
    }
    return null;
  });
  t.after(()=>{release?.();return source.close();});
  const {computer}=await bench(t);
  const box=await computer("Stable Chrome",undefined,folder=>{
    const pin=path.join(folder,"pins.json");write(pin,JSON.stringify(pins));
    return {OPENCODE_PASSWORD:"fixture-local-password",KUVO_TEST_NO_PEERS:"1",KUVO_BROWSER_SOURCE:source.url,KUVO_BROWSER_PINS:pin,KUVO_BROWSER_SYSTEM:system,KUVO_BROWSER_IDLE:"1"};
  });
  write(path.join(box.home,"box","kind"),mac&&!vaultMachine?"mac\n":"machine\n");
  const browser=path.join(box.home,"browser");
  const initialVersion=older?"155.0.8059.79":floorVersion;
  const oldBuild=path.join(browser,legacy?"current":`${initialVersion}-fixture`);
  const createBuild=(folder,version)=>{
    write(path.join(folder,"chromium-version"),version+"\n");
    write(path.join(folder,"chrome"),chromeScript(version));
    fs.chmodSync(path.join(folder,"chrome"),0o755);
  };
  createBuild(oldBuild,initialVersion);
  // One more old build tests pruning after a successful switch.
  const retired=path.join(browser,"154.0.0.1-fixture");
  createBuild(retired,"154.0.0.1");
  if(!legacy)fs.symlinkSync(oldBuild,path.join(browser,"current"));
  write(path.join(browser,"profile","migration-fixture"),"working profile");
  if(!mac){
    // The checked Linux dependencies live beside the executable, like a
    // normal pinned build; newer Chrome needs those same dependencies.
    write(path.join(oldBuild,"lib","libexample.so.1"),"fixture library");
  }
  const url=await webPage(t);
  conversation(box,{id:"ses_browser",title:"Browser",directory:box.home});
  const resident=box.start(),record=await resident.ready(),ask=box.connect(record);
  assert.equal((await ask("GET","kuvo/info")).status,200);
  const mcp=await browserMcp(box);
  const status=async()=>{const reply=await ask("GET","kuvo/browser");assert.equal(reply.status,200);return reply.json;};
  const current=()=>installedBuild(fs,browser);
  const launchLog=path.join(browser,"home","launch-fixture.jsonl");
  const launches=()=>fs.existsSync(launchLog)?fs.readFileSync(launchLog,"utf8").split("\n").slice(0, -1).map(JSON.parse):[];
  const checked=()=>until(async()=>{const state=await status();return state.lastChecked!=null&&state;}, "Stable was not checked",30000);
  const staged=()=>until(()=>fs.readdirSync(browser).filter(name=>name.startsWith(stableVersion+"-")).map(name=>path.join(browser,name)).find(folder=>fs.existsSync(path.join(folder,"chromium-version"))),"The Stable build was not prepared",30000);
  const asleep=()=>until(()=>!fs.existsSync(path.join(box.home,"run","browser.pid")),"Chrome did not sleep",15000);
  return {box,ask,mcp,url,source,record,resident,status,current,oldBuild,retired,launches,checked,staged,asleep,release,stableUrl,advertisedUrl,fs};
}

// Windows has no shell/Node executable fixture for Chrome's sandboxed pipe.
const stableCases={timeout:90000,skip:process.platform==="win32"};

test("the final browser fill checks the port of the document that owns the field", () => {
  const { scripts } = JSON.parse(readFileSync(new URL("../../box/resources/browser/config.json", import.meta.url), "utf8"));
  const fill = new Function("find", "index", "refusal", "viewOf", "value", scripts.fill);
  const refusal = new Function("site", "wanted", `${scripts.find}\nreturn refusal;`);
  class Input {
    localName = "input";
    type = "password";
    ownerDocument = { location: new URL("https://example.org:8443/login") };
    set value(value) { this.filled = value; }
    scrollIntoView() {}
    focus() {}
    dispatchEvent() {}
    setAttribute() {}
  }
  const field = new Input();
  const run = site => fill(() => field, 1, refusal(site, "password"), () => ({HTMLInputElement:Input, Event}), "fixture");
  assert.match(run("example.org"), /nothing was filled/);
  assert.equal(field.filled, undefined);
  assert.equal(run("example.org:8443"), "ok");
  assert.equal(field.filled, "fixture");
});

test("the live box browser fills a named vault sign-in and offers saved names on an ask",stableCases,async t=>{
  const fixture=await stableBrowser(t,{holdList:true,vaultMachine:true});
  const {ask,mcp,url,box,fs,resident}=fixture;
  t.after(()=>mcp.client.stop());
  const {until}=await import("./adapter.mjs");
  const header={"x-kuvo-from":"app"};
  const made=await ask("POST","kuvo/vault/items",{
    name:"Fixture login",kind:"login",sites:[url],values:{password:"fixture-vault-password"}
  },header);
  assert.equal(made.status,200,made.text);
  const item=made.json.item;
  assert.equal((await ask("POST","kuvo/vault/grants",{item:item.id,who:{everyone:true},how:"own"},header)).status,200);
  await mcp.call("browser_navigate",{url:url+"/login"});
  const tool= (callId,args)=>box.agents.holdTurn("ses_browser",{name:"browser_sign_in",callId,args});
  await tool("fill_named",{password:2,item:item.id});
  const filled=said(await mcp.call("browser_sign_in",{password:2,item:item.id}));
  assert.match(filled,/Filled the password/);
  assert.doesNotMatch(filled,/fixture-vault-password/);
  const marker=path.join(box.home,"browser","home","vault-fill-fixture.json");
  assert.deepEqual(JSON.parse(fs.readFileSync(marker,"utf8")),{passwordFilled:true});
  const other=await ask("POST","kuvo/vault/items",{name:"Other site",kind:"login",sites:["another.test"],values:{password:"different-fixture"}},header);
  assert.equal(other.status,200);
  assert.equal((await ask("POST","kuvo/vault/grants",{item:other.json.item.id,who:{everyone:true},how:"own"},header)).status,200);
  fs.unlinkSync(marker);
  await tool("wrong_live_site",{password:2,item:other.json.item.id});
  const wrong=said(await mcp.call("browser_sign_in",{password:2,item:other.json.item.id}));
  assert.match(wrong,/isn't one of its sites/);
  assert.ok(!fs.existsSync(marker),"no fill was delivered to the other site's page");
  assert.equal((await ask("POST","kuvo/vault/pause",{paused:false,bot:"ses_browser"},header)).status,200);
  assert.equal((await ask("POST","kuvo/vault/grants",{item:item.id,who:{everyone:true},how:null},header)).status,200);
  await tool("ask_saved",{password:2});
  const pending=mcp.call("browser_sign_in",{password:2});
  const card=await until(async()=> (await ask("GET","kuvo/asks",undefined,header)).json?.asks?.find(a=>a.kind==="signIn"),"The sign-in card did not appear",15000);
  assert.deepEqual(card.savedItems.map(choice=>[choice.id,choice.name]),[[item.id,"Fixture login"]]);
  assert.equal(card.offersToSave,true);
  assert.ok(!JSON.stringify(card).includes("fixture-vault-password"));
  const pid=path.join(box.home,"run","browser.pid");
  // The live ask must not depend on a separate legacy browser process record.
  const kept=fs.readFileSync(pid);
  fs.unlinkSync(pid);
  try {
    assert.deepEqual((await ask("GET","kuvo/asks",undefined,header)).json.asks.map(a=>a.id),[card.id]);
    const choice=card.savedItems[0];
    const pick={answer:"signIn",savedId:choice.id,savedChanged:choice.changed};
    assert.equal((await ask("POST","kuvo/asks/"+card.id,pick)).status,403);
    assert.equal((await ask("POST","kuvo/asks/"+card.id,pick,header)).status,200);
  } finally {
    fs.writeFileSync(pid,kept);
  }
  const picked=said(await pending);
  assert.match(picked,/Filled the password/);
  assert.doesNotMatch(picked,/fixture-vault-password/);
  await tool("save_manual",{password:2});
  const manual=mcp.call("browser_sign_in",{password:2});
  const manualCard=await until(async()=> (await ask("GET","kuvo/asks",undefined,header)).json?.asks?.find(a=>a.kind==="signIn"),"The manual sign-in card did not appear",15000);
  const saved=await ask("POST","kuvo/asks/"+manualCard.id,{
    answer:"signIn",password:"fixture-vault-password",save:true,saveName:"Saved by hand"
  },header);
  assert.equal(saved.status,200,saved.text);
  assert.doesNotMatch(saved.text,/fixture-vault-password/);
  assert.match(said(await manual),/Filled the password/);
  const list=await ask("GET","kuvo/vault",undefined,header);
  const manuallySaved=list.json.items.find(item=>item.name==="Saved by hand");
  assert.ok(manuallySaved);
  assert.deepEqual((await ask("POST","kuvo/vault/items/"+manuallySaved.id+"/same",{values:{password:"fixture-vault-password"}},header)).json,{same:true});
  assert.doesNotMatch(resident.log(),/fixture-vault-password/);
  await box.agents.finishTurn("ses_browser");
  await mcp.close();
});

test("a Stable update downloads during an agent's browser task and switches at the next idle launch",stableCases,async t=>{
  const fixture=await stableBrowser(t,{holdList:true});
  const {ask,mcp,url,source,oldBuild,retired,current,launches,release,staged,checked,asleep,status,fs,stableUrl,resident}=fixture;
  let waiting;
  try{
    assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    const pending=mcp.call("browser_ask_user",{instruction:"Finish the browser task"});
    const {until}=await import("./adapter.mjs");
    waiting=await until(async()=>(await ask("GET","kuvo/asks")).json?.asks?.find(a=>a.kind==="action"),"The agent's browser task did not ask",15000);
    release();
    const candidate=await staged();
    assert.ok(Number.isFinite((await checked()).lastChecked));
    if(process.platform==="darwin")await until(()=>resident.log().includes("macOS strict code signature verification passed"),()=>resident.log(),10000);
    assert.equal((await status()).installed,floorVersion);
    assert.equal(current(),oldBuild);
    assert.deepEqual(launches(),[floorVersion],"The agent's browsing process hasn't been replaced");
    assert.ok(fs.existsSync(candidate));
    assert.ok(source.asked.includes(stableList));
    assert.ok(source.asked.includes(stableUrl));
    assert.equal((await ask("POST",`kuvo/asks/${waiting.id}`,{answer:"done"})).status,200);
    await pending;waiting=null;
    await asleep();
    assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    assert.equal((await status()).installed,stableVersion);
    assert.equal(current(),candidate);
    assert.deepEqual(launches(),[floorVersion,stableVersion]);
    assert.ok(fs.existsSync(oldBuild),"The previous working build is kept");
    assert.ok(!fs.existsSync(retired),"Older builds are pruned");
    if(process.platform==="darwin"){
      const {execFileSync}=await import("node:child_process");
      assert.doesNotMatch(execFileSync("/usr/bin/xattr",["-lr",candidate],{encoding:"utf8"}),/com\.apple\.quarantine/);
    }
  }finally{release();if(waiting)await ask("POST",`kuvo/asks/${waiting.id}`,{answer:"declined"});await mcp.close();await asleep();}
});

for(const outcome of ["failedStart","wrongVersion"])test(
  outcome==="failedStart"?"a Stable build that fails to start rolls back to the working browser":"a Stable build reporting the wrong version is never made current",
  stableCases,async t=>{
    const {mcp,url,oldBuild,current,launches,staged,checked,asleep,status,fs}=await stableBrowser(t,{outcome});
    try{
      await staged();await checked();
      assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
      assert.equal((await status()).installed,floorVersion);
      assert.equal(current(),oldBuild);
      assert.equal(launches().at(-1),floorVersion);
      const refusedVersion=outcome==="wrongVersion"?"159.0.0.11":stableVersion;
      assert.ok(launches().includes(refusedVersion),"The launch was tried before rolling back");
      assert.ok(fs.existsSync(oldBuild));
      assert.equal(fs.readFileSync(path.join(oldBuild,"..","profile","migration-fixture"),"utf8"),"working profile");
      const failedTrials=launches().filter(version=>version===refusedVersion).length;
      await asleep();
      assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
      assert.equal(launches().filter(version=>version===refusedVersion).length,failedTrials,"The rejected build wasn't retried on the next task");
    }finally{await mcp.close();await asleep();}
  });

for(const outcome of ["badHash","badMd5","missingCrc","missingMd5","badLayout","foreign","offline"])test({
  badHash:"a Stable archive with an incorrect Google checksum is refused",
  badMd5:"a Stable archive with an incorrect Google MD5 is refused",
  missingCrc:"a Stable archive without a Google CRC32C is refused",
  missingMd5:"a Stable archive without a Google MD5 is refused",
  badLayout:"a Stable archive with the wrong layout is refused",
  foreign:"a Stable download off Google's storage host is refused",
  offline:"an unavailable Stable list leaves the installed browser alone",
}[outcome],stableCases,async t=>{
  const {mcp,url,source,oldBuild,current,launches,checked,asleep,status,fs,advertisedUrl}=await stableBrowser(t,{outcome});
  try{
    const check=await checked();
    assert.ok(Number.isFinite(check.lastChecked));
    assert.equal(check.installed,floorVersion);
    assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    assert.equal((await status()).installed,floorVersion);
    assert.deepEqual(launches(),[floorVersion]);
    assert.equal(current(),oldBuild);
    assert.ok(fs.existsSync(oldBuild));
    if(outcome==="foreign")assert.ok(!source.asked.includes(advertisedUrl),"The foreign storage host must not even be contacted");
    if(outcome==="offline")assert.deepEqual(downloads(source),[]);
    if(["badHash","badMd5","missingCrc","missingMd5","badLayout"].includes(outcome))assert.ok(source.asked.includes(advertisedUrl),"The invalid archive was actually downloaded");
  }finally{await mcp.close();await asleep();}
});

test("an older installed Chrome catches up to Stable without a manual update",stableCases,async t=>{
  const {mcp,url,launches,staged,checked,asleep,status}=await stableBrowser(t,{older:true});
  try{
    await staged();await checked();
    assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    const state=await status();
    assert.equal(state.chromium,floorVersion);
    assert.equal(state.installed,stableVersion);
    assert.equal(launches().at(-1),stableVersion);
  }finally{await mcp.close();await asleep();}
});

test("a Stable switch preserves a legacy current directory as the previous build",stableCases,async t=>{
  const {box,mcp,url,current,staged,checked,asleep,status,fs}=await stableBrowser(t,{legacy:true});
  try{
    const candidate=await staged();await checked();
    assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
    assert.equal((await status()).installed,stableVersion);
    assert.equal(current(),candidate);
    const browser=path.join(box.home,"browser");
    const previous=fs.readdirSync(browser).find(name=>name.startsWith("legacy-"));
    assert.ok(previous,"The legacy current directory is kept");
    assert.equal(fs.readFileSync(path.join(browser,previous,"chromium-version"),"utf8").trim(),floorVersion);
  }finally{await mcp.close();await asleep();}
});

test("a macOS Stable archive logs a failed strict ad-hoc seal check but accepts verified download bytes",
  {...stableCases,skip:process.platform!=="darwin"},async t=>{
    const {mcp,url,source,current,launches,staged,checked,asleep,status,stableUrl,resident}=await stableBrowser(t,{outcome:"badSeal"});
    try{
      const candidate=await staged();await checked();
      const {until}=await import("./adapter.mjs");
      await until(()=>resident.log().includes("macOS strict code signature verification failed (informational)"),()=>resident.log(),10000);
      assert.ok(source.asked.includes(stableUrl),"The changed archive was downloaded");
      assert.match(said(await mcp.call("browser_navigate",{url})),/Local browser fixture/);
      assert.equal((await status()).installed,stableVersion);
      assert.equal(current(),candidate);
      assert.deepEqual(launches(),[stableVersion]);
    }finally{await mcp.close();await asleep();}
  });

// The two residents and their authenticated relay socket are real. Only the
// Chrome DevTools pipe is scripted, to keep navigation pending deterministically.
const remoteBrowserCases = {timeout: 60000, skip: process.platform === "win32"};
async function pairBrowser(t,{relay,leases},a,b) {
  const {relayDesktop}=await import("./paired.mjs");
  const {until}=await import("./adapter.mjs");
  const primary = a.connect(await a.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, {"x-kuvo-from":"mac"});
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The viewer computer did not claim its lease");
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const running = b.start(), member = b.connect(await running.ready());
  const desktop = await relayDesktop(t, relay, b, member, Buffer.alloc(32, 97), 423, "Viewer desktop", {pairOn:primary});
  return {desktop,running};
}

async function remoteBrowser(t, multiTab = false) {
  const fs = await import("node:fs");
  const http = await import("node:http");
  const {once} = await import("node:events");
  const {write, until, readJSON} = await import("./adapter.mjs");
  const lab = await bench(t);
  const {computer} = lab;
  const a = await computer("Viewer");
  const b = await computer("Browser", undefined, () => ({KUVO_BROWSER_IDLE:"1"}));
  let chrome;
  if (multiTab) {
    chrome = (await import("./stand-ins/browser-tabs-stand-in.mjs")).tabsBrowser(b.home);
  } else {
    const build = path.join(b.home, "browser", "current");
    write(path.join(build, "chromium-version"), "158.0.8127.91\n");
    write(path.join(build, "chrome"), chromeScript("158.0.8127.91"));
    fs.chmodSync(path.join(build, "chrome"), 0o755);
  }
  let release, arrived;
  const search = new Promise(resolve => { arrived = resolve; });
  const gate = new Promise(resolve => { release = resolve; });
  const site = http.createServer(async (req, res) => {
    if (req.url === "/search") { arrived(); await gate; }
    res.end("<title>" + req.url + "</title><h1>Fixture</h1>");
  });
  site.listen(0, "127.0.0.1");
  await once(site, "listening");
  t.after(() => { release(); site.closeAllConnections(); site.close(); });
  const url = "http://127.0.0.1:" + site.address().port;
  const {desktop,running}=await pairBrowser(t,lab,a,b);
  const socket = await desktop.socket("kuvo/browser/view");
  const send = (message) => socket.send(JSON.stringify(message) + "\n");
  const frames = [];
  async function next(predicate) {
    const index = frames.findIndex(predicate);
    if (index !== -1) return frames.splice(index,1)[0];
    for (;;) {
      const message = await socket.next();
      assert.ok(!message.end, "The live browser socket closed during navigation: " + running.log());
      if (message.binary) {
        const length = message.binary.readUInt32BE(0);
        const frame = JSON.parse(message.binary.subarray(4, 4 + length));
        frame.fixtureUrl = message.binary.subarray(4 + length).toString();
        send({method:"Kuvo.frameAck",params:{frameId:frame.params.frameId}});
        if (predicate(frame)) return frame;
        frames.push(frame);
      } else {
        const event = JSON.parse(message.text);
        if (predicate(event)) return event;
      }
    }
  }
  async function viewed() {
    assert.equal(socket.status, 101);
    const pages = await next(event => event.method === "Kuvo.pages");
    const targetId = pages.params.pages[0].targetId;
    const pid = readJSON(path.join(b.home, "run", "browser.pid"));
    const go = (id, suffix) => send({id,method:"Kuvo.go",params:{targetId,input:url+suffix}});
    send({id:1,method:"Kuvo.view",params:{targetId,width:480,height:320}});
    assert.ok((await next(e => e.id === 1)).result);
    return {targetId, pid, go};
  }
  const frame = suffix => next(e => e.method === "Kuvo.frame" && e.fixtureUrl === url + suffix);
  return {socket, b, search, release, fs, until, readJSON, send, next, viewed, frame, chrome};
}

test("a relay viewer skips repeated pictures but gets scroll changes and dropped pictures", remoteBrowserCases, async t => {
  const {socket, chrome, until, send} = await remoteBrowser(t, true);
  assert.equal(socket.status, 101);
  t.after(() => socket.close());
  async function picture() {
    for (;;) {
      const {binary, end} = await socket.next();
      assert.ok(!end);
      if (binary) {
        const offset = 4 + binary.readUInt32BE();
        const {params} = JSON.parse(binary.subarray(4, offset));
        return {...params, data: binary.subarray(offset).toString("base64")};
      }
    }
  }
  const [{targetId}] = await chrome.step("tabs");
  await chrome.step("follow", {id: targetId, url: site + "/inbox"});
  const show = () => send({method: "Kuvo.view", params: {targetId, width: 480, height: 320}});
  const ack = frameId => send({method: "Kuvo.frameAck", params: {frameId}});
  show();
  const first = await picture();
  ack(first.frameId);

  // Chrome must get credit even for a picture never forwarded.
  async function paint(sessionId, scrollOffsetY) {
    await chrome.step("tell", {
      id: targetId, method: "Page.screencastFrame",
      params: {sessionId, data: first.data, metadata: {scrollOffsetY}},
    });
    await until(async () => (await chrome.step("calls"))["Page.screencastFrameAck"] >= sessionId, "capture credit");
  }
  await paint(2, 0);
  // A title update still reaches the viewer without a second picture.
  await chrome.step("title", {id: targetId, title: "Inbox", draws: false});
  for (;;) {
    const {binary, text, end} = await socket.next();
    assert.ok(!end);
    assert.ok(!binary, "sent an identical picture");
    const event = JSON.parse(text);
    if (event.method === "Kuvo.pages" && event.params.pages.some(p => p.targetId === targetId && p.title === "Inbox")) break;
  }
  await paint(3, 42);
  const scrolled = await picture();
  assert.equal(scrolled.scrollY, 42);
  assert.equal(scrolled.data, first.data);
  send({method: "Kuvo.frameDropped", params: {frameId: scrolled.frameId, reason: "backpressure"}});
  const retry = await picture();
  assert.deepEqual(retry, {...scrolled, frameId: scrolled.frameId + 1});
  ack(retry.frameId);

  await chrome.step("title", {id: targetId, title: "Changed", draws: true});
  const changed = await picture();
  assert.notEqual(changed.data, first.data);
  ack(changed.frameId);
  send({method: "Kuvo.view", params: {targetId: null}});
  show();
  assert.equal((await picture()).data, changed.data);
});

test("a remote browser streams a page, search and result on the same socket", remoteBrowserCases, async t => {
  const {socket, b, release, readJSON, next, viewed, frame} = await remoteBrowser(t);
  try {
    const {pid, go} = await viewed();
    release();
    for (const [id, suffix] of [[2,"/"], [3,"/search"], [4,"/result"]]) {
      go(id, suffix);
      assert.ok((await next(e => e.id === id)).result);
      await frame(suffix);
    }
    assert.equal(readJSON(path.join(b.home, "run", "browser.pid")), pid);
  } finally {
    release();
    socket.close();
  }
});

test("a remote browser stays connected when input backs up during navigation", remoteBrowserCases, async t => {
  const {socket, b, search, release, fs, until, readJSON, send, next, viewed, frame} = await remoteBrowser(t);
  try {
    const {targetId, pid, go} = await viewed();
    go(2, "/");
    assert.ok((await next(e => e.id === 2)).result);
    await frame("/");
    go(3, "/search");
    await search;
    // A slow navigation takes longer than typing a few words (key down/up).
    for (let id = 4; id < 44; id++) send({
      // The panel normally sends key input without a reply ID. Request one
      // on the last accepted release, to know when the queue has drained.
      ...(id === 35 ? {id} : {}),method:"Kuvo.input",params:{
      targetId,kind:"key",type:id%2===0?"rawKeyDown":"keyUp",key:"a",code:"KeyA",
    }});
    send({id:44,method:"Kuvo.input",params:{targetId,kind:"text",text:"excess"}});
    const busy = await next(e => e.id === 44);
    assert.ok(busy.error);
    release();
    assert.ok((await next(e => e.id === 35)).result);
    await frame("/search");
    go(45, "/result");
    assert.ok((await next(e => e.id === 45)).result);
    await frame("/result");
    assert.equal(readJSON(path.join(b.home, "run", "browser.pid")), pid);
  } finally {
    release();
    socket.close();
    await until(() => !fs.existsSync(path.join(b.home, "run", "browser.pid")), "Browser did not idle", 15000);
  }
});

test("a remote browser socket ends when its Chrome process exits", remoteBrowserCases, async t => {
  const {socket, b, readJSON} = await remoteBrowser(t);
  try {
    assert.equal(socket.status, 101);
    for (;;) {
      const message = await socket.next();
      assert.ok(!message.end, "Browser failed to start");
      if (!message.binary && JSON.parse(message.text).method === "Kuvo.pages") break;
    }
    // This process belongs to the fixture's scratch home, never a live browser.
    process.kill(readJSON(path.join(b.home, "run", "browser.pid")), "SIGTERM");
    for (;;) {
      if ((await socket.next()).end) break;
    }
  } finally {
    socket.close();
  }
});

test("live-view user password offers are private, bound to the site, and save only on explicit consent",stableCases,async t=>{
  const {ask,mcp,url,box,fs,resident,record}=await stableBrowser(t,{holdList:true,vaultMachine:true});
  t.after(()=>mcp.client.stop());
  const header={"x-kuvo-from":"app"};
  const secret="fixture-panel-saved-password", manual="fixture-panel-new-password";
  const made=await ask("POST","kuvo/vault/items",{
    name:"Panel login",kind:"login",sites:[url],username:"fixture-user",values:{password:secret}
  },header);
  assert.equal(made.status,200,made.text);
  const item=made.json.item;
  const other=await ask("POST","kuvo/vault/items",{
    name:"Other login",kind:"login",sites:["another.test"],values:{password:"fixture-other"}
  },header);
  assert.equal(other.status,200,other.text);
  const view=await openView(record,true);
  t.after(()=>view.close());
  await view.until(m=>m.method==="Kuvo.hello");
  const pages=await view.until(m=>m.method==="Kuvo.pages");
  const targetId=pages.params.pages[0].targetId;
  assert.ok(targetId);
  let next=0;
  async function action(method,params={}){
    const id=++next;
    view.send({id,method,params:{targetId,...params}});
    return await view.until(m=>m.id===id);
  }
  assert.ok((await action("Kuvo.view",{width:480,height:320})).result);
  assert.ok((await action("Kuvo.go",{input:url+"/panel-login"})).result);
  const offer=(await view.until(m=>m.method==="Kuvo.passwordOffer")).params;
  assert.equal(offer.site,new URL(url).host);
  assert.deepEqual(offer.items.map(i=>i.id),[item.id]);
  assert.ok(!JSON.stringify(offer).includes(secret));
  const caller=await openView(record);
  try{
    caller.send({id:1,method:"Kuvo.passwordUse",params:{targetId,promptId:offer.id,itemId:item.id,changed:item.changed}});
    assert.ok((await caller.until(m=>m.id===1)).error);
  }finally{await caller.close();}
  const used=await action("Kuvo.passwordUse",{promptId:offer.id,itemId:item.id,changed:item.changed});
  assert.ok(used.result,JSON.stringify(used));
  assert.ok(!JSON.stringify(used).includes(secret));
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(box.home,"browser","home","panel-fill-fixture.json"),"utf8")),{passwordFilled:true});
  const activity=await ask("GET","kuvo/vault/activity",undefined,header);
  assert.equal(activity.status,200,activity.text);
  assert.ok(activity.json.entries.some(entry=>entry.what==="used"&&entry.item===item.id&&entry.site===new URL(url).host));
  // Using a saved item does not make a manual-save prompt, even when
  // the viewer submits the form.
  assert.ok((await action("Kuvo.input",{kind:"key",type:"rawKeyDown",key:"Enter",text:"\r"})).result);
  assert.ok(!view.has(m=>m.method==="Kuvo.passwordSaveOffer"));
  // A new document on the same target can't reuse the older offer; a site
  // not covered by the item never gets an offer in the first place.
  assert.ok((await action("Kuvo.go",{input:url+"/panel-login?second"})).result);
  const second=(await view.until(m=>m.method==="Kuvo.passwordOffer")).params;
  assert.notEqual(second.id,offer.id);
  const pause=await ask("POST","kuvo/vault/pause",{item:item.id,paused:true},header);
  assert.equal(pause.status,200,pause.text);
  const paused=await action("Kuvo.passwordUse",{promptId:second.id,itemId:item.id,changed:item.changed});
  assert.match(paused.error.message,/paused/i);
  assert.equal((await ask("POST","kuvo/vault/pause",{item:item.id,paused:false},header)).status,200);
  assert.ok((await action("Kuvo.go",{input:url+"/panel-login?third"})).result);
  const current=(await view.until(m=>m.method==="Kuvo.passwordOffer")).params;
  assert.ok((await action("Kuvo.go",{input:url.replace("localhost","127.0.0.1")+"/panel-login"})).result);
  assert.ok((await action("Kuvo.passwordUse",{promptId:current.id,itemId:item.id,changed:item.changed})).error);
  assert.ok(!view.has(m=>m.method==="Kuvo.passwordOffer"&&m.params.site===new URL(url).host.replace("localhost","127.0.0.1")));
  assert.ok((await action("Kuvo.go",{input:url+"/panel-signin"})).result);
  const third=(await view.until(m=>m.method==="Kuvo.passwordOffer")).params;
  assert.ok((await action("Kuvo.passwordDismiss",{promptId:third.id})).result);
  assert.ok((await action("Kuvo.input",{kind:"text",text:manual})).result);
  assert.ok((await action("Kuvo.input",{kind:"key",type:"rawKeyDown",key:"Enter",text:"\r"})).result);
  const save=(await view.until(m=>m.method==="Kuvo.passwordSaveOffer")).params;
  assert.equal(save.site,new URL(url).host);
  assert.equal(save.computer,"Stable Chrome");
  assert.equal(save.username,"manual-fixture-user");
  assert.ok(!JSON.stringify(save).includes(manual));
  const before=await ask("GET","kuvo/vault",undefined,header);
  assert.equal(before.status,200,before.text);
  assert.ok(!JSON.stringify(before.json).includes("Panel saved by hand"));
  const saved=await action("Kuvo.passwordSave",{promptId:save.id,name:"Panel saved by hand",onlyHere:true});
  assert.ok(saved.result,JSON.stringify(saved));
  assert.ok(!JSON.stringify(saved).includes(manual));
  const newItem=saved.result.item;
  assert.equal(newItem.name,"Panel saved by hand");
  assert.deepEqual((await ask("POST","kuvo/vault/items/"+newItem.id+"/same",{values:{password:manual}},header)).json,{same:true});
  assert.ok((await action("Kuvo.passwordSave",{promptId:save.id,name:"Duplicate replay"})).error);
  assert.equal(save.neverTitle,"Never for This Site");
  assert.ok((await action("Kuvo.go",{input:url+"/panel-signin?never"})).result);
  const use=(await view.until(m=>m.method==="Kuvo.passwordOffer")).params;
  assert.ok((await action("Kuvo.passwordDismiss",{promptId:use.id,never:true})).error);
  assert.ok((await action("Kuvo.passwordDismiss",{promptId:use.id})).result);
  assert.ok((await action("Kuvo.input",{kind:"text",text:manual})).result);
  assert.ok((await action("Kuvo.input",{kind:"key",type:"rawKeyDown",key:"Enter",text:"\r"})).result);
  const never=(await view.until(m=>m.method==="Kuvo.passwordSaveOffer")).params;
  const originalItems=(await ask("GET","kuvo/vault",undefined,header)).json.items.map(i=>i.id).sort();
  assert.ok((await action("Kuvo.passwordDismiss",{promptId:never.id,never:true})).result);
  assert.ok((await action("Kuvo.passwordDismiss",{promptId:never.id,never:true})).error);
  const settings=await ask("GET","kuvo/browser/settings");
  assert.ok(settings.json.never.includes(new URL(url).host));
  assert.equal(settings.json.offersToSave,true);
  assert.ok((await action("Kuvo.go",{input:url+"/panel-disabled"})).result);
  const suppressed=(await view.until(m=>m.method==="Kuvo.passwordOffer")).params;
  assert.ok((await action("Kuvo.passwordDismiss",{promptId:suppressed.id})).result);
  assert.ok((await action("Kuvo.input",{kind:"text",text:manual})).result);
  assert.ok((await action("Kuvo.input",{kind:"key",type:"rawKeyDown",key:"Enter",text:"\r"})).result);
  assert.ok(!view.has(m=>m.method==="Kuvo.passwordSaveOffer"));
  assert.deepEqual((await ask("GET","kuvo/vault",undefined,header)).json.items.map(i=>i.id).sort(),originalItems);
  assert.equal((await ask("DELETE","kuvo/browser/settings/never/"+encodeURIComponent(new URL(url).host))).status,200);
  assert.equal((await ask("PATCH","kuvo/browser/settings",{offersToSave:false})).status,200);
  assert.ok((await action("Kuvo.go",{input:url+"/panel-disabled"})).result);
  const disabled=(await view.until(m=>m.method==="Kuvo.passwordOffer")).params;
  assert.ok((await action("Kuvo.passwordDismiss",{promptId:disabled.id})).result);
  assert.ok((await action("Kuvo.input",{kind:"text",text:manual})).result);
  assert.ok((await action("Kuvo.input",{kind:"key",type:"rawKeyDown",key:"Enter",text:"\r"})).result);
  assert.ok(!view.has(m=>m.method==="Kuvo.passwordSaveOffer"));
  assert.doesNotMatch(resident.log(),new RegExp(secret+"|"+manual));
});

test("personal tabs keep their order, pins and selection across viewers and idle restart",tabCases,async t=>{
  const {record,chrome}=await tabsBench(t,"1");
  const first=await watchTabs(record);
  let second;
  try {
    const ids=[];
    for(let i=0;i<10;i++){
      const {targetId}=await first.ask("Kuvo.newPanelTab",{panel:"personal",tab:String(i)});
      ids.push(targetId);
      await first.ask("Kuvo.go",{targetId,input:site+"/"+i});
    }
    second=await watchTabs(record);
    await first.ask("Kuvo.pinTab",{targetId:ids[8],pinned:true});
    await first.ask("Kuvo.moveTab",{targetId:ids[7],before:ids[1]});
    await first.ask("Kuvo.view",{targetId:ids[3],width:400,height:240});
    const check=f=>{
      const pages=f.pages.filter(p=>p.panel==="personal");
      assert.deepEqual(pages.map(p=>p.panelTab),["8","0","7","1","2","3","4","5","6","9"]);
      assert.deepEqual(pages.filter(p=>p.pinned).map(p=>p.panelTab),["8"]);
      assert.equal(pages.find(p=>p.targetId===f.active)?.panelTab,"3");
      assert.ok(pages.every(p=>p.url===site+"/"+p.panelTab));
    };
    // An older resize from a following viewer must not change selection.
    await second.ask("Kuvo.view",{targetId:ids[0],width:400,height:240,follow:true});
    check(await second.ask("Kuvo.pages"));
    await second.close();second=null;
    await first.close();
    await chrome.stopped();
    second=await watchTabs(record);
    check(await second.told(f=>f.pages.filter(p=>p.url.startsWith(site)).length===10));
  }finally{await second?.close();await first.close();}
});

test("a form destination is left blank after idle restart",tabCases,async t=>{
  const {record,chrome}=await tabsBench(t,"1");
  let tabs=await watchTabs(record);
  try {
    const {targetId:id}=await tabs.ask("Kuvo.newPanelTab",{panel:"personal",tab:"receipt"});
    // Model only Chrome’s navigation facts. No form, request or submission.
    await chrome.step("tell",{id,method:"Page.frameRequestedNavigation",params:{frameId:id,reason:"formSubmissionPost",url:site+"/receipt"}});
    await chrome.step("follow",{id,url:site+"/receipt"});
    await tabs.told(f=>tabs.page(f,id)?.url===site+"/receipt"&&!tabs.page(f,id).loading);
    await tabs.close();
    await chrome.stopped();
    tabs=await watchTabs(record);
    const restored=await tabs.told(f=>f.pages.some(p=>p.panelTab==="receipt"));
    assert.equal(restored.pages.find(p=>p.panelTab==="receipt").url,"about:blank");
    assert.equal((await chrome.step("calls"))["Page.navigate"]??0,0);
  }finally{await tabs.close();}
});

test("Storage restores deleted downloads once without replacing newer files",onMac,async t=>{
  const {ask,launch,remove,write,file,fs}=await downloadFixture(t);
  const deleted=async()=>(await ask("GET","kuvo/settings/storage")).json.groups.flatMap(g=>g.rows).find(r=>r.id==="deleted-downloads");
  const before=await launch();
  assert.equal((await remove(before.revision)).status,200);
  assert.ok(!fs.existsSync(file("complete.txt")));
  const kept=await deleted();
  assert.ok(kept?.actions.some(a=>a.id==="undo"));
  write(file("complete.txt"),"new");
  const undo=()=>ask("POST","kuvo/settings/storage/deleted-downloads/undo",{was:kept.revision});
  assert.equal((await undo()).status,200);
  assert.equal(fs.readFileSync(file("complete.txt"),"utf8"),"new");
  assert.equal(fs.readFileSync(file("second.txt"),"utf8"),"data");
  assert.equal(fs.readFileSync(file("complete (1).txt"),"utf8"),"data");
  assert.equal(await deleted(),undefined);
  assert.notEqual((await undo()).status,200);
});

test("legacy addresses stay unloaded alongside verified tabs on the same computer",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t);
  const {write}=await import("./adapter.mjs");
  write(path.join(box.home,"run","pages.json"),JSON.stringify([
    site+"/legacy",
    {session:"ses_browser",url:site+"/task"},
    {panel:"",panelTab:"old",url:site+"/personal",active:true,pinned:true},
    {panel:"",panelTab:"new",url:site+"/home",verifiedAddress:true}
  ]));
  const tabs=await watchTabs(record);
  try {
    const restored=await tabs.told(f=>f.pages.some(p=>p.url===site+"/home"&&!p.loading));
    assert.deepEqual(restored.pages.map(p=>[p.panelTab,p.url]),[["old","about:blank"],["new",site+"/home"]]);
    assert.equal(restored.pages[0].pinned,true);
    assert.equal(restored.active,restored.pages[0].targetId);
    assert.equal((await chrome.step("calls"))["Page.navigate"],1);
  } finally {await tabs.close();}
});

test("a finished bot's tabs stay closed on restart while a personal popup stays independent",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t);
  const {write}=await import("./adapter.mjs");
  write(path.join(box.home,"run","pages.json"),JSON.stringify([
    {session:"ses_browser",url:site+"/task",verifiedAddress:true,task:true,current:true},
    {panel:"",panelTab:"mine",url:site+"/personal",verifiedAddress:true,active:true}
  ]));
  const tabs=await watchTabs(record);
  try {
    const restored=await tabs.told(f=>f.pages.some(p=>p.url===site+"/personal"));
    assert.deepEqual(restored.pages.map(p=>p.panelTab),["mine"]);
    const opener=restored.active;
    await chrome.step("open",{opener,url:site+"/child"});
    const opened=await tabs.told(f=>f.pages.some(p=>p.opener===opener));
    const child=opened.pages.find(p=>p.opener===opener);
    assert.ok(child.panelTab && child.panelTab!=="mine");
    assert.equal(child.session,null);
    await tabs.ask("Kuvo.closeTab",{targetId:opener});
    assert.deepEqual((await tabs.ask("Kuvo.pages")).pages.map(p=>p.targetId),[child.targetId]);
    await tabs.ask("Kuvo.closeTab",{targetId:child.targetId});
    assert.ok((await tabs.ask("Kuvo.pages")).pages.every(p=>p.placeholder));
    const fresh=await tabs.ask("Kuvo.newPanelTab",{panel:"",tab:"fresh"});
    assert.equal((await tabs.ask("Kuvo.pages")).active,fresh.targetId);
  } finally {await tabs.close();}
});

test("remote input stays on the tab shown by that socket", remoteBrowserCases, async t => {
  const {socket, chrome, send, next, viewed, release} = await remoteBrowser(t, true);
  try {
    const {targetId} = await viewed();
    await next(e => e.method === "Kuvo.frame" && e.params.targetId === targetId);
    const other = await chrome.step("open", {url:site+"/background"});
    await next(e => e.method === "Kuvo.pages" && e.params.pages.some(p => p.targetId === other));
    for (const [id, target] of [[2,targetId],[3,other]]) {
      send({id,method:"Kuvo.input",params:{targetId:target,kind:"text",text:String(id)}});
      await next(e => e.id === id);
    }
    assert.equal(await chrome.step("text",{id:targetId}),"2");
    assert.equal(await chrome.step("text",{id:other}),"");
  } finally {
    release();
    socket.close();
  }
});

function seedBrowserBot(box,name) {
  const id="bot_"+name, session="ses_"+name;
  const folder=path.join(box.home,"bots",id);
  write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name,job:"",created:"2026-10-01T09:00:00Z"}));
  write(path.join(folder,"session"),session);
  conversation(box,{id:session,title:name,directory:box.home});
  return session;
}

const wake = {metadata:{kuvo:{person:false,wake:{summary:"Check for updates"}}}};

for (const older of [false,true]) test(
  "a bot leaves a one-time page for the next turn and a viewer on "+(older?"the previous release":"another computer"),
  {timeout:90000,skip:!chromeBuild || process.platform==="win32" || (older&&!process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN)},async t=>{
  const {previousDebugBox}=await import("./bench.mjs");
  const fs=await import("node:fs");
  const lab=await bench(t);
  const a=await lab.computer("Viewer",older?await previousDebugBox(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN):undefined);
  const b=await lab.computer("Browser",undefined,()=>({KUVO_BROWSER_IDLE:"1"}));
  const session=seedBrowserBot(b,"receipt");
  fs.mkdirSync(path.join(b.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(b.home,"browser","current"),"junction");
  const {desktop,running}=await pairBrowser(t,lab,a,b);
  const requests=[],url=await webPage(t,requests);
  const tabs=await watchTabs(await running.ready());
  const tools=await browserMcp(b,session);
  t.after(async()=>{await tools.close();await tabs.close();});
  await b.agents.holdTurn(session);
  said(await tools.call("browser_new_tab",{url:url+"/scratch"}));
  const scratch=(await tabs.ask("Kuvo.pages")).active;
  const opened=said(await tools.call("browser_new_tab",{url:url+"/once"}));
  const targetId=(await tabs.ask("Kuvo.pages")).active;
  assert.match(said(await tools.call("browser_click",{index:indexOf(opened,/Reveal/)})),/One-time detail/);
  // Someone else has taken the foreground. No one has viewed either task page yet.
  await tabs.ask("Kuvo.newPanelTab",{panel:"",tab:"unrelated"});
  await tabs.told(f=>tabs.page(f,targetId)?.title==="Revealed");
  await b.agents.finishTurn(session);
  await tabs.told(f=>!tabs.page(f,scratch));
  assert.equal(tabs.page(await tabs.ask("Kuvo.pages"),targetId)?.title,"Revealed");
  await tabs.close();

  // Exercise the real one-second idle shutdown with no viewer or tool lease.
  await new Promise(resolve=>setTimeout(resolve,1500));
  const socket=await desktop.socket("kuvo/browser/view");
  t.after(()=>socket.close());
  const next=async method=>{
    for (;;) {
      const message=await socket.next();
      assert.ok(!message.end,"Browser stream ended");
      if(message.binary) {
        const frame=JSON.parse(message.binary.subarray(4,4+message.binary.readUInt32BE(0)));
        if (method===frame.method) return frame.params;
      } else {
        const event=JSON.parse(message.text);
        if(event.method===method)return event.params;
      }
    }
  };
  const facts=await next("Kuvo.pages");
  assert.equal(tabs.page(facts,targetId)?.title,"Revealed");
  socket.send(JSON.stringify({id:1,method:"Kuvo.view",params:{targetId,width:480,height:320,session}})+"\n");
  assert.equal((await next("Kuvo.frame")).targetId,targetId);
  await b.agents.holdTurn(session);
  assert.match(said(await tools.call("browser_snapshot")),/One-time detail/);
  assert.equal(requests.filter(path=>path==="/once").length,1);
  await b.agents.finishTurn(session);
});

for(const kind of ["question","proposal"]) test(
  "a waiting "+kind+" keeps the bot's pages past the unused tab limit and dismissal releases them",tabCases,async t=>{
  const {asksWhich}=await import("./acp.mjs");
  const {sessionAsks,answerSessionAsk}=await import("./claude.mjs");
  const {tabs,box,record,first,second}=await twoBotTabs(t,{KUVO_BROWSER_TAB_IDLE:"2"});
  const proposal={name:"bot_propose",arguments:{name:"Scout",job:"Check the receipts."}};
  const beforeEnd = kind==="question" ? [asksWhich("receipt","Did you copy it?",["Yes"])] : [
    {update:{sessionUpdate:"tool_call",toolCallId:"suggest",kind:"other",title:"mcp__kuvo__call_tool",status:"in_progress",rawInput:proposal}},
    {mcp:{name:"call_tool",arguments:proposal}},
    {update:{sessionUpdate:"tool_call_update",toolCallId:"suggest",status:"completed",rawOutput:"Done."}}
  ];
  await box.agents.holdTurn("ses_second",null,{...wake,beforeEnd});
  for(const suffix of ["/receipt","/instructions"]) said(await second.call("browser_new_tab",{url:site+suffix}));
  await box.agents.finishTurn("ses_second");
  const [ask]=await sessionAsks(record,"ses_second");
  assert.equal(ask?.kind,kind==="question"?"question":"other",JSON.stringify(box.agents.heard().filter(line=>line.mcp)));

  // The other bot's result expires later, proving the tidy passed both waiting pages.
  await box.agents.holdTurn("ses_first");
  const opened=performance.now();
  said(await first.call("browser_new_tab",{url:site+"/unused"}));
  const result=(await tabs.ask("Kuvo.pages")).active;
  await tabs.told(f=>tabs.page(f,result)?.url===site+"/unused");
  await box.agents.finishTurn("ses_first");
  const waiting=f=>f.pages.filter(p=>p.session==="ses_second").map(p=>p.url);
  const expired=await tabs.told(f=>!tabs.page(f,result));
  assert.deepEqual(waiting(expired),[site+"/receipt",site+"/instructions"]);
  assert.ok(performance.now()-opened>=2000,"The result closed before its unused tab limit");
  await answerSessionAsk(record,"ses_second",ask.id,{dismiss:true});
  await tabs.told(f=>waiting(f).length===0);
});

async function twoBotTabs(t,env={}) {
  const {computer} = await bench(t);
  const {tabsBrowser} = await import("./stand-ins/browser-tabs-stand-in.mjs");
  const box = await computer("Two bots",undefined,()=>env);
  const chrome=tabsBrowser(box.home);
  for (const name of ["first","second"]) seedBrowserBot(box,name);
  write(path.join(box.home,"bin","bot-words.json"),readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  const record = await box.start().ready();
  await box.connect(record)("GET","kuvo/info");
  const tabs = await watchTabs(record);
  const first = await browserMcp(box,"ses_first");
  const second = await browserMcp(box,"ses_second");
  t.after(async () => {
    await first.close();
    await second.close();
    await tabs.close();
  });
  const order = "842391065";
  said(await first.call("browser_new_tab",{url:site+"/orders?id="+order}));
  const task = (await tabs.ask("Kuvo.pages")).active;
  const {targetId} = await tabs.ask("Kuvo.newPanelTab",{panel:"",tab:"mine"});
  await tabs.ask("Kuvo.view",{targetId,width:480,height:320});
  const before = await tabs.ask("Kuvo.pages");
  assert.equal(before.active,targetId);
  assert.equal(tabs.page(before,task).session,"ses_first");
  assert.equal(new URL(tabs.page(before,task).url).searchParams.get("id"),order);
  const tab = before.pages.findIndex(p=>p.targetId===task)+1;
  return {tabs,box,record,first,second,task,targetId,tab,order,chrome};
}

test("a late popup inherits the task without taking the page left for the person",tabCases,async t=>{
  const {readJSON,until}=await import("./adapter.mjs");
  const {tabs,box,chrome,second,targetId}=await twoBotTabs(t);
  await box.agents.holdTurn("ses_second");
  said(await second.call("browser_new_tab",{url:site+"/result"}));
  const opener=(await tabs.ask("Kuvo.pages")).active;
  await tabs.ask("Kuvo.view",{targetId,width:480,height:320,session:"ses_first"});
  const popup=await chrome.step("open",{url:"",opener});
  await tabs.told(f=>tabs.page(f,popup)?.session==="ses_second");
  await tabs.ask("Kuvo.go",{targetId:popup,input:site+"/popup"});
  await tabs.told(f=>tabs.page(f,popup)?.url===site+"/popup");
  // Both have the same time of last use. Check the tie independently of map order.
  const saved=await until(()=>{
    const pages=readJSON(path.join(box.home,"run","pages.json")).filter(p=>p.session==="ses_second");
    return pages.length===2&&pages;
  },"Both task pages were not saved");
  assert.deepEqual(saved.filter(p=>p.current).map(p=>p.url),[site+"/result"]);
  await box.agents.finishTurn("ses_second");
  const after=await tabs.told(f=>!tabs.page(f,popup));
  assert.equal(tabs.page(after,opener)?.url,site+"/result");
});

test("turn cleanup leaves the last open page until another request replaces it",tabCases,async t=>{
  const {tabs,box,second}=await twoBotTabs(t);
  const session="ses_second";
  await box.agents.holdTurn(session);
  said(await second.call("browser_new_tab",{url:site+"/scratch"}));
  const scratch=(await tabs.ask("Kuvo.pages")).active;
  said(await second.call("browser_new_tab",{url:site+"/result"}));
  const result=(await tabs.ask("Kuvo.pages")).active;
  said(await second.call("browser_new_tab",{url:site+"/temporary"}));
  const open=await tabs.ask("Kuvo.pages");
  const tab=open.pages.findIndex(p=>p.targetId===open.active)+1;
  said(await second.call("browser_tabs",{action:"close",tab}));
  await tabs.told(f=>tabs.page(f,result)?.url===site+"/result"&&!tabs.page(f,open.active));
  await box.agents.finishTurn(session);
  await tabs.told(f=>!tabs.page(f,scratch));

  await box.agents.holdTurn(session,null,wake);
  said(await second.call("browser_new_tab",{url:site+"/check"}));
  const check=(await tabs.ask("Kuvo.pages")).active;
  await tabs.told(f=>tabs.page(f,check)?.url===site+"/check");
  await box.agents.finishTurn(session);
  await tabs.told(f=>!tabs.page(f,check));
  assert.equal(tabs.page(await tabs.ask("Kuvo.pages"),result)?.url,site+"/result");

  await box.agents.holdTurn(session);
  said(await second.call("browser_new_tab",{url:site+"/new"}));
  const next=(await tabs.ask("Kuvo.pages")).active;
  await tabs.told(f=>tabs.page(f,next)?.url===site+"/new");
  await box.agents.finishTurn(session);
  const after=await tabs.told(f=>!tabs.page(f,result));
  assert.equal(tabs.page(after,next)?.url,site+"/new");
});

test("turn cleanup closes a wake-up’s leftovers and keeps a task tab that is still on screen",tabCases,async t=>{
  const {tabs,box,second}=await twoBotTabs(t);
  await box.agents.holdTurn("ses_second",null,wake);
  said(await second.call("browser_new_tab",{url:site+"/watched"}));
  const targetId=(await tabs.ask("Kuvo.pages")).active;
  await tabs.ask("Kuvo.view",{targetId,width:480,height:320,session:"ses_second"});
  said(await second.call("browser_new_tab",{url:site+"/background"}));
  const background=(await tabs.ask("Kuvo.pages")).active;
  await tabs.told(f=>tabs.page(f,background)?.url===site+"/background");
  await box.agents.finishTurn("ses_second");
  await tabs.told(f=>!tabs.page(f,background));
  const after=await tabs.ask("Kuvo.pages");
  assert.equal(tabs.page(after,targetId)?.url,site+"/watched");
});

test("listing tabs keeps another bot's order ID private", tabCases, async t => {
  const {second,order} = await twoBotTabs(t);
  const listed = said(await second.call("browser_tabs",{action:"list"}));
  assert.equal(listed.includes(order),false);
});

test("a bot cannot assign itself another task tab by claiming user direction", tabCases, async t => {
  const {tabs,second,task,targetId,tab} = await twoBotTabs(t);
  for (const userRequested of [false,true]) {
    await second.call("browser_tabs",{action:"switch",tab,userRequested});
    const after = await tabs.ask("Kuvo.pages");
    assert.equal(tabs.page(after,task).session,"ses_first",JSON.stringify({userRequested}));
    assert.equal(after.active,targetId);
  }
});

for (const upgrade of [false,true]) for (const method of ["GET","POST"]) test(
  `a ${method} form submitted into a new tab is not replayed on ${upgrade ? "upgrade" : "restart"}`,
  {timeout:60000,skip:!chromeBuild || (upgrade && (!process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN || process.platform==="win32"))}, async t => {
  const {computer} = await bench(t);
  const fs = await import("node:fs");
  const http = await import("node:http");
  const {once} = await import("node:events");
  const {until,boxBinary} = await import("./adapter.mjs");
  const orders = [];
  let upgradeConnections = 0;
  const destination = method === "GET" ? "/order?item=42" : "/order";
  const server = http.createServer((req,res)=>{
    res.writeHead(200,{"content-type":"text/html","cache-control":"no-store"});
    if (req.url.split("?")[0] === "/order") orders.push(req.method);
    res.end(req.url === "/"
      ? `<title>Shop</title><form method="${method}" target="_blank" action="/order"><input type="hidden" name="item" value="42"><button style="position:fixed;inset:0">Submit</button></form>`
      : '<title>Receipt</title>');
  });
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  t.after(()=>{server.closeAllConnections();server.close();});
  const url = "http://127.0.0.1:"+server.address().port;
  const box = await computer("Shop",undefined,()=>({KUVO_BROWSER_IDLE:"1"}));
  fs.mkdirSync(path.join(box.home,"browser"),{recursive:true});
  fs.symlinkSync(fs.realpathSync(chromeBuild),path.join(box.home,"browser","current"),"junction");
  const resident = box.start(upgrade ? boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN) : undefined);
  let record = await resident.ready();
  await box.connect(record)("GET","kuvo/info");
  let tabs = await watchTabs(record);
  try {
    const {targetId} = await tabs.ask("Kuvo.newPanelTab",{panel:"",tab:"shop"});
    await tabs.ask("Kuvo.view",{targetId,width:480,height:320});
    await tabs.ask("Kuvo.go",{targetId,input:url+"/"});
    await tabs.told(f=>f.pages.some(p=>p.targetId===targetId&&p.url===url+"/"&&!p.loading));
    for (const type of ["mousePressed","mouseReleased"]) {
      await tabs.ask("Kuvo.input",{targetId,kind:"mouse",type,x:200,y:150,button:"left",clickCount:1});
    }
    // Earlier releases can show the address as the tab title even after load.
    const result = await tabs.told(f=>f.pages.some(p=>p.url===url+destination&&!p.loading&&(upgrade||p.title==="Receipt")));
    assert.equal(result.pages.filter(p=>p.url===url+destination&&p.targetId!==targetId).length,1);
    assert.equal(tabs.page(result,targetId).url,url+"/");
    assert.deepEqual(orders,[method]);
    await tabs.close();
    await until(()=>!fs.existsSync(path.join(box.home,"run","browser.pid")),"Browser did not stop",20000);
    const saved = JSON.parse(fs.readFileSync(path.join(box.home,"run","pages.json"),"utf8"));
    const verifiedShop = saved.some(page => page.verifiedAddress === true && page.url === url+"/");
    assert.equal(saved.some(page => page.verifiedAddress === true && new URL(page.url).pathname === "/order"),false);
    if (upgrade) {
      // Let the released program write its actual tab records, then start the candidate.
      await resident.stop();
      assert.deepEqual(orders,[method]);
      // Before verified addresses, even connecting to this site would be a replay risk.
      // Newer releases can restore the shop, never its submission.
      if (!verifiedShop) {
        server.closeAllConnections();
        server.removeAllListeners("connection");
        server.on("connection", socket => { upgradeConnections++; socket.destroy(); });
      }
      record = await box.start().ready();
      await box.connect(record)("GET","kuvo/info");
    } else {
      assert.equal(saved.some(page => new URL(page.url ?? page).pathname === "/order"), false);
    }
    tabs = await watchTabs(record);
    if (upgrade && !verifiedShop) await tabs.told(f=>f.pages.length>0);
    else await tabs.told(f=>f.pages.some(p=>p.panelTab==="shop"&&p.url===url+"/"&&!p.loading));
    await tabs.close();
    await until(()=>!fs.existsSync(path.join(box.home,"run","browser.pid")),"Browser did not stop",20000);
    assert.deepEqual(orders,[method]);
    assert.equal(upgradeConnections,0);
  } finally { await tabs.close(); }
});

test("a shared personal tab is scoped to the viewing connection and conversation", tabCases, async t => {
  const {tabs,second,task,targetId,tab,order} = await twoBotTabs(t);
  const url = site+"/personal?id=43127";
  await tabs.ask("Kuvo.go",{targetId,input:url});
  await tabs.told(f=>tabs.page(f,targetId)?.url===url);
  const view = (id,session) => tabs.ask("Kuvo.view",{targetId:id,width:480,height:320,session});
  const listed = async () => said(await second.call("browser_tabs",{action:"list"}));
  await view(targetId,"ses_first");
  assert.equal((await listed()).includes(url),false);
  await view(targetId,"ses_second");
  assert.ok((await listed()).includes(url));
  await second.call("browser_snapshot");
  const borrowed=await tabs.ask("Kuvo.pages");
  assert.equal(borrowed.active,targetId);
  assert.equal(tabs.page(borrowed,targetId).session,null);
  await view(null,"ses_second");
  assert.equal((await listed()).includes(url),false);
  await view(task,"ses_second");
  assert.equal((await listed()).includes(order),false);
  await second.call("browser_tabs",{action:"switch",tab});
  const after=await tabs.ask("Kuvo.pages");
  assert.equal(tabs.page(after,task).session,"ses_first");
  await second.call("browser_snapshot");
  const own=await tabs.ask("Kuvo.pages");
  assert.notEqual(own.active,task);
  assert.notEqual(own.active,targetId);
  assert.equal(tabs.page(own,own.active).session,"ses_second");
});

test("two viewers send input only to their own page and stopping revokes input",tabCases,async t=>{
  const {record,chrome}=await tabsBench(t);
  const first=await watchTabs(record), second=await watchTabs(record);
  try {
    const {targetId:a}=await first.ask("Kuvo.newPanelTab",{panel:"",tab:"a"});
    const {targetId:b}=await second.ask("Kuvo.newPanelTab",{panel:"",tab:"b"});
    const show=(tabs,targetId)=>tabs.ask("Kuvo.view",{targetId,width:480,height:320});
    await show(first,a);
    await show(second,b);
    const input=(targetId,text)=>({targetId,kind:"text",text});
    await first.ask("Kuvo.input",input(a,"a"));
    await second.ask("Kuvo.input",input(b,"b"));
    await show(first,null);
    first.view.send({id:91,method:"Kuvo.input",params:input(a,"x")});
    assert.ok((await first.view.until(m=>m.id===91)).error);
    assert.equal(await chrome.step("text",{id:a}),"a");
    assert.equal(await chrome.step("text",{id:b}),"b");
  } finally {await second.close();await first.close();}
});

// A file under the GUID that isn't Chrome's (the person's own in downloads, or a link) is never
// taken for the download.
for (const kind of ["existing-guid","symlink"]) test("reservation probe "+kind,tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t);
  const fs=await import("node:fs");
  const tabs=await watchTabs(record);
  const file=name=>path.join(box.home,"browser","downloads",name),staging=path.join(box.home,"browser","in-progress"),raw=name=>path.join(staging,name);
  const tell=(method,params)=>chrome.step("tell",{method,params});
  try {
    const {targetId:id}=await tabs.ask("Kuvo.newPanelTab",{panel:"",tab:"downloads"});
    const guid="12345678-1234-4123-8123-123456789006", name="probe.txt", partial=raw(guid+".crdownload");
    const progress=async(loading,receivedBytes)=>{
      await tell("Browser.downloadProgress",{guid,state:"inProgress",receivedBytes});
      await chrome.step("tell",{id,method:loading?"Page.frameStartedLoading":"Page.frameStoppedLoading",params:{frameId:id}});
      await tabs.told(f=>tabs.page(f,id)?.loading===loading);
    };
    const candidate=kind==="existing-guid"?file(guid):raw("candidate");
    fs.writeFileSync(candidate,"mine");
    await tell("Browser.downloadWillBegin",{guid,suggestedFilename:name});
    fs.writeFileSync(partial,"");
    await progress(true,0);
    if(kind==="existing-guid") fs.unlinkSync(partial);
    else {fs.unlinkSync(partial);fs.symlinkSync(candidate,partial);}
    await progress(false,4);
    if(kind!=="existing-guid")fs.renameSync(partial,raw(guid));
    await tell("Browser.downloadProgress",{guid,state:"completed",receivedBytes:4,totalBytes:4});
    await tabs.view.until(m=>["Kuvo.downloaded","Kuvo.downloadFailed"].includes(m.method));
    const ledger=path.join(box.home,"browser","completed-downloads-v1.json");
    assert.deepEqual({
      guid:fs.existsSync(kind==="existing-guid"?file(guid):raw(guid)),
      named:fs.existsSync(file(name)),
      receipts:fs.existsSync(ledger)?JSON.parse(fs.readFileSync(ledger)).length:0,
    },{guid:true,named:false,receipts:0},kind);
  } finally {await tabs.close();}
});

test("an unrelated file already under a downloads GUID name is left alone while Chrome's file is named",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t);
  const fs=await import("node:fs");
  const tabs=await watchTabs(record);
  const file=name=>path.join(box.home,"browser","downloads",name),staging=path.join(box.home,"browser","in-progress");
  const tell=(method,params)=>chrome.step("tell",{method,params});
  try {
    await tabs.ask("Kuvo.newPanelTab",{panel:"",tab:"downloads"});
    const guid="12345678-1234-4123-8123-123456789007", name="occupied.txt";
    fs.writeFileSync(file(guid),"mine");
    await tell("Browser.downloadWillBegin",{guid,suggestedFilename:name});
    fs.writeFileSync(path.join(staging,guid),"from Chrome");
    // A completed event with no inProgress before it is still handled.
    await tell("Browser.downloadProgress",{guid,state:"completed",receivedBytes:11,totalBytes:11});
    const event=await tabs.view.until(m=>["Kuvo.downloaded","Kuvo.downloadFailed"].includes(m.method));
    assert.equal(event.method,"Kuvo.downloaded",JSON.stringify(event));
    assert.equal(fs.readFileSync(file(name),"utf8"),"from Chrome");
    assert.equal(fs.readFileSync(file(guid),"utf8"),"mine");
    const ledger=path.join(box.home,"browser","completed-downloads-v1.json");
    assert.equal(JSON.parse(fs.readFileSync(ledger)).length,1);
  } finally {await tabs.close();}
});

test("a small download finished before its first progress event is still named and verified",tabCases,async t=>{
  const {box,record,chrome}=await tabsBench(t);
  const fs=await import("node:fs");
  const tabs=await watchTabs(record);
  const file=name=>path.join(box.home,"browser","downloads",name),staging=path.join(box.home,"browser","in-progress");
  const tell=(method,params)=>chrome.step("tell",{method,params});
  try {
    await tabs.ask("Kuvo.newPanelTab",{panel:"",tab:"downloads"});
    const guid="12345678-1234-4123-8123-123456789008", name="quick.txt";
    await tell("Browser.downloadWillBegin",{guid,suggestedFilename:name});
    fs.writeFileSync(path.join(staging,guid),"quick");
    await tell("Browser.downloadProgress",{guid,state:"inProgress",receivedBytes:5});
    await tell("Browser.downloadProgress",{guid,state:"completed",receivedBytes:5,totalBytes:5});
    const event=await tabs.view.until(m=>["Kuvo.downloaded","Kuvo.downloadFailed"].includes(m.method));
    assert.equal(event.method,"Kuvo.downloaded",JSON.stringify(event));
    assert.equal(fs.readFileSync(file(name),"utf8"),"quick");
    assert.ok(!fs.existsSync(path.join(staging,guid)));
    const ledger=path.join(box.home,"browser","completed-downloads-v1.json");
    assert.equal(JSON.parse(fs.readFileSync(ledger)).length,1);
  } finally {await tabs.close();}
});


async function confirmModes(box) {
  const { write } = await import("./adapter.mjs");
  write(path.join(box.home,"box/approval.json"), '{"fullAccess":true,"last":"askFirst","since":10}');
}

for (const approval of ["fullAccess", "askFirst"]) test(`Kuvo tools respect resource permissions in ${approval}`, {timeout:90000}, async t => {
  const { tabsBrowser } = await import("./stand-ins/browser-tabs-stand-in.mjs");
  const { write, until } = await import("./adapter.mjs");
  const { sessionAsks, answerSessionAsk } = await import("./claude.mjs");
  const { pathToFileURL } = await import("node:url");
  const { computer } = await bench(t);
  const box = await computer("Tools");
  const session = "ses_browser", directory = path.join(box.home, "work");
  const file = path.join(directory, "private.txt"), pdf = path.join(directory, "private.pdf");
  const skill = path.join(directory,"my-skill");
  const outside = path.join(box.home,"outside");
  write(file, "private");
  write(path.join(skill,"SKILL.md"),"---\nname: my-skill\ndescription: A skill\n---\nHello");
  write(path.join(skill,"private.txt"),"file");
  write(path.join(outside,"ordinary.txt"),"file");
  await confirmModes(box);
  box.agents.seed(session, { directory, metadata: { kuvo: { approval, applied: approval } },
    permissions: approval === "askFirst" ? [{action:"shell", resource:"*", effect:"ask"}] : [] });
  if (process.platform !== "win32") tabsBrowser(box.home);
  const record = await box.start().ready(), ask = box.connect(record);
  await ask("GET","kuvo/info");
  const mcp = await browserMcp(box);
  t.after(() => mcp.close());
  const fixture = {title:"Attachment", files:[file]};
  await box.agents.holdTurn(session,{name:"queue_add",args:fixture});
  const added = await ask("POST","kuvo/work-queue/tools",{session,name:"queue_add",arguments:fixture});
  assert.equal(added.json.isError,false,added.text);
  await box.agents.finishTurn(session);
  saveSettings(box.home, {permissions: [
    ["read","private.txt"], ["edit","private.pdf"], ["webfetch","tabs.test"], ["shell","echo blocked*"],
    ["external_directory", outside],
  ].map(([action,resource]) => ({action,resource,effect:"deny"}))});
  const denied = /Settings › Permissions/;
  for (const [name,args] of [
    ["show_file",{path:file}], ["show_in_panel",{path:file}], ["mark_final",{path:file}],
    ["watch_for_change",{every:"5m",check:"echo blocked",note:"Tell me"}],
    ["make_project",{name:"private",clone:"https://tabs.test/repo.git"}],
    ["make_project",{name:"other",folder:path.join(outside,"project")}],
    ["start_session",{task:"Look here",folder:outside}],
    ["skill_add",{from:outside}], ["skill_add",{from:skill}],
    ["service_add",{from:"echo blocked command"}],
    ["service_add",{from:"https://tabs.test/mcp"}],
  ]) await t.test(name, async () => {
    const reply = await ask("POST","kuvo/agent-tools",{session,name,arguments:args});
    assert.match(reply.json.text,denied);
    assert.equal(reply.json.isError,true);
  });
  for (const [name,args] of [
    ["browser_navigate",{url:"https://www.tabs.test/page"}], ["browser_new_tab",{url:pathToFileURL(file).href}],
    ["browser_navigate",{url:pathToFileURL(path.join(outside,"ordinary.txt")).href}],
    ["browser_upload",{index:1,files:[file]}], ["browser_save_pdf",{path:pdf}],
  ]) await t.test(name, {skip:process.platform==="win32"}, async () => {
    const result = await mcp.call(name,args);
    assert.match(result.content[0].text,denied);
    assert.equal(result.isError,true);
  });
  for (const [name,args] of [
    ["queue_add",{title:"A file", files:[file]}],
    ["queue_update",{item:1, files:[file]}],
    ["queue_show",{item:1, file:"private.txt"}],
  ]) await t.test(name, async () => {
    await box.agents.holdTurn(session,{name,args});
    const native = await browserMcp(box, session, session);
    try {
      // A Never on the attachment must settle the call before any card
      // for the queue change. Distinguish an unexpected card from a hang.
      const before = new Set((await sessionAsks(record,session)).map(card => card.id));
      let settled = false;
      const pending = native.call(name,args).finally(() => { settled = true; });
      pending.catch(() => {});
      const first = await until(async () => settled || (await sessionAsks(record,session)).find(card => !before.has(card.id)), "Queue did not answer");
      if (first !== true) await answerSessionAsk(record,session,first.id,{answer:"reject"});
      const answer = await pending;
      assert.equal(first,true,"Asked about a prohibited attachment");
      assert.match(answer.content[0].text,denied);
      assert.equal(answer.isError,true);
    } finally { await native.close(); }
  });
});

for (const approval of ["fullAccess", "askFirst"]) test(`Browser permissions follow a redirect and a download in ${approval}`, tabCases, async t => {
  const { box, chrome, record } = await tabsBench(t, "15", undefined, {
    metadata:{kuvo:{approval, applied:approval}},
    permissions:approval==="askFirst"?[{action:"shell",resource:"*",effect:"ask"}]:[],
  });
  const { until, write } = await import("./adapter.mjs");
  const { sessionAsks, answerSessionAsk } = await import("./claude.mjs");
  const session = "ses_browser";
  const rules = [
    {action:"webfetch",resource:"members.test",effect:"ask"},
    {action:"webfetch",resource:"blocked.test",effect:"deny"},
  ];
  saveSettings(box.home, {permissions:rules.slice(0,1)});
  const mcp = await browserMcp(box);
  const tabs = await watchTabs(record);
  const name = "browser_navigate", args = {url:"https://members.test/open"};
  try {
    await box.agents.holdTurn(session,{name,args});
    const pending = mcp.call(name,args);
    pending.catch(()=>{});
    const card = await until(async () => (await sessionAsks(record, session))[0], "No website approval", 10000);
    await answerSessionAsk(record,session,card.id,{answer:"always"});
    said(await pending);
    assert.deepEqual(card.resources,[args.url]);
    said(await mcp.call(name,args));
    assert.deepEqual(await sessionAsks(record,session),[]);
    saveSettings(box.home,{permissions:rules});
    const [{targetId:id}] = await chrome.step("tabs");
    await chrome.step("click",{id,click:"hold"});
    const click = mcp.call("browser_click",{index:1});
    await until(()=>chrome.step("clicking",{id}),"Click didn't start");
    try {
      // A redirect covered by the same website Ask belongs to this step.
      await chrome.step("tell",{id,method:"Fetch.requestPaused",params:{
        frameId:id,requestId:"same-site",resourceType:"Document",request:{url:"https://members.test/next"}
      }});
      const allowed = await until(async () => (await chrome.step("fetch")).find(r=>r.requestId==="same-site"), "The website was asked about twice");
      assert.equal(allowed.blocked,false);
      for (const frameId of [id,"nested"]) {
        const requestId = "request-"+frameId;
        await chrome.step("tell",{id,method:"Fetch.requestPaused",params:{frameId,requestId,resourceType:"Document",request:{url:"https://blocked.test/next"}}});
        const outcome = await until(async () => (await chrome.step("fetch")).find(r=>r.requestId===requestId), "Request didn't settle");
        assert.equal(outcome.blocked,frameId===id);
      }
    } finally { await chrome.step("releaseClick",{id}); await click; }
    assert.equal((await click).isError,true);
    const guid="12345678-1234-4123-8123-123456789001";
    const tell = (method,params) => chrome.step("tell",{method,params});
    await tell("Browser.downloadWillBegin",{guid,frameId:id,suggestedFilename:"report.txt"});
    saveSettings(box.home,{permissions:[...rules,{action:"edit",resource:"report.txt",effect:"deny"}]});
    const staged = path.join(box.home,"browser","in-progress",guid);
    write(staged+".crdownload","data");
    await tell("Browser.downloadProgress",{guid,state:"canceled",receivedBytes:4});
    await tabs.view.until(m=>m.method==="Kuvo.downloadFailed");
    const { renameSync } = await import("node:fs");
    renameSync(staged+".crdownload",staged);
    await tell("Browser.downloadProgress",{guid,state:"completed",receivedBytes:4,totalBytes:4});
    const result = await tabs.view.until(m=>["Kuvo.downloaded","Kuvo.downloadFailed"].includes(m.method));
    assert.equal(result.method,"Kuvo.downloadFailed");
    for (const name of ["report.txt", guid]) assert.ok(!existsSync(path.join(box.home,"browser","downloads",name)));
    assert.ok(!existsSync(staged));
  } finally { await tabs.close(); await mcp.close(); }
});

for (const approval of ["fullAccess", "askFirst"]) test(`A watch asks once for its check in ${approval}`, async t => {
  const { until } = await import("./adapter.mjs");
  const { sessionAsks, answerSessionAsk } = await import("./claude.mjs");
  const { wakesOf, setWakes } = await import("./wakes.mjs");
  const { computer } = await bench(t);
  const box = await computer("Watch");
  const session = "ses_watch";
  await confirmModes(box);
  box.agents.seed(session, {directory:box.home, metadata:{kuvo:{approval, applied:approval}},
    permissions:approval==="askFirst"?[{action:"shell",resource:"*",effect:"ask"}]:[]});
  const first = box.start();
  const record = await first.ready(), ask = box.connect(record);
  await ask("GET","kuvo/info");
  saveSettings(box.home,{permissions:[{action:"shell",resource:"echo watched*",effect:"ask"}]});
  const name = "watch_for_change", args = {every:"5m",check:"echo watched",note:"Tell me"};
  await box.agents.holdTurn(session,{name,args});
  const pending = ask("POST","kuvo/agent-tools",{session,name,arguments:args});
  const card = await until(async () => (await sessionAsks(record,session))[0], "No watch approval", 10000);
  assert.deepEqual(card.resources,[args.check]);
  assert.equal(wakesOf(box.home,session).watches.length,0);
  await answerSessionAsk(record,session,card.id,{answer:"once"});
  const result = await pending;
  assert.equal(result.json.isError,false,result.text);
  assert.deepEqual(await sessionAsks(record,session),[]);
  await box.agents.finishTurn(session);
  await first.stop();
  // A due wake starts a watch round on startup without waiting a minute.
  const due = Math.floor(Date.now()/1000)-5;
  setWakes(box.home,session,{wakes:{[due+"-Begin1"]:"Start a round"}});
  const next = await box.start().ready();
  const reading = () => wakesOf(box.home,session).watches[0]?.reading;
  await until(() => reading()?.last, "The approved command did not run after restart", 20000);
  assert.deepEqual(await sessionAsks(next,session),[]);
});

test("A subagent's watch is asked about in the conversation it works for, also with Full Access", async t => {
  const { until } = await import("./adapter.mjs");
  const { sessionAsks, answerSessionAsk } = await import("./claude.mjs");
  const { wakesOf } = await import("./wakes.mjs");
  const { computer } = await bench(t);
  const box = await computer("Watch");
  const session = "ses_watch", child = "ses_watchChild";
  await confirmModes(box);
  // (Its role asks before commands, which Full Access where it was started doesn't undo.)
  saveSettings(box.home,{agents:{careful:{description:"Looks things up",mode:"subagent",permissions:[{action:"shell",resource:"*",effect:"ask"}]}}});
  box.agents.seed(session, {directory:box.home, metadata:{kuvo:{approval:"fullAccess", applied:"fullAccess"}}});
  box.agents.seed(child, {directory:box.home, parent:session, agent:"careful"});
  const record = await box.start().ready(), ask = box.connect(record);
  await ask("GET","kuvo/info");
  const name = "watch_for_change", args = {every:"5m",check:"echo watched",note:"Tell me"};
  await box.agents.holdTurn(session,{name,args});
  for (const [answer, watches] of [["reject", 0], ["once", 1]]) {
    const pending = ask("POST","kuvo/agent-tools",{session:child,name,arguments:args});
    const card = await until(async () => (await sessionAsks(record,session))[0], "No watch approval", 10000);
    assert.deepEqual(card.resources,[args.check]);
    assert.equal(wakesOf(box.home,session).watches.length,0);
    await answerSessionAsk(record,session,card.id,{answer});
    const result = await pending;
    assert.equal(result.json.isError,answer === "reject",result.text);
    assert.equal(wakesOf(box.home,session).watches.length,watches);
  }
  assert.equal(wakesOf(box.home,child).watches.length,0);
  await box.agents.finishTurn(session);
});

for (const approval of ["fullAccess", "askFirst"]) test(`Restoring an agent tab respects current permissions in ${approval}`, tabCases, async t => {
  const {box,record,chrome} = await tabsBench(t,"15", undefined, {metadata:{kuvo:{approval,applied:approval}}});
  const {write} = await import("./adapter.mjs");
  const session = "ses_browser";
  write(path.join(box.home,"run","pages.json"),JSON.stringify([
    {session,url:"https://blocked.test/task",verifiedAddress:true},
    {session,url:"https://members.test/task",verifiedAddress:true},
    {panel:"",panelTab:"mine",url:"https://blocked.test/personal",verifiedAddress:true,active:true}
  ]));
  saveSettings(box.home,{permissions:[
    {action:"webfetch",resource:"blocked.test",effect:"deny"},
    {action:"webfetch",resource:"members.test",effect:"ask"},
  ]});
  const tabs = await watchTabs(record);
  try {
    await tabs.told(f => f.pages.some(p => p.url === "https://blocked.test/personal" && !p.loading));
    assert.equal((await chrome.step("calls"))["Page.navigate"],1);
  } finally { await tabs.close(); }
});
