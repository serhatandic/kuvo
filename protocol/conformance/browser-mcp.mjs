// Kuvo's browser tools as an agent calls them.
import assert from "node:assert/strict";
import path from "node:path";

export async function browserMcp(box, session = "ses_browser", key = "@engine") {
  const { boxBinary, launch } = await import("./adapter.mjs");
  const { createInterface } = await import("node:readline");
  const fs = await import("node:fs");
  const binary=boxBinary();
  const tools=JSON.parse(fs.readFileSync(path.join(box.home,"run","agents","relay.json"),"utf8"));
  const client=launch(binary.file,["mcp"],{...box.env,KUVO_HOME:box.home,KUVO_TOOL_RELAY:`http://127.0.0.1:${tools.port}/mcp`,KUVO_TOOL_RELAY_KEY:`Bearer ${tools.keys[key]}`,KUVO_TOOL_TIMEOUT:"960000"},box.home,"pipe");
  const lines=createInterface({input:client.child.stdout})[Symbol.asyncIterator]();let next=0;
  async function mcp(method,params={},onProgress){const id=++next;client.child.stdin.write(JSON.stringify({jsonrpc:"2.0",id,method,params})+"\n");for(;;){const line=await lines.next();assert.ok(!line.done,client.log());const answer=JSON.parse(line.value);if(answer.method==="notifications/progress"){assert.ok(onProgress,line.value);onProgress(answer.params);continue;}assert.equal(answer.id,id,line.value);assert.ok(answer.result,line.value);return answer.result;}}
  await mcp("initialize",{protocolVersion:"2025-06-18"});
  return {client,call:(name,args={},onProgress)=>mcp("tools/call",{name,arguments:args,_meta:{"ai.opencode/sessionID":session,...(onProgress?{progressToken:"browser-test"}:{})}},onProgress),close:async()=>{client.child.stdin.end();await client.exited;}};
}
export function said(result){assert.notEqual(result.isError,true,JSON.stringify(result));return result.content.filter(c=>c.type==="text").map(c=>c.text).join("\n");}
export function indexOf(snapshot,pattern){const line=snapshot.split("\n").find(line=>pattern.test(line)&&/^\[\d+\]/.test(line));assert.ok(line,`No ${pattern} in:\n${snapshot}`);return Number(/^\[(\d+)\]/.exec(line)[1]);}
