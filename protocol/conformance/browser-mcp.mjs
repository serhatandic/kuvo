// Kuvo's browser tools as an agent calls them.
import assert from "node:assert/strict";
import path from "node:path";
import { toolDoor } from "./tool-door.mjs";

export async function browserMcp(box, session = "ses_browser", key = "@engine") {
  const { boxBinary, launch } = await import("./adapter.mjs");
  const { createInterface } = await import("node:readline");
  const fs = await import("node:fs");
  const binary=boxBinary();
  const tools=JSON.parse(fs.readFileSync(path.join(box.home,"run","agents","relay.json"),"utf8"));
  const client=launch(binary.file,["mcp"],{...box.env,KUVO_HOME:box.home,...toolDoor(box.home,tools),KUVO_TOOL_RELAY_KEY:`Bearer ${tools.keys[key]}`,KUVO_TOOL_TIMEOUT:"960000"},box.home,"pipe");
  const lines=createInterface({input:client.child.stdout})[Symbol.asyncIterator]();let next=0;
  async function mcp(method,params={},onProgress){const id=++next;client.child.stdin.write(JSON.stringify({jsonrpc:"2.0",id,method,params})+"\n");for(;;){const line=await lines.next();assert.ok(!line.done,client.log());const answer=JSON.parse(line.value);if(answer.method==="notifications/progress"){assert.ok(onProgress,line.value);onProgress(answer.params);continue;}assert.equal(answer.id,id,line.value);assert.ok(answer.result,line.value);return answer.result;}}
  await mcp("initialize",{protocolVersion:"2025-06-18"});
  return {client,call:(name,args={},onProgress)=>mcp("tools/call",{name,arguments:args,_meta:{"ai.opencode/sessionID":session,...(onProgress?{progressToken:"browser-test"}:{})}},onProgress),close:async()=>{client.child.stdin.end();await client.exited;}};
}
export function said(result){assert.notEqual(result.isError,true,JSON.stringify(result));return result.content.filter(c=>c.type==="text").map(c=>c.text).join("\n");}
export function indexOf(snapshot,pattern){const line=snapshot.split("\n").find(line=>pattern.test(line)&&/^\[\d+\]/.test(line));assert.ok(line,`No ${pattern} in:\n${snapshot}`);return Number(/^\[(\d+)\]/.exec(line)[1]);}

/** A viewer of the browser, as an app opens one. */
export async function openView(record,app=false,query=""){
  const net=await import("node:net"),crypto=await import("node:crypto"),{once}=await import("node:events"),{until}=await import("./adapter.mjs");
  const socket=net.createConnection(record.port,"127.0.0.1");let bytes=Buffer.alloc(0),upgraded=false,problem;const messages=[];
  socket.on("data",chunk=>{
    bytes=Buffer.concat([bytes,chunk]);
    if(!upgraded){const end=bytes.indexOf("\r\n\r\n");if(end<0)return;const head=bytes.subarray(0,end).toString();if(!/^HTTP\/1\.1 101/.test(head)){problem=head;return;}bytes=bytes.subarray(end+4);upgraded=true;}
    for(;;){if(bytes.length<2)return;let length=bytes[1]&127,offset=2;if(length===126){if(bytes.length<4)return;length=bytes.readUInt16BE(2);offset=4;}else if(length===127){if(bytes.length<10)return;length=Number(bytes.readBigUInt64BE(2));offset=10;}if(bytes.length<offset+length)return;const payload=bytes.subarray(offset,offset+length),opcode=bytes[0]&15;bytes=bytes.subarray(offset+length);if(opcode===1){for(const line of payload.toString().split("\n").filter(Boolean))messages.push(JSON.parse(line));}else if(opcode===2)messages.push({binary:Buffer.from(payload)});}
  });
  socket.on("error",error=>problem=error.message);
  await once(socket,"connect");socket.write(`GET /kuvo/browser/view${query} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: ${crypto.randomBytes(16).toString("base64")}\r\nAuthorization: Basic ${Buffer.from("opencode:"+record.password).toString("base64")}\r\nX-Kuvo-Route-Version: 1\r\n${app?"X-Kuvo-From: app\r\n":""}\r\n`);
  await until(()=>{if(problem)throw new Error(problem);return upgraded;},"View socket did not open",15000);
  return {send(message){const payload=Buffer.from(JSON.stringify(message)+"\n");const mask=crypto.randomBytes(4),head=payload.length<126?Buffer.from([0x81,0x80|payload.length]):Buffer.from([0x81,0xfe,payload.length>>8,payload.length&255]);for(let i=0;i<payload.length;i++)payload[i]^=mask[i%4];socket.write(Buffer.concat([head,mask,payload]));},until:predicate=>until(()=>{if(problem)throw new Error(problem);const index=messages.findIndex(predicate);return index<0?null:messages.splice(index,1)[0];},()=> "No matching browser view message; received "+JSON.stringify(messages.filter(m=>!m.binary).slice(-12)),15000),has:predicate=>messages.some(predicate),close:async()=>{if(socket.destroyed)return;const closed=once(socket,"close");const mask=crypto.randomBytes(4);socket.write(Buffer.concat([Buffer.from([0x88,0x80]),mask]));socket.end();const timer=setTimeout(()=>socket.destroy(),1000);try{await closed;}finally{clearTimeout(timer);}}};
}
