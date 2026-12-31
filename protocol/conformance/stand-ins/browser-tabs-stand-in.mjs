// A Chrome with several tabs that a test steers: it speaks the DevTools pipe as Chrome does, says
// what Chrome says as tabs open, load and close, and says nothing when a page changes its title.
// It loads nothing: each address has a title of its own. The test steers it over loopback.
import fs from "node:fs";
import path from "node:path";
import { until, write } from "../adapter.mjs";

export const tabsChromeVersion = "158.0.8127.91";

function tabsChrome(failures) {
  return `#!${process.execPath}
const fs=require("node:fs"),http=require("node:http");
if(process.argv.includes("--version")){console.log("Google Chrome for Testing ${tabsChromeVersion}");process.exit(0);}
const failures=${JSON.stringify(failures)};
if (failures.length) {
  const past = fs.existsSync("attempts") ? fs.readFileSync("attempts", "utf8").trim().split("\\n") : [];
  fs.appendFileSync("attempts", process.argv.includes("--no-sandbox") ? "off\\n" : "on\\n");
  if (past.length < failures.length) {
    console.error(failures[past.length]);
    process.exit(1);
  }
}
const tabs=new Map(),calls={},fetchOutcomes=[],log=[],childSessions=new Set();
let next=0,nextContext=0;
const say=message=>fs.writeSync(4,JSON.stringify(message)+"\\0");
const tell=(method,params,tab)=>say({method,params,...(tab?{sessionId:"session-"+tab.id}:{})});
const info=(tab,title=tab.title)=>({targetId:tab.id,type:"page",url:tab.url,title,attached:true,...(tab.opener?{openerId:tab.opener}:{}),...(tab.context?{browserContextId:tab.context}:{})});
const titled=url=>url.startsWith("http")?"Page "+new URL(url).pathname:"";
function open(url,opener,context){
  const tab={id:"tab-"+(++next),url,title:titled(url),opener,context,entries:[{id:1,url}],at:0,drawn:0,click:null};
  tabs.set(tab.id,tab);
  tell("Target.targetCreated",{targetInfo:info(tab)});
  return tab;
}
function close(tab){tabs.delete(tab.id);tell("Target.targetDestroyed",{targetId:tab.id});}
// As Chrome commits a page: its target fact names the address in place of a title not read yet.
function picture(tab){if(tab.casting)tell("Page.screencastFrame",{sessionId:1,data:Buffer.from(tab.url+" "+tab.drawn).toString("base64")},tab);}
function show(tab,url){
  tell("Page.frameStartedLoading",{frameId:tab.id},tab);
  tab.url=url;tab.title=titled(url);tab.drawn++;
  tell("Target.targetInfoChanged",{targetInfo:info(tab,url.replace("http://",""))});
  tell("Page.frameNavigated",{frame:{id:tab.id,url}},tab);
  tell("Page.domContentEventFired",{},tab);
  tell("Page.loadEventFired",{},tab);
  tell("Page.frameStoppedLoading",{frameId:tab.id},tab);
}
function load(tab,url){
  tab.entries=[...tab.entries.slice(0,tab.at+1),{id:tab.entries.length+1,url}];tab.at=tab.entries.length-1;
  show(tab,url);
}
function answer({id,method,params,sessionId}){
  calls[method]=(calls[method]||0)+1;
  log.push({method,sessionId,params});
  const refuse=message=>say({id,...(sessionId?{sessionId}:{}),error:{code:-32602,message}});
  let tab=sessionId?tabs.get(sessionId.slice("session-".length)):null,after=null,result={};
  if(sessionId&&!tab&&!childSessions.has(sessionId))return refuse("Session with given id not found.");
  if(params.targetId){tab=tabs.get(params.targetId);if(!tab)return refuse("No target with given id found");}
  switch(method){
    case "Browser.getVersion":result={product:"Chrome/${tabsChromeVersion}"};break;
    case "Browser.close":after=()=>process.exit(0);break;
    case "Target.getTargets":result={targetInfos:[...tabs.values()].map(tab=>info(tab))};break;
    case "Target.getTargetInfo":result={targetInfo:info(tab)};break;
    case "Target.attachToTarget":result={sessionId:"session-"+tab.id};break;
    case "Target.createBrowserContext":result={browserContextId:"context-"+(++nextContext)};break;
    case "Target.disposeBrowserContext":after=()=>{for(const openTab of [...tabs.values()])if(openTab.context===params.browserContextId)close(openTab);};break;
    case "Target.createTarget":result={targetId:open(params.url,undefined,params.browserContextId).id};break;
    case "Target.closeTarget":result={success:true};after=()=>close(tab);break;
    case "Fetch.enable":if(tab?.refuseHold)return refuse("Interception unavailable");break;
    case "Fetch.failRequest":fetchOutcomes.push({requestId:params.requestId,blocked:true,reason:params.errorReason});break;
    case "Fetch.continueRequest":fetchOutcomes.push({requestId:params.requestId,blocked:false});break;
    case "Input.insertText":tab.text=(tab.text??"")+params.text;break;
    case "Emulation.setDeviceMetricsOverride":
      tab.metrics=params;
      if(tab.commitOnResize){
        tab.commitOnResize=false;
        tab.finishResize=()=>say({id,sessionId,result});
        load(tab,tab.url);
        return;
      }
      break;
    case "Emulation.setPageScaleFactor":tab.zoom=params.pageScaleFactor;break;
    case "Runtime.addBinding":
      if(params.executionContextName==="kuvo-history")tab.titleBinding=params.name;
      break;
    case "Page.navigate":after=()=>load(tab,params.url);break;
    case "Page.getNavigationHistory":result={currentIndex:tab.at,entries:tab.entries};break;
    case "Page.navigateToHistoryEntry":after=()=>{tab.at=tab.entries.findIndex(entry=>entry.id===params.entryId);show(tab,tab.entries[tab.at].url);};break;
    case "Page.getFrameTree":case "Page.getResourceTree":result={frameTree:{frame:{id:tab.id,loaderId:"1",url:tab.url}}};break;
    case "Page.createIsolatedWorld":result={executionContextId:1};break;
    case "Page.startScreencast":tab.casting=true;after=()=>picture(tab);break;
    case "Page.captureScreenshot":result={data:Buffer.from(tab.url+" "+tab.drawn).toString("base64")};break;
    case "Runtime.evaluate": {
      const expression=params.expression;
      let value=expression==="document.readyState"?"complete":expression.includes("kuvoHandlers")?{url:tab.url,title:tab.title,text:"[1] button"}:[];
      if(expression.includes("kuvoHandlers") && tab.metrics){
        const {width,height,deviceScaleFactor}=tab.metrics;
        value.text+=" "+width+"x"+height+" @"+deviceScaleFactor+" zoom "+tab.zoom;
      }
      if(expression.includes("element.click();")){
        if(tab.click==="hold"){
          tab.release=()=>say({id,sessionId,result:{result:{value:"ok"}}});
          return;
        }
        value="ok";
        const click=tab.click;
        if(click)after=()=>click==="close"?close(tab):open(click,tab.id);
      }
      result={result:{value}};break;
    }
  }
  say({id,...(sessionId?{sessionId}:{}),result});
  after?.();
}
open("about:blank");
let pending="";
const input=fs.createReadStream(null,{fd:3});
input.on("data",bytes=>{
  pending+=bytes.toString();
  const frames=pending.split("\\0");pending=frames.pop();
  for(const frame of frames)answer(JSON.parse(frame));
});
input.on("end",()=>process.exit(0));
const steps={
  launch:()=>({protected:!process.argv.includes("--no-sandbox"),helper:process.env.CHROME_DEVEL_SANDBOX??null}),
  calls:()=>calls,
  text:({id})=>tabs.get(id).text??"",
  tabs:()=>[...tabs.values()].map(tab=>info(tab)),
  open:({url,opener})=>open(url,opener).id,
  follow:({id,url})=>load(tabs.get(id),url),
  // Chrome can report the new address before the document, then commit while applying the zoom.
  commitOnResize:({id,url})=>{
    const tab=tabs.get(id);
    tab.url=url;tab.commitOnResize=true;
    tell("Target.targetInfoChanged",{targetInfo:info(tab)});
  },
  finishResize:({id})=>{const tab=tabs.get(id);tab.finishResize();delete tab.finishResize;},
  // Target info is already on the second site. The title can come from
  // the first navigation entry, or its document when that entry is gone.
  redirect:({id,url,title,next,replaced})=>{
    const tab=tabs.get(id);
    tab.entries.push(replaced?{id:2,url:next,title:titled(next)}:{id:2,url,title});tab.at++;
    tell("Page.frameNavigated",{frame:{id,url}},tab);
    tell("Target.targetInfoChanged",{targetInfo:{...info(tab),url,title:new URL(url).host}});
    tell("Page.domContentEventFired",{},tab);
    if(replaced&&tab.titleBinding)tell("Runtime.bindingCalled",{name:tab.titleBinding,payload:JSON.stringify([url,title])},tab);
    tell("Page.loadEventFired",{},tab);
    show(tab,next);
  },
  click:({id,click})=>{tabs.get(id).click=click;},
  clicking:({id})=>!!tabs.get(id).release,
  releaseClick:({id})=>{const tab=tabs.get(id);tab.click=null;tab.release();delete tab.release;},
  // The page names itself anew: Chrome tells no one. It may draw something new with it.
  title:({id,title,draws})=>{const tab=tabs.get(id);tab.title=title;if(draws){tab.drawn++;picture(tab);}},
  closes:({id})=>close(tabs.get(id)),
  // Gone from Chrome, with nothing said yet.
  vanishes:({id})=>{const tab=tabs.get(id);tabs.delete(id);return info(tab);},
  refuseHold:({id})=>{tabs.get(id).refuseHold=true;},
  paused:({id,requestId,url})=>tell("Fetch.requestPaused",{requestId,request:{url}},{id}),
  fetch:()=>fetchOutcomes,
  log:()=>log,
  attached:({id,session,type,targetId})=>{childSessions.add(session);tell("Target.attachedToTarget",{sessionId:session,targetInfo:{targetId:targetId??session,type,attached:false},waitingForDebugger:true},{id});},
  tell:({method,params,id})=>tell(method,params,id&&{id}),
};
const control=http.createServer((request,response)=>{
  let body="";request.on("data",part=>body+=part);
  request.on("end",()=>{const {step,...rest}=JSON.parse(body);response.end(JSON.stringify(steps[step](rest)??null));});
});
control.listen(0,"127.0.0.1",()=>{fs.writeFileSync("tabs-control.tmp",String(control.address().port));fs.renameSync("tabs-control.tmp","tabs-control");});
`;
}

/** Puts it in `home` as the box's installed Chrome, before the box starts it. Each step goes to the
 * one running now. */
export function tabsBrowser(home, failures = []) {
  const build = path.join(home, "browser", "current"), port = path.join(home, "browser", "home", "tabs-control");
  write(path.join(build, "chromium-version"), tabsChromeVersion + "\n");
  write(path.join(build, "chrome"), tabsChrome(failures));
  fs.chmodSync(path.join(build, "chrome"), 0o755);
  return {
    executable: path.join(build, "chrome"),
    async step(step, rest = {}) {
      await until(() => fs.existsSync(port), "The stand-in Chrome didn't start");
      const answer = await fetch(`http://127.0.0.1:${fs.readFileSync(port, "utf8")}`, { method: "POST", body: JSON.stringify({ step, ...rest }) });
      return answer.json();
    },
    /** It has stopped: the next step waits for the one started after it. */
    async stopped() {
      await until(() => !fs.existsSync(path.join(home, "run", "browser.pid")), "The stand-in Chrome didn't stop", 20000);
      fs.rmSync(port, { force: true });
    },
  };
}
