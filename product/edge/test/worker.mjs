import { createHash, createHmac, randomBytes } from "node:crypto"
import { runInNewContext } from "node:vm"
import { test } from "node:test"
import assert from "node:assert/strict"
import { Miniflare, convertV4MiniflareOptions, Response, WebSocketPair } from "miniflare"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { gzipSync, gunzipSync } from "node:zlib"

const pilotBytes=13_408_459
const previousMaxBytes=32*1024*1024
const maxBytes=128*1024*1024
const origin = "https://fixture.example.workers.dev"
const bookmark = "https://bookmark.example.com"
const boat = "https://fixture-8787.on.boat.dev"
const externalWakePath = "/api/cloud/machines/wake"
const externalWakeSecret = Buffer.alloc(32,5).toString("base64url")
const wokePath = "/api/cloud/machines/woke"
const key = Buffer.alloc(32, 1).toString("base64url")
const bindings = {
  OMB_CLOUD_BOOTSTRAP_SECRET:Buffer.alloc(32,4).toString("base64url"),
  OMB_CLOUD_MACHINE_ID:"fixture-home", OWNER_EMAIL:"owner@example.invalid",
  PUBLIC_ORIGIN:origin, BOAT_ORIGIN:boat, BOAT_MACHINE_ID:"bx_23456789",
  BOAT_PORT_AUTH:"synthetic-port", BOAT_API_KEY:"synthetic-boat",
  EXPORT_KEY:Buffer.alloc(32,3).toString("base64url"), OWNER_KEY:key, RUNTIME_TOKEN:Buffer.alloc(32,2).toString("base64url"),
}
const limits = () => ({
  ok:true, canStart:true, activeSandboxes:0, maxActiveSandboxes:1, nextStartDollars:0,
  planIncluded:{vmHoursRemaining:1, periodEnd:new Date(Date.now()+3600000).toISOString()},
  keepGoing:{enabled:false,mode:"wallet"}, wallet:{balanceDollars:9},subscriptionRemainingSeconds:3600,
  starts:{hour:{remaining:3},minute:{remaining:3},day:{remaining:3}},
})

function wokeRequest({
  wokeAt=Date.now(), signedAt=Math.floor(Date.now()/1000), machineId=bindings.OMB_CLOUD_MACHINE_ID,
  body=JSON.stringify({v:1,wokeAt}), nonce=randomBytes(18).toString("base64url"),
  secret=bindings.OMB_CLOUD_BOOTSTRAP_SECRET,
}={}) {
  const hash=createHash("sha256").update(body).digest("hex")
  const signature=createHmac("sha256",secret).update(["omb-power-woke-v1",machineId,signedAt,nonce,hash].join("\n")).digest("base64url")
  return {method:"POST",body,headers:{
    "content-type":"application/json","x-omb-cloud-machine":machineId,
    "x-omb-cloud-timestamp":String(signedAt),"x-omb-cloud-nonce":nonce,"x-omb-cloud-signature":"v1="+signature,
  }}
}

function externalWakeRequest({
  signedAt=Math.floor(Date.now()/1000), machineId=bindings.OMB_CLOUD_MACHINE_ID,
  body=JSON.stringify({machineId}), secret=externalWakeSecret,
}={}) {
  const tag=createHmac("sha256",secret).update(["omb-cloud-wake:v1",signedAt,machineId].join("\n")).digest("base64url")
  return {method:"POST",body,headers:{
    "content-type":"application/json; charset=utf-8",
    "x-omb-wake-timestamp":String(signedAt),"x-omb-wake-signature":"v1="+tag,
  }}
}

async function fixture(t,{metrics=false,probeAlarm=false,bookmarkOrigin,grantSecret,files=false}={}) {
  const calls = []
  const machine = {
    id:bindings.BOAT_MACHINE_ID, team:null, subdomain:"fixture", type:"default", billingMultiplier:1,
    state:"archived", snapshotAvailable:true, stoppedAt:new Date().toISOString(),
    archiveAfter:new Date(Date.now()+900000).toISOString(),
  }
  const lab = {machine, calls, bookmarkOrigin, capacity:limits(), health:{app:"openmausbot"}}
  lab.data=Buffer.alloc(131073,3)
  const nonces=new Set()
  const session={id:"test",owner:bindings.OWNER_EMAIL,scopes:["admin","client"],expiresAt:Date.now()+3600000}
  const pair="omb_pair_"+"A".repeat(43)
  lab.session="omb_session_8799_test=omb_sess_"+Buffer.alloc(32,9).toString("base64url")
  const persist = await mkdtemp(tmpdir()+"/edge-")
  const launch = (offset=0) => new Miniflare(convertV4MiniflareOptions({
    handleStructuredLogs:lab.captureLog,
    compatibilityDate:"2026-07-01", compatibilityFlags:["enable_request_signal"], bindings:{
      ...bindings,BOAT_MACHINE_ID:machine.id,
      ...(grantSecret === undefined ? {} : {CLOUD_GRANT_SECRET:grantSecret}),
      ...(lab.bookmarkOrigin === undefined ? {} : {BOOKMARK_ORIGIN:lab.bookmarkOrigin}),
    },
    r2Buckets:files ? ["FILES_BUCKET"] : [],
    modules:[
      {type:"ESModule",path:"test-clock.mjs",contents:`
        import worker, {Home as Base} from "./worker.mjs"
        import {initSync} from "./pkg/omb_edge.js"
        const fixedNow=${lab.workerNow ?? "null"}
        if (fixedNow!==null) Date.now=()=>fixedNow
        export default {...worker,fetch(req,env,ctx) {
          const header=req.headers.get("x-test-wake-header")
          if (header) {
            // Undici rejects Upgrade and the HTTP transport drops empty
            // values. Construct those requests in workerd for the route test.
            req=new Request(req.url,req)
            req.headers.set(header,header==="upgrade" ? "websocket" : "")
          }
          return worker.fetch(req,env,ctx)
        }}
        export class Home extends Base {
          wakeRequests=0
          wakeWrites=0
          externalWakeRequests=0
          constructor(ctx,env) {
            super(ctx,env)
            if (${!!lab.stallFiles}) {
              this.env={...env,FILES_BUCKET:{list:()=>new Promise(()=>{})}}
            } else if (${!!lab.filePages}) {
              this.env={...env,FILES_BUCKET:{async list({cursor,limit}) {
                const index=Number(cursor ?? 0)
                if (limit!==1000 || index>=5) throw Error("list limit exceeded")
                return {objects:Array.from({length:limit},()=>({key:"private-key",size:index+1})),
                  cursor:String(index+1),truncated:true}
              }}}
            }
            const oldWake=${JSON.stringify(lab.oldWake)}
            if (oldWake) super.write("lastHomeWake",JSON.stringify(oldWake))
            if (${!!lab.legacyPause})this.write("paused",${JSON.stringify(lab.legacyPause)})
            const oldActivation=${JSON.stringify(lab.oldActivation)}
            if (oldActivation) this.write("activation",JSON.stringify(oldActivation))
            const legacy=${JSON.stringify(lab.legacy)}
            if (legacy && !this.read("head")) {
              this.write("head",JSON.stringify(legacy))
              this.write("pin/1",JSON.stringify(legacy))
              this.storage.kv.put("archive/"+legacy.lease+"/0",new Uint8Array(legacy.bytes).fill(41))
            }
            if (${!!lab.rolledBackRegistry}) {
              const prior=JSON.parse(this.read("phone/v1"))
              delete prior.browsers
              delete prior.browser_revision
              super.write("phone/v1",JSON.stringify(prior))
            }
          }
          async fetch(req) {
            const origin=new URL(req.url).origin
            if (origin==="https://test-time.invalid") {
              this.elapsed=Number(new URL(req.url).pathname.slice(1))
              return Response.json(this.browserStreams.size)
            }
            if (origin==="https://test-abort.invalid") {
              if (req.method==="DELETE") {
                this.pollAbort.abort()
                return new Response(null,{status:204})
              }
              this.pollAbort=new AbortController()
              const link=new URL(req.url).pathname==="/bot-link"
              const headers=link ? {
                authorization:req.headers.get("x-test-link-auth"),
                origin:${JSON.stringify(origin)},
                "content-type":"application/json","x-omb-background":"1",
              } : req.headers
              return super.fetch(new Request(link ? ${JSON.stringify(origin+"/api/bot-link/sync")}
                  : ${JSON.stringify(bookmark+"/api/inbox")},{
                method:req.method,body:req.body,headers,signal:this.pollAbort.signal,
              }))
            }
            if (${probeAlarm} && origin==="https://test-alarm.invalid") {
              if (req.method==="POST") {
                // Let workerd deliver the alarm while the fixture observes completion.
                this.reportAlarm=true
                await this.storage.setAlarm(Date.now()+100)
              }
              return Response.json(await this.storage.getAlarm())
            }
            if (origin==="https://test-link.invalid") {
              if (new URL(req.url).pathname==="/oversized") {
                return super.fetch(new Request(${JSON.stringify(origin+"/api/bot-link/file")},{
                  method:"PUT",headers:{
                    authorization:req.headers.get("x-test-link-auth"),
                    origin:${JSON.stringify(origin)},
                    "content-type":"application/octet-stream","content-length":String(100*1024*1024+1),
                  },
                }))
              }
              return Response.json(JSON.parse(this.read("bot-link/v1") ?? "null"))
            }
            if (origin==="https://test-wake.invalid") {
              return Response.json({requests:this.wakeRequests,writes:this.wakeWrites})
            }
            if (origin==="https://test-external-wake.invalid") {
              return Response.json(this.externalWakeRequests)
            }
            if (new URL(req.url).pathname===${JSON.stringify(externalWakePath)}) {
              this.externalWakeRequests++
            }
            const wake=new URL(req.url).pathname===${JSON.stringify(wokePath)}
            if (wake) {
              this.wakeRequests++
              if (${!!lab.failWakeForward}) throw new Error("invalid receipt reached the controller")
            }
            const response=await super.fetch(req)
            if (wake && this.wakeRequests<=${lab.loseWakeReplies ?? 0} && response.ok) {
              return new Response(null,{status:503})
            }
            if (origin==="https://activate.invalid" && ${!!lab.loseReply} && response.ok) {
              return new Response(null,{status:503})
            }
            if (!${metrics} || origin!=="https://status.invalid")return response
            return Response.json({
              ...await response.json(),
              wasmBytes:initSync().memory.buffer.byteLength,
              dbBytes:super.storage_bytes(),
              visits:Number(this.read("visits") ?? 0),
              committed:this.read("committed"),
              budget:this.read("archiveBudget"),
            })
          }
          async alarm() {
            if (!this.reportAlarm) return super.alarm()
            this.reportAlarm=false
            let completed=false
            try {
              await super.alarm()
              completed=true
            } finally {
              await fetch("https://alarm-result.invalid/"+completed)
            }
          }
          async check_passkey(...args) {
            const valid=await super.check_passkey(...args)
            if (${!!lab.delayPasskey} && args[2]) await fetch("https://gate.invalid/")
            return valid
          }
          async arm(at) {
            if (${!!lab.noWrites})throw new Error("unexpected alarm change")
            if (${!!lab.armGate})await fetch("https://gate.invalid/")
            if (${!!lab.changeHead}) {
              const head=JSON.parse(this.read("head"))
              this.write("head",JSON.stringify({...head,generation:head.generation+1}))
            }
            return super.arm(at)
          }
          write(key,value) {
            if (${!!lab.failQuickCount} && key==="resumeAccepted") throw new Error("interrupted resume count")
            if (key==="lastHomeWake" && ++this.wakeWrites<=${lab.failWakeWrites ?? 0}) {
              throw new Error("synthetic private storage error")
            }
            if (${!!lab.noWrites} || (${!!lab.failCommit} && key==="paused" && value==="no"))throw new Error("blocked write")
            super.write(key,value)
          }
          storage_bytes(){return ${lab.usedBytes??"super.storage_bytes()"}}
          read(key){
            if (key==="archiveBudget" && ${!!lab.exhausted})return JSON.stringify([Math.floor(this.now()/86400000),16384])
            if (key==="paused" && ${!!lab.failPauseRead})throw new Error("blocked pause read")
            return super.read(key)
          }
          now(){return Date.now()+${offset}+(this.elapsed ?? 0)}
          async alarm_time(){
            if (${!!lab.failAlarmRead}) throw new Error("alarm read failed")
            return ${lab.badAlarm?"null":"super.alarm_time()"}
          }
          chunk(key){
            if (key===${JSON.stringify(lab.missing)}) return undefined
            const bytes=super.chunk(key)
            if(bytes && ${!!lab.badRead})bytes[0]^=1
            return bytes
          }
        }
      `},
      {type:"ESModule",path:"worker.mjs"},
      {type:"ESModule",path:"pkg/omb_edge.js"},
      {type:"CompiledWasm",path:"pkg/omb_edge_bg.wasm"},
    ],
    durableObjects:{HOME:{className:"Home",useSQLite:true}}, resourcePersistencePath:persist,
    outboundService:async req=>{
      const url = new URL(req.url)
      if (url.origin==="https://alarm-result.invalid" && lab.onAlarm) {
        lab.onAlarm(url.pathname==="/true")
        return new Response(null,{status:204})
      }
      if (url.origin==="https://gate.invalid" && lab.armGate) {
        await lab.armGate()
        return new Response(null,{status:204})
      }
      if (url.pathname==="/api/bot-link/file" && lab.onLinkFile) {
        calls.push({path:url.pathname,search:url.search,method:req.method,headers:req.headers})
        return lab.onLinkFile(req,url)
      }
      const body = await req.text()
      calls.push({path:url.pathname, search:url.search, method:req.method, headers:req.headers, body})
      if (url.origin === "https://boat.dev") {
        assert.equal(req.headers.get("authorization"),"Bearer synthetic-boat")
        if (url.pathname === "/api/v1/limits") {
          if (lab.onLimits) await lab.onLimits()
          return Response.json(lab.capacity)
        }
        const base="/api/v1/sandboxes/"+machine.id
        if (url.pathname === base && req.method==="GET") {
          if (lab.afterStop && machine.state==="archived") lab.afterStop()
          return Response.json({ok:true,sandbox:machine})
        }
        if (url.pathname === base+"/resume") {
          assert.deepEqual(JSON.parse(body),{ttlSeconds:900})
          if (lab.onResume) await lab.onResume()
          return new Response(lab.resumeBody ?? null,{status:lab.resumeStatus || 202})
        }
        if (url.pathname === base+"/stop") {
          if (lab.onStop) await lab.onStop()
          machine.state="archived"
          machine.stoppedAt=new Date().toISOString()
          return new Response(null,{status:lab.stopStatus || 202})
        }
        if (url.pathname === base+"/commands") return Response.json({ok:!lab.commandStatus},{status:lab.commandStatus||200})
        if (url.pathname === base && req.method==="PATCH") {
          machine.archiveAfter=new Date(Date.now()+900000).toISOString()
          return new Response(null,{status:502})
        }
        throw new Error("unexpected Boat request")
      }
      assert.equal(url.origin, boat)
      if (url.pathname.startsWith("/_omb/")){
        assert.equal(req.headers.get("authorization"),"Bearer "+bindings.RUNTIME_TOKEN)
        assert.equal(req.headers.get("cookie"),"_port_auth=synthetic-port")
        if (url.pathname==="/_omb/prepare"){
          const {lease,generation,expiresAt,parentSha256}=JSON.parse(body)
          lab.lease=lease
          lab.parent=parentSha256
          lab.sha=createHash("sha256").update(lab.data).digest("hex")
          return Response.json({lease,generation,expiresAt,bytes:lab.data.length,sha256:lab.sha,...lab.receipt})
        }
        if (url.pathname==="/_omb/thaw"){
          assert.equal(JSON.parse(body).lease,lab.lease)
          lab.lease=null
          return Response.json({ok:true})
        }
        assert.equal(req.headers.get("x-omb-lease"),lab.lease)
        const headers={"content-type":"application/octet-stream","cache-control":"no-store"}
        if(req.method==="HEAD")return new Response(null,{status:lab.frozen || 200,headers:{...headers,"content-length":String(lab.data.length)}})
        if(lab.onArchive)await lab.onArchive()
        if(lab.stream)return new Response(lab.stream(),{headers})
        return new Response(lab.corrupt?Buffer.alloc(lab.data.length):lab.data,{headers})
      }
      assert.equal(req.headers.get("x-omb-runtime"),bindings.RUNTIME_TOKEN)
      assert.match(req.headers.get("cookie"),/_port_auth=synthetic-port/)
      const observed=await lab.onHome?.(req,url)
      if (observed) return observed
      if (lab.phone) {
        const reply=await lab.phone(req,url.pathname,body)
        if (reply) return reply
      }
      if (url.pathname.startsWith("/api/cloud/")) {
        const stamp=req.headers.get("x-omb-cloud-timestamp")
        const nonce=req.headers.get("x-omb-cloud-nonce")
        assert.ok(!nonces.has(nonce))
        nonces.add(nonce)
        const digest=createHash("sha256").update(body).digest("base64url")
        const canonical=["v1",stamp,nonce,req.method,url.pathname+url.search,digest].join("\n")
        const mac=createHmac("sha256",bindings.OMB_CLOUD_BOOTSTRAP_SECRET).update(canonical).digest("base64url")
        assert.equal(req.headers.get("x-omb-cloud-signature"),"v1="+mac)
        assert.equal(req.headers.get("cookie"),"_port_auth=synthetic-port")
        if (lab.report && ["/api/cloud/health","/api/cloud/box"].includes(url.pathname)) {
          assert.equal(req.method,"GET")
          return lab.report(url.pathname)
        }
        if (url.pathname==="/api/cloud/pairing") {
          assert.deepEqual(JSON.parse(body),{owner:session.owner,purpose:"browser"})
          return Response.json({purpose:"browser",credential:pair,expiresAt:Date.now()+offset+120000})
        }
        if(url.pathname==="/api/cloud/power/sleep"){
          const conflict=lab.onSleep?.()
          if (conflict) return conflict
          if(lab.refuse)return Response.json({ok:false,busy:["work"]},{status:409})
          return Response.json({ok:true,nextDueAt:lab.due??null})
        }
        await lab.onPower?.()
        const now=Date.now()+offset+(lab.elapsed ?? 0)
        return Response.json({v:1,at:now,bootedAt:now-600000,wokeAt:now-600000,idle:false,busy:["work"],
          lastActivityAt:null,lastWorkAt:null,nextDueAt:null,sleeping:false,wokeBy:null,...lab.power})
      }
      if (url.pathname==="/api/auth/pair"){
        assert.deepEqual(JSON.parse(body),{code:pair,browser:true,cookie:true})
        return Response.json({session:{...session,expiresAt:Date.now()+offset+3600000}},{headers:{"set-cookie":lab.session+"; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=3600"}})
      }
      if (url.pathname==="/api/auth/session"){
        assert.ok(req.headers.get("cookie").includes(lab.session))
        return Response.json({...session,expiresAt:Date.now()+offset+3600000,kind:"session",via:"cookie",cloudHome:true,...lab.readback})
      }
      if (url.pathname === "/api/health") {
        if (lab.delay) await new Promise(resolve=>setTimeout(resolve,lab.delay))
        return Response.json(lab.health)
      }
      if (url.pathname === "/events") {
        return new Response(new ReadableStream({
          start(controller) {
            controller.enqueue(new TextEncoder().encode("first"))
            lab.finish=()=>controller.close()
          }
        }),{headers:{"content-type":"text/event-stream","cache-control":"no-transform"}})
      }
      if (url.pathname === "/ws") {
        const [client,server]=Object.values(new WebSocketPair())
        server.accept()
        server.addEventListener("message",e=>server.send(e.data))
        return new Response(null,{status:101,webSocket:client})
      }
      if (url.pathname === "/redirect") return new Response(null,{
        status:302, headers:{location:lab.location ?? "https://elsewhere.invalid/"},
      })
      return new Response("app:"+url.pathname+url.search+body,{headers:[
        ["set-cookie","_port_auth=private"],["set-cookie","app=kept; Secure"],
      ]})
    },
  }))
  let mf = launch()
  t.after(async()=>{
    await mf.dispose()
    await rm(persist,{recursive:true,force:true})
  })
  if (files) lab.files=await mf.getR2Bucket("FILES_BUCKET")
  lab.restart = async(offset=0)=>{await mf.dispose(); mf=launch(offset)}
  lab.send = (path="/",opts={},site=origin)=>mf.dispatchFetch(site+path,opts)
  lab.tick=async()=>await (await mf.getWorker()).scheduled({cron:"*/5 * * * *"})
  lab.controller=async(url,options)=>{
    const homes=await mf.getDurableObjectNamespace("HOME")
    return homes.getByName("home").fetch(url,options)
  }
  lab.alarm=async(method="GET")=>(await lab.controller("https://test-alarm.invalid/",{method})).json()
  lab.signalPoll=options=>lab.controller("https://test-abort.invalid/",options)
  lab.wakeStats=async()=>(await lab.controller("https://test-wake.invalid/")).json()
  lab.admin=(path,body)=>lab.send("/_omb/"+path,{method:body?"POST":"GET",body:body&&JSON.stringify(body),headers:{authorization:"Bearer "+bindings.EXPORT_KEY}})
  lab.status=async()=>await (await lab.admin("status")).json()
  lab.idle=async()=>{
    lab.machine.state="idle"
    await lab.login()
    assert.equal((await lab.visit("/app")).status,200)
    lab.power={idle:true,busy:[],nextDueAt:Date.now()+900000}
    lab.due=Date.now()+780000
  }
  lab.login = async(site=origin)=>{
    const r=await lab.send("/_omb/login",{method:"POST",body:"key="+key,
      headers:{origin:site,"content-type":"application/x-www-form-urlencoded"},redirect:"manual"},site)
    assert.equal(r.status,303)
    assert.equal(r.headers.get("location"),"/")
    assert.equal(r.headers.get("cache-control"),"no-store")
    const cookie=r.headers.get("set-cookie")
    assert.match(cookie,/HttpOnly; Secure; SameSite=Strict/)
    const visit=(path="/",opts={},target=site)=>lab.send(path,{...opts,headers:{
      cookie:cookie.split(";")[0]+"; app=active; _port_auth=untrusted",accept:"text/html",...opts.headers,
    }},target)
    visit.cookie=cookie.split(";")[0]
    if (site===origin) lab.visit=visit
    return visit
  }
  return lab
}

for (const [label,grantSecret] of [["a missing",undefined],["an empty",""],["a short","short"]]) {
  test("external wake fails closed with "+label+" grant secret",async t=>{
    const lab=await fixture(t,{grantSecret})
    for (const request of [externalWakeRequest(),externalWakeRequest({body:"bad JSON"})]) {
      const response=await lab.send(externalWakePath,request)
      assert.equal(response.status,403)
      assert.equal(await response.text(),"")
    }
    assert.equal(await (await lab.controller("https://test-external-wake.invalid/")).json(),0)
    assert.deepEqual(lab.calls,[])
  })
}

test("external wake rejects malformed routes, headers, body and signatures at ingress",async t=>{
  const lab=await fixture(t,{bookmarkOrigin:bookmark,grantSecret:externalWakeSecret})
  const request=externalWakeRequest()
  const withHeader=(name,value)=>({...request,headers:{...request.headers,[name]:value}})
  const now=Math.floor(Date.now()/1000)
  const bad=[withHeader("origin",origin),withHeader("cookie","session=123"),
    withHeader("authorization","Bearer "+bindings.EXPORT_KEY),
    ...["upgrade","origin","cookie","authorization"].map(h=>withHeader("x-test-wake-header",h)),
    withHeader("content-encoding","identity"),
    withHeader("sec-fetch-site","cross-site"),withHeader("content-type","text/plain"),
    withHeader("x-omb-wake-signature",request.headers["x-omb-wake-signature"]+"="),
    withHeader("x-omb-wake-signature","v1="+"a".repeat(43)),
    externalWakeRequest({secret:bindings.OMB_CLOUD_BOOTSTRAP_SECRET}),
    externalWakeRequest({machineId:"another-home"}),
    externalWakeRequest({machineId:bindings.BOAT_MACHINE_ID}),
    externalWakeRequest({signedAt:now-302}),externalWakeRequest({signedAt:now+302}),
    externalWakeRequest({signedAt:"0"+now}),externalWakeRequest({signedAt:"+ "+now})]
  for (const [index,rejected] of bad.entries()) {
    assert.equal((await lab.send(externalWakePath,rejected)).status,403,"invalid request "+index)
  }
  assert.equal((await lab.send(externalWakePath,externalWakeRequest({body:"bad JSON",secret:key}))).status,403)
  for (const body of ["", "invalid", "{}", '["fixture-home"]',
    '{"machineId":"fixture-home","unknown":true}',
    '{"machineId":"fixture-home","machineId":"fixture-home"}',
    request.body.padEnd(4097," "),Buffer.from([0xff])]) {
    assert.equal((await lab.send(externalWakePath,{...request,body})).status,400)
  }
  for (const path of [externalWakePath+"?",externalWakePath+"?x=1",externalWakePath+"/",
    externalWakePath.toUpperCase(),externalWakePath.replace("/wake","/%77ake"),
    externalWakePath.replace("/wake","/wake-up")]) {
    assert.equal((await lab.send(path,request)).status,403,path)
  }
  for (const method of ["GET","HEAD","OPTIONS","PUT"]) {
    assert.equal((await lab.send(externalWakePath,{method,headers:request.headers})).status,403)
  }
  for (const site of [bookmark,"https://other.example.com"]) {
    assert.equal((await lab.send(externalWakePath,request,site)).status,403)
  }
  assert.equal(await (await lab.controller("https://test-external-wake.invalid/")).json(),0)
  assert.deepEqual(lab.calls,[])
  assert.equal((await lab.controller(origin+externalWakePath,bad.at(-1))).status,403)
  assert.deepEqual(lab.calls,[])
})

test("external wake resumes a sleeping Home and coalesces concurrent and replayed requests",async t=>{
  const lab=await fixture(t,{metrics:true,grantSecret:externalWakeSecret})
  await lab.idle()
  await lab.tick()
  await lab.tick()
  const before=await lab.status()
  assert.equal(lab.machine.state,"archived")
  assert.ok(before.wakeAt>Date.now())
  lab.calls.length=0
  const started=Promise.withResolvers()
  const release=Promise.withResolvers()
  lab.onResume=()=>{
    started.resolve()
    return release.promise
  }
  const now=Date.now()
  const signedAt=Math.floor(now/1000)
  const request=externalWakeRequest({signedAt})
  const first=lab.send(externalWakePath,request)
  await Promise.race([started.promise,first.then(r=>assert.fail("wake returned before resume: "+r.status))])
  const concurrent=lab.send(externalWakePath,request)
  while (await (await lab.controller("https://test-external-wake.invalid/")).json() < 2) {
    await new Promise(resolve=>setTimeout(resolve,10))
  }
  release.resolve()
  for (const [reply,woke] of [[await first,true],[await concurrent,false]]) {
    assert.ok(reply.ok)
    assert.deepEqual(await reply.json(),{ok:true,woke})
    assert.equal(reply.headers.get("set-cookie"),null)
    assert.equal(reply.headers.get("cache-control"),"no-store")
  }
  const after=await lab.status()
  assert.equal(after.visits,before.visits)
  assert.ok(after.lastExternalWake>=now)
  assert.equal(after.resumeRequests,before.resumeRequests+1)
  assert.deepEqual(lab.calls.map(c=>c.method+":"+c.path),[
    "GET:/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID,"GET:/api/v1/limits",
    "POST:/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID+"/resume",
  ])
  lab.calls.length=0
  lab.workerNow=now+61_000
  await lab.restart()
  assert.deepEqual(await (await lab.send(externalWakePath,request)).json(),{ok:true,woke:false})
  assert.deepEqual(lab.calls,[],"a replay past the cooldown cannot dispatch again")
  assert.equal((await lab.status()).lastExternalWake,after.lastExternalWake)
})

test("external wake coalesces on an awake Home and respects the durable cooldown",async t=>{
  const lab=await fixture(t,{metrics:true,grantSecret:externalWakeSecret})
  await lab.idle()
  lab.calls.length=0
  const before=await lab.status()
  const now=Math.floor(Date.now()/1000)
  const first=await lab.send(externalWakePath,externalWakeRequest({signedAt:now}))
  assert.equal(first.status,200)
  assert.deepEqual(await first.json(),{ok:true,woke:false})
  assert.ok(lab.calls.length)
  assert.ok(lab.calls.every(call=>call.method==="GET"))
  lab.calls.length=0
  await lab.restart()
  const second=await lab.send(externalWakePath,externalWakeRequest({signedAt:now+1}))
  assert.deepEqual(await second.json(),{ok:true,woke:false})
  assert.deepEqual(lab.calls,[])
  const after=await lab.status()
  assert.equal(after.visits,before.visits)
  assert.equal(after.stopRequests,before.stopRequests)
})

test("external wake cannot bind a fresh controller or start a paused or mismatched Home",async t=>{
  const lab=await fixture(t,{metrics:true,grantSecret:externalWakeSecret})
  const request=externalWakeRequest()
  const refuse=async()=>{
    assert.equal((await lab.send(externalWakePath,request)).status,409)
    assert.deepEqual(lab.calls,[])
  }
  await refuse()
  assert.equal((await lab.status()).visits,0)
  await lab.idle()
  lab.machine.state="archived"
  lab.calls.length=0
  lab.machine.id="bx_abcdefgh"
  await lab.restart()
  await refuse()
  lab.machine.id=bindings.BOAT_MACHINE_ID
  await lab.restart()
  assert.equal((await lab.admin("pause",{})).status,200)
  const before=await lab.status()
  await refuse()
  assert.deepEqual(await lab.status(),before)
})

test("external wake applies the billing guard and reports provider refusal once per attempt",async t=>{
  const lab=await fixture(t,{metrics:true,grantSecret:externalWakeSecret})
  await lab.idle()
  const logs=[]
  lab.captureLog=entry=>logs.push(entry.message)
  lab.machine.state="archived"
  lab.machine.billingMultiplier=2
  const now=Date.now()
  lab.workerNow=now
  await lab.restart()
  lab.calls.length=0
  const send=()=>lab.send(externalWakePath,externalWakeRequest({signedAt:Math.floor(lab.workerNow/1000)}))
  assert.equal((await send()).status,503)
  assert.deepEqual(lab.calls.map(c=>c.path),["/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID])
  lab.calls.length=0
  await lab.restart()
  assert.equal((await send()).status,503)
  assert.deepEqual(lab.calls,[])
  assert.deepEqual(logs.map(JSON.parse),[{event:"external_app_wake",status:503}])
  lab.machine.billingMultiplier=1
  lab.workerNow+=61_000
  lab.resumeStatus=502
  await lab.restart()
  assert.equal((await send()).status,503)
  assert.equal((await send()).status,503)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
  assert.deepEqual(logs.map(JSON.parse),Array(2).fill({event:"external_app_wake",status:503}))
})

test("external wake refuses 503 when an unhealthy Home is throttled after a prior failed runtime start",async t=>{
  const lab=await fixture(t,{metrics:true,grantSecret:externalWakeSecret})
  await lab.idle()
  await lab.restart()
  lab.health={app:"openmausbot",ok:false}
  lab.commandStatus=502
  // A foreground visit triggers a failed /commands start, setting last_start within the throttle window.
  assert.equal((await lab.visit("/app")).status,503)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/commands")).length,1)
  lab.calls.length=0
  const reply=await lab.send(externalWakePath,externalWakeRequest())
  assert.equal(reply.status,503)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/commands")).length,0)
})

test("a maintenance pause during the external wake capacity check prevents dispatch",async t=>{
  const lab=await fixture(t,{grantSecret:externalWakeSecret})
  await lab.idle()
  lab.machine.state="archived"
  const checking=Promise.withResolvers()
  const release=Promise.withResolvers()
  lab.onLimits=()=>{
    checking.resolve()
    return release.promise
  }
  const wake=lab.send(externalWakePath,externalWakeRequest())
  await Promise.race([checking.promise,wake.then(r=>assert.fail("wake returned before capacity check: "+r.status))])
  const pause=await lab.admin("pause",{})
  release.resolve()
  assert.equal(pause.status,409)
  assert.equal((await wake).status,409)
  assert.ok((await lab.status()).paused)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,0)
})

test("a stock wake receipt on either configured origin is private and leaves an asleep Home alone", async t=>{
  const lab=await fixture(t,{metrics:true,probeAlarm:true,bookmarkOrigin:bookmark})
  const send=(request,site)=>lab.send(wokePath,request,site)
  lab.noWrites=true
  await lab.restart()
  assert.equal((await send(wokeRequest())).status,409)
  assert.deepEqual(await lab.wakeStats(),{requests:1,writes:0})
  assert.equal(await lab.alarm(),null)
  assert.equal((await lab.status()).lastHomeWake,undefined,"a receipt cannot bind a fresh controller")
  assert.deepEqual(lab.calls,[])

  lab.noWrites=false
  await lab.restart()
  await lab.idle()
  await lab.tick()
  const before=await lab.status()
  const alarm=await lab.alarm()
  assert.ok(alarm>0)
  assert.equal(before.stopRequests,1)
  assert.equal(lab.machine.state,"archived")
  lab.calls.length=0

  const now=Date.now()
  // The stock sender captures wokeAt before correcting its signing clock.
  const wokeAt=now-6*3600000
  const signedAt=Math.floor(now/1000)-2
  for (const [site,wake,stamp] of [[origin,wokeAt,signedAt],[bookmark,wokeAt+1,signedAt+1]]) {
    const r=await send(wokeRequest({wokeAt:wake,signedAt:stamp}),site)
    assert.equal(r.status,204)
    assert.equal(r.headers.get("cache-control"),"no-store")
    assert.equal(await r.text(),"")
  }
  const {lastHomeWake,dbBytes,wasmBytes,...after}=await lab.status()
  const {dbBytes:oldDb,wasmBytes:oldWasm,...expected}=before
  assert.deepEqual(after,expected)
  assert.equal(lastHomeWake.wokeAt,wokeAt+1)
  assert.ok(lastHomeWake.receivedAt>=now)
  assert.equal(await lab.alarm(),alarm)
  assert.deepEqual(lab.calls,[])
  assert.equal((await lab.send("/_omb/status",{headers:wokeRequest().headers})).status,403)
})

test("wake receipt rejects wrong identity, authentication, clock, body and route", async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.calls.length=0
  lab.failWakeForward=true
  await lab.restart()
  const before=await lab.status()
  const request=wokeRequest()
  const stamp=Number(request.headers["x-omb-cloud-timestamp"])
  const invalid=[
    [wokeRequest({machineId:"another-home"}),401],
    [wokeRequest({machineId:bindings.BOAT_MACHINE_ID}),401],
    [wokeRequest({secret:key}),401],
    [wokeRequest({nonce:"a".repeat(23)}),401],
    [wokeRequest({signedAt:stamp-302}),401],
    [wokeRequest({signedAt:stamp+315}),401],
    [wokeRequest({signedAt:"0"+stamp}),401],
    [{...request,headers:{"content-type":"application/json"}},401],
    [{...request,body:request.body+" "},401],
    [{...request,body:request.body.slice(0,-1)},401],
    [wokeRequest({body:'[1,1700000000000]'}),400],
    [wokeRequest({body:'{"v":2,"wokeAt":1}'}),400],
    [wokeRequest({body:'{"v":1,"wokeAt":1,"machineId":"other"}'}),400],
    [wokeRequest({body:'{"v":1,"wokeAt":1,"wokeAt":2}'}),400],
    [wokeRequest({body:Buffer.from([0xff])}),400],
    [wokeRequest({wokeAt:0}),400],
    [wokeRequest({wokeAt:1.5}),400],
    [wokeRequest({wokeAt:9007199254740992}),400],
    [wokeRequest({body:request.body.padEnd(257," ")}),400],
    ...["origin","cookie","authorization","content-encoding"].map(header=>[
      {...request,headers:{...request.headers,[header]:"invalid"}},403,
    ]),
  ]
  for (const [bad,code] of invalid) assert.equal((await lab.send(wokePath,bad)).status,code)
  for (const path of [wokePath+"?",wokePath+"?x=1",wokePath+"/",wokePath.toUpperCase(),
    wokePath.replace("/woke","/%77oke"),"/api/cloud/desktop/wake","/_omb/pause","/_omb/activate"]) {
    assert.equal((await lab.send(path,request)).status,403,path)
  }
  assert.equal((await lab.send(wokePath,{headers:request.headers})).status,403)
  assert.equal((await lab.send(wokePath,request,"https://other.example.com")).status,403)
  assert.deepEqual(await lab.wakeStats(),{requests:0,writes:0})
  assert.deepEqual(await lab.status(),before)
  assert.deepEqual(lab.calls,[])
})

test("wake receipt admission uses the Worker's clock through delayed dispatch", async t=>{
  const lab=await fixture(t,{bookmarkOrigin:bookmark,probeAlarm:true})
  await lab.idle()
  lab.calls.length=0
  const alarm=await lab.alarm()
  const admitted=Date.now()
  const second=Math.floor(admitted/1000)
  lab.workerNow=admitted
  await lab.restart(3000)
  for (const delta of [-301,301,-300,300]) {
    const request=wokeRequest({wokeAt:admitted+delta,signedAt:second+delta})
    request.headers["x-omb-edge-received-at"]=String(admitted+delta*1000)
    const reply=await lab.send(wokePath,request,bookmark)
    if (Math.abs(delta)>300) {
      assert.equal(reply.status,401)
      assert.equal((await lab.status()).lastHomeWake,undefined)
    } else {
      assert.equal(reply.status,204)
      assert.deepEqual((await lab.status()).lastHomeWake,{wokeAt:admitted+delta,receivedAt:admitted})
    }
  }
  assert.deepEqual(await lab.wakeStats(),{requests:2,writes:2})
  assert.equal(await lab.alarm(),alarm)
  assert.deepEqual(lab.calls,[])
})

test("wake receipt body and signature are checked again at the controller",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.calls.length=0
  const at=Date.now()
  const oversized=wokeRequest({body:JSON.stringify({v:1,wokeAt:at}).padEnd(257," ")})
  const forged=wokeRequest({secret:key})
  for (const [request,status] of [[oversized,400],[forged,401]]) {
    request.headers["x-omb-edge-received-at"]=String(at)
    const response=await lab.controller(origin+wokePath,request)
    assert.equal(response.status,status)
  }
  assert.deepEqual(await lab.wakeStats(),{requests:2,writes:0})
  assert.equal((await lab.status()).lastHomeWake,undefined)
  assert.deepEqual(lab.calls,[])
})

test("delayed and concurrent wake receipts cannot overwrite a newer observation", async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.calls.length=0
  const now=Date.now()
  const signedAt=Math.floor(now/1000)-1
  const newer=wokeRequest({wokeAt:now-6000,signedAt})
  const older=wokeRequest({wokeAt:now-2000,signedAt:signedAt-5,nonce:"a".repeat(24)})
  const tie=wokeRequest({wokeAt:now,signedAt,nonce:"b".repeat(24)})
  assert.equal((await lab.send(wokePath,newer)).status,204)
  const after=await lab.status()
  assert.equal(after.lastHomeWake.wokeAt,now-6000)
  await lab.restart()
  const replies=await Promise.all([newer,older,tie,newer].map(r=>lab.send(wokePath,r)))
  assert.ok(replies.every(r=>r.status===204))
  assert.deepEqual(await lab.status(),after)
  lab.workerNow=now+320000
  await lab.restart()
  assert.equal((await lab.send(wokePath,newer)).status,401,"replay outside the clock window")
  assert.deepEqual(await lab.status(),after)
  assert.deepEqual(lab.calls,[])
})

test("wake receipt replay history keeps live entries and reclaims expired ones",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.calls.length=0
  lab.workerNow=Date.now()
  await lab.restart()
  const first=Math.floor(lab.workerNow/1000)-300
  for (let i=0;i<64;i++) {
    const request=wokeRequest({signedAt:first+i,wokeAt:lab.workerNow+i})
    assert.equal((await lab.send(wokePath,request)).status,204)
  }
  const before=await lab.status()
  const next=wokeRequest({signedAt:first+64,wokeAt:lab.workerNow+64})
  assert.equal((await lab.send(wokePath,next)).status,409)
  assert.deepEqual(await lab.wakeStats(),{requests:65,writes:64})
  assert.deepEqual(await lab.status(),before)
  lab.workerNow+=1000
  await lab.restart()
  assert.equal((await lab.send(wokePath,next)).status,204)
  assert.equal((await lab.status()).lastHomeWake.wokeAt,JSON.parse(next.body).wokeAt)
  assert.deepEqual(lab.calls,[])
})

test("wake receipt storage retries once, and persistent failure logs only the fixed diagnostic", async t=>{
  const lab=await fixture(t,{probeAlarm:true})
  await lab.idle()
  lab.calls.length=0
  const before=await lab.status()
  const alarm=await lab.alarm()
  const request=wokeRequest()
  const logs=[]
  lab.captureLog=entry=>logs.push(entry.message)
  lab.failWakeWrites=2
  await lab.restart()
  const failure=await lab.send(wokePath,request)
  assert.equal(failure.status,503)
  assert.equal(await failure.text(),"")
  assert.deepEqual(await lab.wakeStats(),{requests:2,writes:2})
  assert.deepEqual(await lab.status(),before)

  lab.failWakeWrites=1
  await lab.restart()
  assert.deepEqual(logs,["Home wake receipt storage unavailable"])
  assert.equal((await lab.send(wokePath,request)).status,204)
  assert.deepEqual(await lab.wakeStats(),{requests:2,writes:2})
  const after=await lab.status()
  assert.equal(after.lastHomeWake.wokeAt,JSON.parse(request.body).wokeAt)
  assert.deepEqual(logs,["Home wake receipt storage unavailable"])
  assert.equal(await lab.alarm(),alarm)
  assert.deepEqual(lab.calls,[])
})

test("a lost wake receipt reply retries the same admission without a second write",async t=>{
  const lab=await fixture(t,{probeAlarm:true})
  await lab.idle()
  lab.calls.length=0
  const alarm=await lab.alarm()
  const admitted=Date.now()
  lab.workerNow=admitted
  lab.loseWakeReplies=1
  await lab.restart(3000)
  const request=wokeRequest({signedAt:Math.floor(admitted/1000)-300,wokeAt:admitted-1000})
  assert.equal((await lab.send(wokePath,request)).status,204)
  assert.deepEqual(await lab.wakeStats(),{requests:2,writes:1})
  const after=await lab.status()
  assert.deepEqual(after.lastHomeWake,{wokeAt:admitted-1000,receivedAt:admitted})
  lab.loseWakeReplies=0
  await lab.restart()
  assert.equal((await lab.send(wokePath,request)).status,204)
  assert.deepEqual(await lab.wakeStats(),{requests:1,writes:0})
  assert.deepEqual(await lab.status(),after)
  assert.equal(await lab.alarm(),alarm)
  assert.deepEqual(lab.calls,[])
})

for (const [state, action] of [["archived","POST /resume"], ["running","PATCH TTL"]]) {
  test(action+" requires a personal sandbox and personal limits", async t=>{
    const lab=await fixture(t)
    await lab.login()
    const sandbox=lab.machine
    sandbox.state=state
    sandbox.archiveAfter=new Date(Date.now()+60000).toISOString()
    const organization={id:"synthetic-team",name:"Example"}
    const cases=[
      [{team:organization},{}],
      [{team:undefined},{}],
      [{team:{}},{}],
      [{team:"personal"},{}],
      [{team:null,teamId:organization.id},{}],
      [{team:null,visibility:"shared"},{}],
      [{team:null,access:"use"},{}],
      [{team:null},{teamId:organization.id}],
      [{team:null},{team:organization}],
      [{team:null},{teamRole:"owner"}],
      [{team:null},{keepGoing:undefined}],
      [{team:null},{keepGoing:null}],
      [{team:null},{keepGoing:{enabled:true}}],
      [{team:null},{subscriptionRemainingSeconds:1199}],
      [{team:null},{planIncluded:{vmHoursRemaining:0.31,periodEnd:new Date(Date.now()+3600000).toISOString()}}],
      ...(state==="archived" ? ["minute","hour","day"].map(window=>[
        {team:null},{starts:{...limits().starts,[window]:{remaining:2}}},
      ]):[]),
      [{team:null},{teamRole:""}],
      [{team:null},{teamRole:42}],
      [{team:null},{linearSeats:1}],
      [{team:null},{nextSeat:{}}],
      [{team:null,teamRole:"member"},{}],
    ]
    for (const [ownership,wallet] of cases) {
      Object.assign(sandbox,{teamId:undefined,teamRole:undefined,visibility:null,access:"owner"},ownership)
      lab.capacity={...limits(),...wallet}
      const start=lab.calls.length
      const response=await lab.visit("/app")
      const received=lab.calls.slice(start)
      assert.deepEqual(received.filter(c=>c.method!=="GET").map(c=>c.method+" "+c.path),[])
      assert.equal(response.status,503)
      assert.equal(received[0].path,"/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID)
      assert.ok(received.every(c=>c.path.startsWith("/api/v1/")))
    }
    delete sandbox.teamRole
    lab.capacity={...limits(),hasSeatPlan:true,linearSeats:0,nextSeat:null}
    const result=await lab.visit("/app")
    const mutations=lab.calls.filter(c=>c.method!=="GET")
    assert.equal(mutations.length,1)
    assert.equal(mutations[0].method,state==="archived"?"POST":"PATCH")
    assert.equal(mutations[0].path,"/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID+(state==="archived"?"/resume":""))
    assert.equal(result.status,state==="archived"?503:200)
  })
}

test("completed stopped snapshot resumes once with personal seat-plan limits",async t=>{
  const lab=await fixture(t)
  await lab.login()
  Object.assign(lab.machine,{state:"stopped",stop:{status:"completed"},archiveAfter:null,access:"owner"})
  lab.capacity.hasSeatPlan=true
  await lab.visit("/app")
  await lab.visit("/app")
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
})

test("no control or app traffic before authentication or on invalid origins",async t=>{
  const lab=await fixture(t)
  assert.equal((await lab.send()).status,401)
  assert.equal((await lab.send("/?key="+key)).status,403)
  await lab.login()
  for (const path of ["/_omb/prepare","/%5fomb/archive","/api/cloud/power","/?_token=bad"]) {
    assert.equal((await lab.visit(path)).status,403)
  }
  assert.equal((await lab.visit("/",{headers:{origin:"https://other.invalid"}})).status,403)
  assert.equal((await lab.visit("/",{method:"POST"})).status,403)
  assert.equal(lab.calls.length,0)
})

test("an absent or invalid bookmark leaves the canonical entry point available",async t=>{
  const lab=await fixture(t)
  assert.equal((await lab.send("/",{},bookmark)).status,403)
  const primary=await lab.login()
  for (const invalid of ["https://status.invalid","https://pause.invalid","https://clock.invalid",
    "https://export.invalid","https://activate.invalid",boat,"https://other.workers.dev"]) {
    lab.bookmarkOrigin=invalid
    await lab.restart()
    assert.equal((await lab.send("/",{},invalid)).status,403,invalid)
    assert.equal((await lab.admin("status")).status,200)
  }
  assert.equal(lab.calls.length,0)
  lab.machine.state="ready"
  assert.equal(await (await primary("/app")).text(),"app:/app")
})

test("the configured bookmark uses its own owner login and only accepts same-origin browser traffic",{timeout:8000},async t=>{
  const lab=await fixture(t,{bookmarkOrigin:bookmark})
  const prompt=await lab.send("/",{},bookmark)
  assert.equal(prompt.status,401)
  assert.equal(prompt.headers.get("referrer-policy"),"same-origin")
  assert.match(await prompt.text(),/action="\/_omb\/login"/)
  assert.equal((await lab.send("/",{},bookmark+":8443")).status,403)
  assert.equal((await lab.send("/",{},"https://sub.bookmark.example.com")).status,403)
  assert.equal((await lab.send("/",{},"http://bookmark.example.com")).status,403)
  assert.equal((await lab.send("/app",{},bookmark)).status,403)

  const primary=await lab.login()
  assert.equal((await primary("/app",{},bookmark)).status,403)
  for (const supplied of [origin,"null",bookmark+":443","https://BOOKMARK.example.com",bookmark+"/"]) {
    const r=await lab.send("/_omb/login",{method:"POST",body:"key="+key,redirect:"manual",
      headers:{origin:supplied,"content-type":"application/x-www-form-urlencoded"}},bookmark)
    assert.equal(r.status,403,supplied)
    assert.equal(r.headers.get("access-control-allow-origin"),null)
  }
  const alias=await lab.login(bookmark)
  assert.equal((await alias("/app",{},origin)).status,403)
  for (const [path,method] of [["status","GET"],["export/head","GET"],["pause","POST"],["activate","POST"]]) {
    const headers={authorization:"Bearer "+bindings.EXPORT_KEY}
    assert.equal((await alias("/_omb/"+path,{method,headers},bookmark)).status,403)
  }
  assert.equal((await lab.admin("status")).status,200)
  for (const path of ["/_OMB/PREPARE","/%5fomb/archive","/api/cloud/pairing","/api/auth/pair","/app?_token=fixture"]) {
    assert.equal((await alias(path)).status,403,path)
  }
  for (const headers of [{origin},{origin:bookmark,"sec-fetch-site":"cross-site"},{}]) {
    assert.equal((await alias("/app",{method:"POST",body:"test",headers})).status,403)
  }
  for (const headers of [{upgrade:"websocket",origin},{upgrade:"websocket"}]) {
    assert.equal((await alias("/ws",{headers})).status,403)
  }
  assert.equal(lab.calls.length,0)

  lab.machine.state="ready"
  const paired=await alias("/",{redirect:"manual"})
  assert.equal(paired.status,303)
  assert.equal(paired.headers.get("location"),"/")
  assert.match(paired.headers.get("set-cookie"),/^omb_session_/)
  assert.doesNotMatch(paired.headers.get("set-cookie"),/\bDomain=/i)
  const response=await alias("/api/write",{method:"POST",body:"test",headers:{origin:bookmark,"x-forwarded-host":"untrusted"}})
  assert.equal(await response.text(),"app:/api/writetest")
  assert.equal(response.headers.get("set-cookie"),"app=kept; Secure")
  const {headers}=lab.calls.at(-1)
  assert.equal(headers.get("origin"),boat)
  assert.equal(headers.get("cookie").trim(),"app=active; _port_auth=synthetic-port")
  assert.equal(headers.get("x-forwarded-host"),null)
  const wsResponse=await alias("/ws",{headers:{origin:bookmark,upgrade:"websocket"}})
  assert.equal(wsResponse.status,101)
  const ws=wsResponse.webSocket
  const received=new Promise(resolve=>ws.addEventListener("message",e=>resolve(e.data)))
  ws.accept()
  ws.send("synthetic bookmark")
  assert.equal(await received,"synthetic bookmark")
  ws.close()
  assert.equal(await (await primary("/app")).text(),"app:/app")
})

test("both bookmarks share a wake and removing the alias preserves the primary session",async t=>{
  const lab=await fixture(t,{bookmarkOrigin:bookmark})
  const primary=await lab.login()
  const alias=await lab.login(bookmark)
  lab.resumeStatus=502
  const attempts=await Promise.all([alias("/app"),primary("/app")])
  assert.deepEqual(attempts.map(r=>r.status),[503,503])
  await lab.restart()
  assert.equal((await alias("/app")).status,503)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
  lab.machine.state="ready"
  assert.equal(await (await alias("/app")).text(),"app:/app")
  lab.bookmarkOrigin=undefined
  await lab.restart()
  assert.equal((await alias("/app")).status,403)
  assert.equal(await (await primary("/app")).text(),"app:/app")
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
})

test("proxy redirects pin approved targets to the visitor's host",async t=>{
  const lab=await fixture(t,{bookmarkOrigin:bookmark})
  lab.machine.state="ready"
  const primary=await lab.login()
  for (const [from,to] of [[origin+"/next","/next"],[boat+"/next","/next"],["/next","/next"],
    ["next?q=1#part","/next?q=1#part"],["?q=1#part","/redirect?q=1#part"],
    ["//fixture.example.workers.dev/next","/next"]]) {
    lab.location=from
    const r=await primary("/redirect",{redirect:"manual"})
    assert.equal(r.status,302,from)
    assert.equal(r.headers.get("location"),origin+to,from)
  }
  lab.location=bookmark+"/next"
  assert.equal((await primary("/redirect",{redirect:"manual"})).status,403)

  const alias=await lab.login(bookmark)
  for (const from of [origin+"/next",boat+"/next",bookmark+"/next","/next","next","//bookmark.example.com/next"]) {
    lab.location=from
    const r=await alias("/redirect",{redirect:"manual"})
    assert.equal(r.status,302,from)
    assert.equal(r.headers.get("location"),bookmark+"/next",from)
  }
})

test("redirects reject credentials, normalized authorities and tokens even at the canonical host",async t=>{
  const lab=await fixture(t)
  lab.machine.state="ready"
  const primary=await lab.login()
  for (const from of ["https://user:password@fixture.example.workers.dev/next",
    "https://@fixture.example.workers.dev/next","//user@fixture.example.workers.dev/next",
    "https://FIXTURE.example.workers.dev/next",origin+":443/next",
    "https:/fixture.example.workers.dev/next","https://%66ixture.example.workers.dev/next",
    "https://fixture.example.workers.dev\\next","blob:"+origin+"/fixture",
    "https://elsewhere.invalid/next","//elsewhere.invalid/next","/next?%5ftoken=fixture"]) {
    lab.location=from
    const r=await primary("/redirect",{redirect:"manual"})
    assert.equal(r.status,403,from)
    assert.equal(r.headers.get("location"),null)
  }
})

test("concurrent visits, ambiguous resume, eviction and delayed health",async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.resumeStatus=502
  for(const r of await Promise.all([lab.visit(),lab.visit()])) {
    assert.equal(r.status,503)
    assert.equal(r.headers.get("refresh"),"5")
  }
  await lab.restart()
  assert.equal((await lab.visit()).status,503)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
  lab.machine.state="ready"
  lab.health={app:"openmausbot",ok:false}
  assert.equal((await lab.visit()).status,503)
  const command=lab.calls.find(c=>c.path.endsWith("/commands"))
  assert.deepEqual(JSON.parse(command.body),{command:"/home/user/omb/bin/omb-runtime start",detached:true})
  lab.health={app:"openmausbot"}
  for (const r of [await lab.visit("/app"),await lab.visit("/app")]) assert.equal(await r.text(),"app:/app")
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
})

test("proxy preserves traffic and isolates control cookies and headers",async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.machine.state="running"
  lab.machine.archiveAfter=new Date(Date.now()+60000).toISOString()
  const r=await lab.visit("/api/write?q=1",{method:"POST",body:"hello",headers:{origin,"x-omb-cloud-signature":"bad","x-forwarded-host":"bad"}})
  assert.equal(await r.text(),"app:/api/write?q=1hello")
  assert.equal(r.headers.get("set-cookie"),"app=kept; Secure")
  const {headers}=lab.calls.at(-1)
  assert.equal(headers.get("origin"),boat)
  assert.equal(headers.get("cookie").trim(),"app=active; _port_auth=synthetic-port")
  assert.equal(headers.get("x-omb-cloud-signature"),null)
  assert.equal(headers.get("x-forwarded-host"),null)
  assert.equal(lab.calls.filter(c=>c.method==="PATCH").length,1)
  assert.ok(!lab.calls.some(c=>c.path.endsWith("/resume")))
})

test("no mutation on identity or capacity failure",async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.capacity.nextStartDollars=1
  assert.equal((await lab.visit()).status,503)
  lab.machine.id="other"
  lab.capacity=limits()
  assert.equal((await lab.visit()).status,503)
  assert.ok(lab.calls.length>0 && lab.calls.every(c=>c.method==="GET"))
})

test("the first response chunk arrives before EOF and external redirects stay private",{timeout:5000}, async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.machine.state="ready"
  const r=await lab.visit("/events")
  const reader=r.body.getReader()
  assert.equal(new TextDecoder().decode((await reader.read()).value),"first")
  lab.finish()
  assert.ok((await reader.read()).done)
  assert.equal((await lab.visit("/redirect")).status,403)
})

test("an authorized same-origin WebSocket carries frames",{timeout:5000},async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.machine.state="ready"
  const r=await lab.visit("/ws",{headers:{origin, upgrade:"websocket"}})
  assert.equal(r.status,101)
  const ws=r.webSocket
  const received=new Promise(resolve=>ws.addEventListener("message",e=>resolve(e.data)))
  ws.accept()
  ws.send("synthetic")
  assert.equal(await received,"synthetic")
  ws.close()
})

test("late health cannot authorize traffic",async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.machine.state="ready"
  lab.delay=3200
  assert.equal((await lab.visit()).status,503)
  assert.ok(!lab.calls.some(c=>c.path==="/"))
})

test("a resume keeps its HTTP status even when the unused body exceeds the control limit",async t=>{
  for(const status of [202,503]) {
    const lab=await fixture(t)
    await lab.login()
    lab.resumeStatus=status
    lab.resumeBody=new Uint8Array(300_000)
    await lab.visit()
    await lab.restart()
    const report=await lab.status()
    assert.equal(report.resumeRequests,1)
    assert.equal(report.lastResumeHttpStatus,status)
    assert.equal(report.resumeAccepted,status===202 ? 1 : 0)
    assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
  }
})

test("a quick 200 resume needs a fresh matching ready machine before it counts",async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.resumeStatus=200
  lab.onResume=()=>Object.assign(lab.machine,{state:"idle",stoppedAt:null})
  const first=await lab.visit()
  assert.equal(first.status,503)
  const accepted=await lab.status()
  assert.equal(accepted.lastResumeHttpStatus,200)
  assert.equal(accepted.resumeRequests,1)
  assert.equal(accepted.resumeAccepted,1)
  await lab.restart()
  const visits=await Promise.all([lab.visit("/app"),lab.visit("/app")])
  for (const visit of visits) assert.equal(await visit.text(),"app:/app")
  assert.equal((await lab.status()).resumeAccepted,1)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
})

test("an interrupted quick resume count survives restart without another dispatch",async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.resumeStatus=200
  lab.onResume=()=>Object.assign(lab.machine,{state:"running",stoppedAt:null})
  lab.failQuickCount=true
  await lab.restart()
  assert.equal((await lab.visit()).status,503)
  assert.equal((await lab.status()).resumeAccepted,0)
  lab.failQuickCount=false
  await lab.restart()
  assert.equal(await (await lab.visit("/app")).text(),"app:/app")
  await lab.restart()
  assert.equal((await lab.status()).resumeRequests,1)
  assert.equal((await lab.status()).resumeAccepted,1)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
})

test("a 200 with no transition, wrong owner or stale TTL stays unconfirmed across restarts",async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.resumeStatus=200
  await lab.visit()
  assert.equal((await lab.status()).resumeAccepted,0)
  await lab.restart()
  Object.assign(lab.machine,{state:"running",stoppedAt:null,access:"guest"})
  await lab.visit()
  assert.equal((await lab.status()).resumeAccepted,0)
  Object.assign(lab.machine,{state:"init",access:"owner"})
  await lab.visit()
  assert.equal((await lab.status()).resumeAccepted,0)
  Object.assign(lab.machine,{state:"ready",archiveAfter:new Date(Date.now()-1000).toISOString()})
  lab.capacity.keepGoing.enabled=true
  await lab.visit()
  assert.equal((await lab.status()).resumeAccepted,0)
  lab.capacity=limits()
  lab.machine.archiveAfter=new Date(Date.now()+900000).toISOString()
  lab.health={app:"openmausbot",ok:false}
  await lab.visit()
  await lab.restart()
  await lab.visit()
  assert.equal((await lab.status()).resumeAccepted,1)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
})

test("read-only evidence and bounded reconciliation after an interrupted dispatch",async t=>{
  const lab=await fixture(t)
  const status=async()=>await (await lab.send("/_omb/status",{headers:{authorization:"Bearer "+bindings.EXPORT_KEY}})).json()
  assert.equal((await status()).resumeRequests,0)
  assert.equal(lab.calls.length,0)
  await lab.login()
  assert.equal((await lab.visit("/_omb/status")).status,403)
  lab.resumeStatus=502
  await lab.visit()
  const before=lab.calls.length
  assert.equal((await status()).resumeRequests,1)
  assert.equal(lab.calls.length,before)
  await lab.restart(91000)
  const waiting=await lab.visit()
  assert.equal(waiting.status,503)
  assert.equal(waiting.headers.get("refresh"),"5")
  await lab.visit()
  assert.equal((await status()).resumeRequests,1)
  await lab.restart(97000)
  lab.resumeStatus=202
  await lab.visit()
  const stats=await status()
  assert.equal(stats.resumeRequests,2)
  assert.equal(stats.resumeAccepted,1)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,2)
})

test("signed browser pairing releases only a verified cookie", async t=>{
  const lab=await fixture(t)
  lab.machine.state="idle"
  await lab.login()
  lab.readback={owner:"wrong@example.invalid"}
  const refused=await lab.visit("/",{redirect:"manual"})
  assert.equal(refused.status,503)
  assert.equal(refused.headers.get("set-cookie"),null)
  lab.readback={}
  const r=await lab.visit("/",{redirect:"manual"})
  assert.equal(r.status,303)
  assert.equal(r.headers.get("location"),"/")
  assert.equal(r.headers.get("set-cookie").split(";")[0],lab.session)
  assert.doesNotMatch(await r.text(),/omb_pair_/)
  const owner=await lab.send("/_omb/login",{method:"POST",body:"key="+key,
    headers:{origin,"content-type":"application/x-www-form-urlencoded"},redirect:"manual"})
  const cookie=owner.headers.get("set-cookie").split(";")[0]+"; "+lab.session
  const next=await lab.visit("/",{headers:{cookie}})
  assert.equal(await next.text(),"app:/")
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/pairing")).length,2)
})

test("the owner page preserves the browser's same-origin form POST before any wake",async t=>{
  const lab=await fixture(t)
  const prompt=await lab.send("/")
  assert.equal(prompt.status,401)
  assert.match(await prompt.text(),/<form method="post" action="\/_omb\/login">/)
  assert.equal(prompt.headers.get("referrer-policy"),"same-origin")
  for (const supplied of [null,"null","https://elsewhere.test"]) {
    const headers={"content-type":"application/x-www-form-urlencoded"}
    if (supplied!==null) headers.origin=supplied
    const rejected=await lab.send("/_omb/login",{method:"POST",body:"key="+key,headers,redirect:"manual"})
    assert.equal(rejected.status,403)
    assert.equal(rejected.headers.get("set-cookie"),null)
  }
  await lab.login()
  assert.equal(lab.calls.length,0)
})

test("frozen multi-chunk backup, lost stop reply and missed wake across restarts",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.stopStatus=502
  await lab.tick()
  const asleep=await lab.status()
  assert.equal(asleep.generation,1)
  assert.equal(asleep.stopRequests,1)
  assert.equal(asleep.wakeAt,lab.due-420000)
  assert.equal((await lab.visit("/_omb/export/1")).status,403)
  const head=await (await lab.admin("export/head")).json()
  assert.deepEqual(head,{generation:1,bytes:lab.data.length,sha256:lab.sha})
  assert.deepEqual(Buffer.from(await (await lab.admin("export/1")).arrayBuffer()),lab.data)
  await lab.restart(30000)
  await lab.tick()
  assert.equal((await lab.status()).resumeRequests,0)
  await lab.restart(370000)
  await lab.tick()
  await lab.tick()
  assert.equal((await lab.status()).resumeRequests,1)
  lab.machine.state="ready"
  await lab.tick()
  assert.equal(lab.lease,null)
  assert.equal((await lab.status()).stopRequests,1)
})

test("busy, refusal, corrupt bytes and stale freeze all prevent stop",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.refuse=true
  await lab.tick()
  assert.ok(!lab.calls.some(c=>c.path==="/_omb/prepare"))
  lab.refuse=false
  lab.corrupt=true
  await lab.tick()
  assert.equal(lab.lease,null)
  assert.equal((await lab.status()).generation,0)
  lab.corrupt=false
  lab.frozen=409
  await lab.tick()
  assert.equal((await lab.status()).generation,0)
  assert.equal(lab.lease,null)
  assert.equal((await lab.status()).stopRequests,0)
  assert.ok(!lab.calls.some(c=>c.path.endsWith("/stop")))
})

test("a visit during archive transfer cancels shutdown even on backup error",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  for (const corrupt of [true,false]){
    lab.corrupt=corrupt
    let finish, started
    const gate=new Promise(resolve=>finish=resolve)
    const transfer=new Promise(resolve=>started=resolve)
    lab.onArchive=async()=>{started();await gate}
    const tick=lab.tick()
    await transfer
    const visit=await lab.visit("/app")
    finish()
    await tick
    assert.equal(visit.status,503)
    assert.equal(lab.lease,null)
    assert.equal((await lab.status()).stopRequests,0)
    assert.equal((await lab.visit("/app")).status,200)
  }
})

test("private maintenance retains both generations across cutover and rejects stale pins",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.badAlarm=true
  await lab.restart()
  const previous=lab.data
  await lab.tick()
  const first=await (await lab.admin("export/head")).json()
  lab.data=Buffer.alloc(9000,7)
  await lab.tick()
  assert.equal(lab.parent,first.sha256)
  const head=await (await lab.admin("export/head")).json()
  assert.equal(head.generation,2)
  const pause=await lab.admin("pause",{})
  assert.equal(pause.status,200)
  const {pauseId}=await pause.json()
  const n=lab.calls.length
  assert.equal((await lab.visit("/app")).status,503)
  assert.equal(lab.calls.length,n)
  const boatMachineId="bx_87654322"
  assert.notEqual((await lab.admin("activate",{...head,boatMachineId,pauseId})).status,200)
  lab.machine.id=boatMachineId
  await lab.restart()
  assert.notEqual((await lab.admin("activate",{...first,boatMachineId,pauseId})).status,200)
  assert.deepEqual(await (await lab.admin("activate",{...head,boatMachineId,pauseId})).json(),{paused:false,boatMachineId})
  assert.deepEqual(Buffer.from(await (await lab.admin("export/1")).arrayBuffer()),previous)
  assert.equal((await lab.status()).generation,2)
})

test("failed storage readback, excess size, clock skew and unconfirmed alarm prevent stopping", async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.badRead=true
  await lab.restart()
  await lab.tick()
  assert.equal((await lab.status()).generation,0)
  lab.badRead=false
  lab.badAlarm=true
  await lab.restart()
  lab.receipt={bytes:maxBytes+1}
  await lab.tick()
  assert.equal((await lab.status()).generation,0)
  lab.receipt={}
  await lab.tick()
  assert.equal((await lab.status()).generation,1)
  assert.equal(lab.lease,null)
  lab.power.at=Date.now()-40000
  await lab.tick().catch(()=>{})
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/sleep")).length,3)
  assert.equal((await lab.status()).stopRequests,0)
})

test("visit after dispatch wakes once, even with no next scheduled deadline",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.due=null
  let release,started
  const stop=new Promise(resolve=>started=resolve)
  const gate=new Promise(resolve=>release=resolve)
  lab.onStop=async()=>{started();await gate}
  const tick=lab.tick()
  await stop
  assert.equal((await lab.status()).wakeAt,null)
  const visit=await lab.visit("/app")
  release()
  await tick
  assert.equal(visit.status,503)
  await lab.restart()
  await lab.tick()
  await lab.tick()
  assert.equal((await lab.status()).resumeRequests,1)
  assert.equal((await lab.status()).stopRequests,1)
})

test("workerd alarm reconciles a committed stop with no browser or cron delivery",{timeout:12000},async t=>{
  const lab=await fixture(t)
  await lab.idle()
  const reconciled=new Promise(resolve=>lab.afterStop=resolve)
  await lab.tick()
  await reconciled
  const status=await lab.status()
  assert.equal(status.resumeRequests,0)
  assert.equal(status.wakeAt,lab.due-420000)
})

function fragmented(data) {
  let n=0
  return new ReadableStream({
    pull(controller) {
      if(n===data.length)return controller.close()
      const end=Math.min(n+17011,data.length)
      controller.enqueue(data.subarray(n,end))
      n=end
    },
  })
}

async function exported(lab,generation,expected) {
  const response=await lab.admin("export/"+generation)
  assert.equal(response.status,200)
  assert.equal(response.headers.get("content-length"),String(expected.length))
  const hash=createHash("sha256")
  for await (const chunk of response.body) hash.update(chunk)
  assert.equal(hash.digest("hex"),createHash("sha256").update(expected).digest("hex"))
}

for(const bytes of [pilotBytes-1,pilotBytes,pilotBytes+1,previousMaxBytes,previousMaxBytes+1,maxBytes-1,maxBytes]) {
  test("pilot and cap round-trip "+bytes+" encrypted bytes after restart",async t=>{
    const lab=await fixture(t,{metrics:true})
    lab.data=Buffer.alloc(bytes,23)
    lab.data[bytes-1]=79
    if(bytes===pilotBytes || bytes>previousMaxBytes)lab.stream=()=>fragmented(lab.data)
    await lab.idle()
    assert.notEqual(lab.power.nextDueAt,lab.due)
    const start=lab.calls.length
    await lab.tick()
    const requests=lab.calls.slice(start)
    const state=await lab.status()
    assert.equal(state.stopRequests,1)
    assert.equal(state.wakeAt,lab.due-420000)
    assert.equal(requests.filter(c=>c.method==="GET"&&c.path==="/_omb/archive").length,1)
    assert.ok(requests.length<50)
    assert.equal(Number(state.committed),Math.ceil(bytes/65536))
    assert.equal(JSON.parse(state.budget)[1],Math.ceil(bytes/65536))
    assert.ok(state.wasmBytes<4*1024*1024)
    await lab.restart()
    await exported(lab,1,lab.data)
    const after=await lab.status()
    assert.ok(after.wasmBytes<4*1024*1024)
    t.diagnostic(JSON.stringify({bytes,requests:requests.length,sqlite:state.dbBytes,backupWasm:state.wasmBytes,exportWasm:after.wasmBytes}))
  })
}

test("an interrupted large incremental backup preserves the old pin and retries after a restart",async t=>{
  const lab=await fixture(t,{metrics:true})
  await lab.idle()
  lab.badAlarm=true
  await lab.restart()
  const previous=lab.data
  await lab.tick()
  const pin=await (await lab.admin("export/head")).json()
  assert.equal(pin.generation,1)
  lab.data=Buffer.alloc(100*1024*1024,61)
  lab.stream=()=>fragmented(lab.data.subarray(0,previousMaxBytes+17))
  const before=lab.calls.length
  await lab.tick()
  assert.equal(lab.calls.slice(before).filter(c=>c.method==="GET"&&c.path==="/_omb/archive").length,1)
  assert.equal(lab.lease,null)
  assert.deepEqual(await (await lab.admin("export/head")).json(),pin)
  const interrupted=await lab.status()
  assert.equal(interrupted.stopRequests,0)
  assert.equal(Number(interrupted.committed),3)
  assert.equal(JSON.parse(interrupted.budget)[1],3+1600)
  lab.badAlarm=false
  lab.stream=()=>fragmented(lab.data)
  await lab.restart()
  await lab.tick()
  const retried=await lab.status()
  assert.equal(retried.generation,2)
  assert.equal(retried.stopRequests,1)
  assert.equal(Number(retried.committed),3+1600)
  assert.equal(JSON.parse(retried.budget)[1],3+3200)
  assert.equal(lab.parent,pin.sha256)
  await lab.restart()
  await exported(lab,1,previous)
  await exported(lab,2,lab.data)
})

test("refuse before download on empty or excessive receipt, insufficient storage or exhausted daily writes",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  // Only metadata is needed. A rejected transfer must never fetch its body.
  for(const [bytes,usedBytes,exhausted] of [[maxBytes+1,0,false],[0,0,false],[maxBytes,790_000_000,false],[pilotBytes,800_000_000,false],[pilotBytes,0,true]]) {
    Object.assign(lab,{receipt:{bytes},usedBytes,exhausted})
    await lab.restart()
    await lab.tick()
    assert.equal(lab.lease,null)
    assert.equal((await lab.status()).generation,0)
  }
  assert.equal(lab.calls.filter(c=>c.path==="/_omb/thaw").length,3)
  assert.ok(!lab.calls.some(c=>c.path==="/_omb/archive"||c.path.endsWith("/stop")))
})

test("short, trailing and corrupted pilot transfers reuse only uncommitted chunks",async t=>{
  const lab=await fixture(t,{metrics:true})
  await lab.idle()
  lab.badAlarm=true
  await lab.restart()
  const previous=lab.data
  await lab.tick()
  const pin=await (await lab.admin("export/head")).json()
  lab.data=Buffer.alloc(pilotBytes,57)
  let highWater
  for(const delta of [-1,1,0]){
    const body=Buffer.alloc(pilotBytes+delta,57)
    if(!delta)body[body.length-1]^=1
    lab.stream=()=>fragmented(body)
    await lab.tick()
    assert.equal(lab.lease,null)
    const state=await lab.status()
    assert.equal(state.generation,1)
    assert.equal(state.stopRequests,0)
    assert.deepEqual(await (await lab.admin("export/head")).json(),pin)
    assert.equal(Number(state.committed),3)
    highWater??=state.dbBytes
    assert.ok(state.dbBytes<highWater+1024*1024)
    await lab.restart()
  }
  lab.stream=null
  lab.badAlarm=false
  lab.missing="chunk/207"
  await lab.restart()
  await lab.tick()
  assert.equal((await lab.status()).generation,1)
  assert.equal(lab.lease,null)
  lab.missing=undefined
  await lab.restart()
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,1)
  assert.equal(lab.parent,pin.sha256)
  await exported(lab,1,previous)
  await exported(lab,2,lab.data)
  lab.badRead=true
  await lab.restart()
  assert.notEqual((await lab.admin("export/2")).status,200)
})

test("signed sleep consent moves, cancels or brings the power deadline too close",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  for (const delay of [180000,400000,535000]) {
    lab.due=Date.now()+delay
    await lab.tick()
    assert.ok(!lab.calls.some(c=>c.path==="/_omb/prepare"||c.path.endsWith("/stop")))
  }
  lab.due=lab.power.nextDueAt+3600000
  await lab.tick()
  assert.equal((await lab.status()).wakeAt,lab.due-420000)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/sleep")&&c.method==="POST").length,4)
})


test("legacy lease pins stay readable before and after the first streamed generation",async t=>{
  const lab=await fixture(t)
  const data=Buffer.alloc(512,41)
  const sha256=createHash("sha256").update(data).digest("hex")
  lab.legacy={generation:1,lease:"a".repeat(32),bytes:data.length,sha256,expiresAt:1}
  await lab.restart()
  await lab.idle()
  await exported(lab,1,data)
  await lab.tick()
  assert.equal(lab.parent,sha256)
  assert.equal((await lab.status()).stopRequests,1)
  await lab.restart()
  await exported(lab,1,data)
  await exported(lab,2,lab.data)
})

for(const status of [200,502])test("cold recovery probes independently and holds a "+status+" start for five minutes",async t=>{
  const lab=await fixture(t)
  lab.commandStatus=status===200?undefined:status
  const count=path=>lab.calls.filter(c=>c.path.endsWith(path)).length
  await lab.login()
  await lab.visit()
  lab.machine.state="idle"
  lab.health={}
  await lab.restart(60000)
  await lab.tick()
  assert.equal(count("/commands"),1)
  await lab.restart(174000)
  const waiting=await lab.visit("/app")
  assert.equal(waiting.status,503)
  assert.equal(waiting.headers.get("refresh"),"5")
  await lab.restart(350000)
  await lab.tick()
  assert.equal(count("/commands"),1)
  assert.equal(count("/api/health"),3)
  assert.equal(count("/app"),0)
  assert.equal(count("/api/cloud/power"),0)
  await lab.restart(365000)
  await lab.tick()
  assert.equal(count("/commands"),2)
  lab.health={app:"openmausbot"}
  await lab.restart(410000)
  await lab.tick()
  assert.equal(count("/api/cloud/power"),1)
  assert.equal(await (await lab.visit("/app")).text(),"app:/app")
  assert.equal(count("/resume"),1)
})

test("rejected start retries in a minute and the automatic wait ends after seven minutes",async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.machine.state="ready"
  lab.health={}
  lab.commandStatus=409
  await lab.visit()
  await lab.restart(61000)
  await lab.tick()
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/commands")).length,2)
  await lab.restart(421000)
  const expired=await lab.visit()
  assert.equal(expired.status,503)
  assert.equal(expired.headers.get("refresh"),null)
  assert.ok(!lab.calls.some(c=>c.path==="/"))
})

test("a fresh deadline just outside the wake and stop budget permits sleep",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.due=Date.now()+540000
  await lab.tick()
  const state=await lab.status()
  assert.equal(state.wakeAt,lab.due-420000)
  assert.equal(state.stopRequests,1)
})

const replacement="bx_87654322"
async function maintenance(t,options) {
  const lab=await fixture(t,options)
  await lab.idle()
  lab.badAlarm=true
  await lab.restart()
  await lab.tick()
  const {generation,sha256}=await (await lab.admin("export/head")).json()
  const auth={authorization:"Bearer "+bindings.EXPORT_KEY}
  lab.activationReceipt=(pauseId=lab.pauseId)=>({generation,sha256,boatMachineId:lab.machine.id,pauseId})
  lab.pause=()=>lab.send("/_omb/pause",{method:"POST",headers:auth})
  lab.beginPause=async()=>{
    const reply=await lab.pause()
    assert.equal(reply.status,200)
    assert.equal(reply.headers.get("cache-control"),"no-store")
    const body=await reply.json()
    assert.deepEqual(body,{paused:true,pauseId:body.pauseId})
    assert.match(body.pauseId,/^[0-9a-f]{32}$/)
    assert.notEqual(body.pauseId,lab.pauseId)
    lab.pauseId=body.pauseId
    return body.pauseId
  }
  lab.activate=(changes={})=>lab.admin("activate",{generation,sha256,boatMachineId:lab.machine.id,pauseId:lab.pauseId,...changes})
  lab.replace=async()=>{
    await lab.beginPause()
    lab.machine.id=replacement
    await lab.restart()
  }
  return lab
}

test("wake receipts stop at a mismatched, draining or paused binding",async t=>{
  const lab=await fixture(t,{probeAlarm:true})
  await lab.idle()
  lab.calls.length=0
  const alarm=await lab.alarm()
  lab.machine.id=replacement
  await lab.restart()
  const request=wokeRequest()
  const refuse=async requests=>{
    const reply=await lab.send(wokePath,request)
    assert.equal(reply.status,409)
    assert.equal(reply.headers.get("cache-control"),"no-store")
    assert.equal(await reply.text(),"")
    assert.deepEqual(await lab.wakeStats(),{requests,writes:0})
    assert.equal(await lab.alarm(),alarm)
  }
  await refuse(1)
  lab.machine.id=bindings.BOAT_MACHINE_ID
  lab.legacyPause="draining"
  await lab.restart()
  const draining=await lab.status()
  assert.equal(draining.paused,true)
  await refuse(1)
  assert.deepEqual(await lab.status(),draining)
  assert.equal((await lab.admin("pause",{})).status,200)
  const paused=await lab.status()
  assert.ok(paused.pauseId)
  await refuse(2)
  assert.deepEqual(await lab.status(),paused)
  assert.deepEqual(lab.calls,[])
})

test("wake receipts preserve pause and do not transfer a prior binding's observation", async t=>{
  const lab=await maintenance(t,{probeAlarm:true})
  lab.calls.length=0
  const stamp=Math.floor(Date.now()/1000)-3
  const prior=wokeRequest({signedAt:stamp})
  assert.equal((await lab.send(wokePath,prior)).status,204)
  const previous=(await lab.status()).lastHomeWake
  const newer=wokeRequest({signedAt:stamp+1,nonce:"a".repeat(24)})
  await lab.replace()
  const paused=await lab.status()
  const alarm=await lab.alarm()
  assert.equal(paused.paused,true)
  assert.deepEqual(paused.lastHomeWake,previous)
  assert.equal((await lab.send(wokePath,newer)).status,409)
  assert.deepEqual(await lab.wakeStats(),{requests:1,writes:0})
  assert.deepEqual(await lab.status(),paused)
  assert.equal(await lab.alarm(),alarm)
  assert.equal((await lab.activate()).status,200)
  const active=await lab.status()
  assert.equal(active.lastHomeWake,undefined)
  assert.equal((await lab.send(wokePath,prior)).status,204)
  assert.deepEqual(await lab.status(),active)
  assert.deepEqual(lab.calls,[])
})

test("a legacy wake receipt stays readable and its redelivery cannot cross replacement",async t=>{
  const lab=await maintenance(t)
  lab.calls.length=0
  const now=Date.now()
  const stamp=Math.floor(now/1000)
  lab.oldWake={
    home_id:bindings.OMB_CLOUD_MACHINE_ID,boat_id:bindings.BOAT_MACHINE_ID,
    signed_at:stamp,woke_at:now-10,received_at:now,
  }
  await lab.replace()
  lab.oldWake=undefined
  assert.deepEqual((await lab.status()).lastHomeWake,{wokeAt:now-10,receivedAt:now})
  assert.equal((await lab.activate()).status,200)
  const replay=wokeRequest({signedAt:stamp,wokeAt:now-10})
  assert.equal((await lab.send(wokePath,replay)).status,204)
  assert.equal((await lab.status()).lastHomeWake,undefined)
  const distinct=wokeRequest({signedAt:stamp-1,wokeAt:now})
  assert.equal((await lab.send(wokePath,distinct)).status,204)
  assert.equal((await lab.send(wokePath,replay)).status,204)
  assert.equal((await lab.status()).lastHomeWake.wokeAt,now)
  assert.deepEqual(await lab.wakeStats(),{requests:3,writes:1})
  assert.deepEqual(lab.calls,[])
})

for (const delta of [0,-5]) {
  test("a new binding records a distinct wake receipt even when its signed clock moves by "+delta+" seconds",async t=>{
    const lab=await maintenance(t)
    lab.calls.length=0
    const now=Date.now()
    const stamp=Math.floor(now/1000)-1
    const prior=wokeRequest({wokeAt:now,signedAt:stamp})
    const earlier=wokeRequest({wokeAt:now-1000,signedAt:stamp-1})
    for (const request of [earlier,prior]) assert.equal((await lab.send(wokePath,request)).status,204)
    await lab.replace()
    assert.equal((await lab.activate()).status,200)
    const distinct=wokeRequest({wokeAt:now,signedAt:stamp+delta})
    assert.equal((await lab.send(wokePath,distinct)).status,204)
    const receipt=(await lab.status()).lastHomeWake
    assert.equal(receipt.wokeAt,now)
    for (const request of [prior,earlier,distinct]) {
      assert.equal((await lab.send(wokePath,request)).status,204)
      assert.deepEqual((await lab.status()).lastHomeWake,receipt)
    }
    assert.deepEqual(await lab.wakeStats(),{requests:4,writes:1})
    assert.deepEqual(lab.calls,[])
  })
}

test("a lost activation receipt survives a newer backup without replaying the old write",async t=>{
  const lab=await maintenance(t)
  lab.loseReply=true
  await lab.replace()
  assert.equal((await lab.activate()).status,503)
  lab.loseReply=false
  await lab.tick()
  await lab.restart()
  const advanced=await lab.status()
  assert.equal(advanced.generation,2)
  assert.deepEqual(advanced.lastActivation,lab.activationReceipt())
  assert.notEqual((await lab.activate()).status,200)
  await lab.beginPause()
  assert.equal((await lab.status()).lastActivation,null)
})

test("status identifies the initial target before any visit without binding or waking",async t=>{
  const lab=await fixture(t)
  lab.noWrites=true
  await lab.restart()
  const response=await lab.admin("status")
  assert.equal(response.status,200)
  assert.equal(response.headers.get("cache-control"),"no-store")
  assert.deepEqual(await response.json(),{
    boatMachineId:bindings.BOAT_MACHINE_ID,paused:false,generation:0,wakeAt:null,
    lastActivation:null,lastResumeHttpStatus:null,
    resumeRequests:0,resumeAccepted:0,stopRequests:0,
  })
  lab.noWrites=false
  lab.machine.id=replacement
  await lab.restart()
  assert.equal((await lab.status()).boatMachineId,replacement)
  await lab.login()
  assert.equal((await lab.visit("/_omb/status")).status,403)
  assert.equal(lab.calls.length,0)
})

test("status follows the committed binding across deployment and activation",async t=>{
  const lab=await maintenance(t)
  const before=await lab.status()
  assert.equal(before.boatMachineId,bindings.BOAT_MACHINE_ID)
  const n=lab.calls.length
  await lab.replace()
  assert.deepEqual(await lab.status(),{...before,paused:true,pauseId:lab.pauseId})
  const reply=await lab.activate()
  assert.equal(reply.status,200)
  assert.deepEqual(await reply.json(),{paused:false,boatMachineId:replacement})
  assert.deepEqual(await lab.status(),{...before,boatMachineId:replacement,lastActivation:lab.activationReceipt()})
  assert.equal(lab.calls.length,n)
})

test("the current pause ID is restricted to authenticated status on the primary origin",async t=>{
  const lab=await maintenance(t,{bookmarkOrigin:bookmark})
  const alias=await lab.login(bookmark)
  const pauseId=await lab.beginPause()
  const calls=lab.calls.length
  lab.noWrites=true
  await lab.restart()

  const status=await lab.admin("status")
  assert.equal(status.status,200)
  assert.equal(status.headers.get("cache-control"),"no-store")
  assert.equal((await status.json()).pauseId,pauseId)
  const auth={authorization:"Bearer "+bindings.EXPORT_KEY}
  // Finish reading each refusal before starting the next workerd request.
  const checkDenied=async request=>{
    const response=await request
    assert.equal(response.status,403)
    assert.ok(!(await response.text()).includes(pauseId))
  }
  await checkDenied(lab.send("/_omb/status"))
  await checkDenied(lab.visit("/_omb/status"))
  await checkDenied(lab.send("/_omb/status",{headers:auth},bookmark))
  await checkDenied(alias("/_omb/status"))
  await checkDenied(lab.send("/_omb/status",{headers:{...auth,origin}}))
  await checkDenied(lab.send("/_omb/status?probe=1",{headers:auth}))
  await checkDenied(lab.send("/_omb/status",{headers:auth},"https://other.invalid"))
  await checkDenied(lab.send("/_omb/status",{headers:auth},"https://status.invalid"))
  assert.ok(!(await (await lab.send("/",{},bookmark)).text()).includes(pauseId))
  assert.ok(!(await (await lab.send()).text()).includes(pauseId))
  assert.equal((await lab.status()).pauseId,pauseId)
  assert.equal(lab.calls.length,calls)
})

test("paused cron is a no-op before and after the replacement bindings arrive",async t=>{
  const lab=await maintenance(t,{probeAlarm:true})
  const before=await lab.status()
  const alarm=await lab.alarm()
  assert.ok(alarm>Date.now())
  const n=lab.calls.length
  await lab.beginPause()
  lab.noWrites=true
  const outcomes=[]
  for(const id of [bindings.BOAT_MACHINE_ID,replacement]){
    lab.machine.id=id
    await lab.restart(id===replacement ? 300_000 : 0)
    for(let i=0;i<2;i++)outcomes.push((await lab.tick()).outcome)
    const refused=await lab.visit("/app")
    assert.equal(refused.status,503)
    assert.equal(refused.headers.get("refresh"),null)
    assert.deepEqual(await lab.status(),{...before,paused:true,pauseId:lab.pauseId})
    assert.equal(await lab.alarm(),alarm)
    assert.equal(lab.calls.length,n)
  }
  lab.machine.id="malformed"
  await lab.restart()
  assert.equal((await lab.tick()).outcome,"exception")
  lab.machine.id=replacement
  lab.failPauseRead=true
  await lab.restart()
  assert.equal((await lab.tick()).outcome,"exception")
  lab.failPauseRead=false
  lab.noWrites=false
  await lab.restart()
  assert.equal((await lab.activate()).status,200)
  assert.deepEqual(await lab.status(),{...before,boatMachineId:replacement,lastActivation:lab.activationReceipt()})
  assert.deepEqual(outcomes,["ok","ok","ok","ok"])
})

test("a delivered workerd alarm completes during a confirmed replacement pause",{timeout:8000},async t=>{
  const lab=await maintenance(t,{probeAlarm:true})
  const before=await lab.status()
  const n=lab.calls.length
  await lab.replace()
  lab.noWrites=true
  await lab.restart()
  const completed=new Promise(resolve=>lab.onAlarm=resolve)
  await lab.alarm("POST")
  assert.equal(await completed,true)
  assert.equal(await lab.alarm(),null)
  assert.deepEqual(await lab.status(),{...before,paused:true,pauseId:lab.pauseId})
  assert.equal(lab.calls.length,n)
})

test("an unpaused provider refusal and replacement mismatch still fail cron",async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.resumeStatus=403
  assert.equal((await lab.visit("/app")).status,503)
  assert.equal((await lab.status()).lastResumeHttpStatus,403)
  lab.resumeStatus=429
  assert.equal((await lab.tick()).outcome,"exception")
  assert.equal((await lab.status()).lastResumeHttpStatus,429)
  const n=lab.calls.length
  lab.machine.id=replacement
  await lab.restart()
  assert.equal((await lab.tick()).outcome,"exception")
  assert.equal(lab.calls.length,n)
})

test("activation retries confirm the same success after a lost response and eviction without writes",async t=>{
  const lab=await maintenance(t)
  lab.loseReply=true
  await lab.replace()
  assert.equal((await lab.activate()).status,503)
  const committed=await lab.status()
  assert.equal(committed.boatMachineId,replacement)
  assert.equal(Object.hasOwn(committed,"pauseId"),false)
  assert.deepEqual(committed.lastActivation,lab.activationReceipt())
  const n=lab.calls.length
  lab.loseReply=false
  lab.noWrites=true
  await lab.restart()
  for(let i=0;i<2;i++){
    const response=await lab.activate()
    assert.equal(response.status,200)
    assert.deepEqual(await response.json(),{paused:false,boatMachineId:replacement})
  }
  assert.deepEqual(await lab.status(),committed)
  assert.equal(lab.calls.length,n)
})

test("activation rejects an unrecorded success, wrong pin, wrong machine and superseded head",async t=>{
  const lab=await maintenance(t)
  assert.notEqual((await lab.activate({pauseId:"e".repeat(32)})).status,200)
  await lab.replace()
  const wrong=[
    {pauseId:undefined},
    {pauseId:null},
    {pauseId:"e".repeat(32)},
    {boatMachineId:bindings.BOAT_MACHINE_ID},
    {generation:0},
    {generation:2},
    {sha256:"0".repeat(64)},
    {bytes:1},
    {unexpected:"value"},
  ]
  for(const body of wrong)assert.notEqual((await lab.activate(body)).status,200)
  assert.equal((await lab.status()).paused,true)
  assert.equal((await lab.activate()).status,200)
  for(const body of wrong)assert.notEqual((await lab.activate(body)).status,200)
  assert.equal((await lab.status()).paused,false)
  await lab.tick()
  assert.equal((await lab.status()).generation,2)
  assert.notEqual((await lab.activate()).status,200)
  const {generation,sha256}=await (await lab.admin("export/head")).json()
  assert.notEqual((await lab.activate({generation,sha256})).status,200)
  lab.machine.id=bindings.BOAT_MACHINE_ID
  await lab.restart()
  assert.notEqual((await lab.admin("status")).status,200)
  assert.notEqual((await lab.activate({generation,sha256})).status,200)
  await lab.beginPause()
  assert.notEqual((await lab.activate({generation,sha256})).status,200)
  assert.equal((await lab.status()).boatMachineId,replacement)
})

test("a delayed replacement activation cannot clear a newer pause without its ID",async t=>{
  const lab=await maintenance(t)
  let arms=0
  lab.armGate=()=>{arms++}
  await lab.replace()
  const prior=lab.pauseId
  assert.equal((await lab.status()).pauseId,prior)
  await lab.beginPause()
  await lab.restart()
  const paused=await lab.status()
  assert.equal(paused.paused,true)
  assert.equal(paused.boatMachineId,bindings.BOAT_MACHINE_ID)
  assert.equal(paused.pauseId,lab.pauseId)
  assert.notEqual(paused.pauseId,prior)
  const calls=lab.calls.length
  for(const pauseId of [prior,"e".repeat(32),"",undefined,null]) {
    const response=await lab.activate({pauseId})
    const after=await lab.status()
    assert.deepEqual({
      accepted:response.status===200, paused:after.paused, switched:after.boatMachineId===replacement, arms,
    },{accepted:false,paused:true,switched:false,arms:0},pauseId===undefined?"missing pauseId":"invalid pauseId")
    assert.deepEqual(after,paused)
  }
  assert.equal((await lab.activate()).status,200)
  assert.notEqual((await lab.activate({pauseId:prior})).status,200)
  assert.equal((await lab.activate()).status,200)
  assert.equal(arms,1)
  assert.equal(lab.calls.length,calls)
  const {pauseId,...activated}=paused
  assert.equal(pauseId,lab.pauseId)
  assert.deepEqual(await lab.status(),{...activated,paused:false,boatMachineId:replacement,lastActivation:lab.activationReceipt()})
})

test("legacy activation receipts keep status available without authorizing a retry",async t=>{
  const lab=await maintenance(t)
  await lab.replace()
  assert.equal((await lab.activate()).status,200)
  const before=await lab.status()
  assert.deepEqual(before.lastActivation,lab.activationReceipt())
  for (const pauseId of [undefined,null]) {
    lab.oldActivation={...lab.activationReceipt(),bytes:null,pauseId}
    await lab.restart()
    assert.deepEqual(await lab.status(),{...before,lastActivation:null})
    assert.notEqual((await lab.activate({pauseId})).status,200)
    assert.notEqual((await lab.activate()).status,200)
    assert.equal((await lab.admin("export/head")).status,200)
  }
  lab.oldActivation=undefined
  await lab.beginPause()
  assert.equal((await lab.activate()).status,200)
  assert.deepEqual((await lab.status()).lastActivation,lab.activationReceipt())
})

test("legacy pause markers require a fresh pause before replacement activation",async t=>{
  const lab=await maintenance(t)
  lab.machine.id=replacement
  for(const marker of ["yes","draining","a".repeat(31),"A".repeat(32),"g".repeat(32)]) {
    lab.legacyPause=marker
    await lab.restart()
    assert.equal((await lab.tick()).outcome,"exception")
    assert.notEqual((await lab.activate()).status,200)
    assert.notEqual((await lab.activate({pauseId:marker})).status,200)
    const status=await lab.status()
    assert.equal(status.paused,true)
    assert.equal(Object.hasOwn(status,"pauseId"),false)
  }
  lab.legacyPause=undefined
  await lab.beginPause()
  await lab.restart()
  assert.equal((await lab.activate()).status,200)
})

test("a lost pause reply can be recovered before cancelling maintenance on the original machine",async t=>{
  const lab=await maintenance(t)
  const before=await lab.status()
  await lab.pause()
  await lab.restart()
  const interrupted=await lab.status()
  assert.match(interrupted.pauseId,/^[0-9a-f]{32}$/)
  assert.deepEqual(interrupted,{...before,paused:true,pauseId:interrupted.pauseId})
  await lab.beginPause()
  assert.notEqual(lab.pauseId,interrupted.pauseId)
  assert.notEqual((await lab.activate({pauseId:undefined})).status,200)
  assert.deepEqual(await lab.status(),{...before,paused:true,pauseId:lab.pauseId})
  assert.equal((await lab.activate()).status,200)
  assert.deepEqual(await lab.status(),{...before,lastActivation:lab.activationReceipt()})
})

test("a new pause blocks prior activation retries and allows an explicit same-machine rollback",async t=>{
  const lab=await maintenance(t)
  const original=await lab.status()
  await lab.replace()
  assert.equal((await lab.activate()).status,200)
  const first=await (await lab.pause()).json()
  assert.equal(first.paused,true)
  assert.notEqual((await lab.activate()).status,200)
  const second=await (await lab.pause()).json()
  assert.notEqual((await lab.activate({pauseId:first.pauseId})).status,200)
  assert.equal((await lab.status()).paused,true)
  assert.equal((await lab.activate({pauseId:second.pauseId})).status,200)
  assert.notEqual((await lab.activate()).status,200)
  assert.equal((await lab.activate({pauseId:second.pauseId})).status,200)
  assert.deepEqual(await lab.status(),{...original,boatMachineId:replacement,lastActivation:lab.activationReceipt(second.pauseId)})
})

test("a failed activation transaction leaves the original binding paused through restart",async t=>{
  const lab=await maintenance(t)
  lab.failCommit=true
  await lab.replace()
  assert.notEqual((await lab.activate()).status,200)
  lab.failCommit=false
  await lab.restart()
  const status=await lab.status()
  assert.equal(status.paused,true)
  assert.equal(status.pauseId,lab.pauseId)
  assert.equal(status.boatMachineId,bindings.BOAT_MACHINE_ID)
  assert.equal((await lab.activate()).status,200)
  assert.equal((await lab.status()).boatMachineId,replacement)
})

test("pause during activation cancels the pending cutover and rejects competing activations",{timeout:8000},async t=>{
  const lab=await maintenance(t)
  let enter,release
  const arming=new Promise(resolve=>enter=resolve)
  const gate=new Promise(resolve=>release=resolve)
  lab.armGate=()=>{enter();return gate}
  await lab.replace()
  const pending=lab.activate()
  await arming
  try {
    assert.equal((await lab.status()).boatMachineId,bindings.BOAT_MACHINE_ID)
    assert.notEqual((await lab.activate()).status,200)
    assert.equal((await lab.pause()).status,409)
    assert.equal(Object.hasOwn(await lab.status(),"pauseId"),false)
    assert.equal((await lab.tick()).outcome,"exception")
  } finally { release() }
  assert.notEqual((await pending).status,200)
  assert.equal((await lab.status()).paused,true)
  assert.notEqual((await lab.activate()).status,200)
  const interrupted=lab.pauseId
  await lab.beginPause()
  assert.notEqual((await lab.activate({pauseId:interrupted})).status,200)
  assert.equal((await lab.activate()).status,200)
})

test("an alarm failure or a head changed during arming leaves maintenance closed",async t=>{
  const lab=await maintenance(t)
  lab.noWrites=true
  await lab.replace()
  assert.notEqual((await lab.activate()).status,200)
  assert.equal((await lab.status()).paused,true)
  lab.noWrites=false
  lab.changeHead=true
  await lab.restart()
  assert.notEqual((await lab.activate()).status,200)
  const state=await lab.status()
  assert.equal(state.generation,2)
  assert.equal(state.paused,true)
  assert.equal(state.boatMachineId,bindings.BOAT_MACHINE_ID)
})

// Native requests use the stock server's JSON contracts, never an owner cookie.
const invitation={id:"test-offer",code:"7KQ2-M9XD-H4TP",credential:"omb_pair_"+Buffer.alloc(32,5).toString("base64url")}
const phoneToken="omb_sess_"+Buffer.alloc(32,6).toString("base64url")
const desktopId="4dd66937-baa6-4d4a-9b06-e32760b88c9d"
const environmentId="1584068f-46a9-4bf8-827a-f8ede7136980"
const desktopCookie="omb_session_8799_1584068f46a9=omb_sess_"+Buffer.alloc(32,8).toString("base64url")
const desktopSet=desktopCookie+"; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600; Secure"
const windows={code:invitation.code,label:"OpenMausBot desktop",cookie:true,attemptId:"desktop-retry"}
const desktopPost=payload=>jsonPost(payload,{origin:bookmark,"sec-fetch-site":"same-origin"})
const desktopRead={headers:{cookie:desktopCookie+"; unrelated=hidden"}}
const streamTicket="omb_tick_"+Buffer.alloc(24,7).toString("base64url")
const phoneHeaders={authorization:"Bearer "+phoneToken}
const discovery="/.well-known/openmausbot/environment"
const byQr={credential:invitation.credential,deviceName:"Android",platform:"android",pairRequestId:"fixture-retry"}
const byCode={code:"7kq2m9xdh4tp",label:"Android",attemptId:"fixture-code"}
const jsonPost=(input,headers={})=>({method:"POST",body:JSON.stringify(input),headers:{"content-type":"application/json; charset=utf-8",...headers}})

async function phoneFixture(t,{ownerProfile=false,probeAlarm=false}={}) {
  const lab=await fixture(t,{bookmarkOrigin:bookmark,metrics:ownerProfile,probeAlarm})
  lab.machine.state="idle"
  const browser=await lab.login(bookmark)
  lab.owner=browser
  lab.open=async()=>{
    const r=await browser("/api/auth/pairing",jsonPost({scopes:["admin","client"]},{origin:bookmark}))
    assert.equal(r.status,200)
    assert.equal((await r.json()).credential,invitation.credential)
  }
  lab.mobile=(path,opts={})=>lab.send(path,opts,bookmark)
  lab.phone=async(req,path,body)=>{
    if(path===discovery && req.headers.get("cookie")==="_port_auth=synthetic-port" && !req.headers.has("authorization")){
      assert.equal(req.headers.get("cookie"),"_port_auth=synthetic-port")
      return Response.json(lab.descriptor ?? {environmentId:"fixture",label:"private",platform:"linux",version:"1.2.3",
        capabilities:{remoteSessions:true,jobs:true,cloudHome:true,selfUpdate:"operator",ignored:"private"}})
    }
    if (path==="/api/auth/pairing" && req.method==="POST") {
      assert.match(req.headers.get("cookie"),/app=active/)
      lab.inviteRequest=JSON.parse(body)
      if (lab.refuseOffer) return Response.json({error:"private denial"},{status:403})
      const inviteUrl=lab.inviteUrl ?? "openmausbot://pair?address="+encodeURIComponent(bookmark)+"&token="+invitation.credential+"&name=Fixture"
      return Response.json({...invitation,url:bookmark+"/pair#code="+invitation.code,inviteUrl,expiresAt:Date.now()+600000})
    }
    if(req.method==="DELETE" && path.startsWith("/api/auth/"))return Response.json({ok:true})
    if (path==="/api/pair"||path==="/api/auth/pair"){
      if (JSON.parse(body).browser===true) return
      assert.equal(req.headers.get("cookie"),"_port_auth=synthetic-port")
      assert.equal(req.headers.get("authorization"),null)
      assert.deepEqual(JSON.parse(body),lab.expectedPair ?? (path==="/api/pair"?byQr:byCode))
      lab.pairAgent=req.headers.get("user-agent")
      if(lab.onPair)await lab.onPair()
      if (lab.pairStatus)return Response.json({code:"pairing_code_wrong"},{status:lab.pairStatus})
      if (lab.expectedPair?.cookie) {
        assert.equal(req.headers.get("origin"),boat)
        const session=lab.desktopIdentity ?? {id:"computer",expiresAt:Date.now()+3600000}
        return Response.json({session},{headers:{"set-cookie":lab.desktopCookie ?? desktopSet}})
      }
      const details=path==="/api/pair"? {device:{id:"phone"},serverName:"Fixture"}:
        {session:{id:"phone",expiresAt:Date.now()+3600000},environment:{environmentId:"fixture"}}
      return Response.json({token:phoneToken,...details},{headers:{"set-cookie":"app=must-not-be-sent"}})
    }
    const cookies=req.headers.get("cookie").split(";").map(v=>v.trim())
    if (cookies.findLast(v=>v.startsWith(desktopCookie.split("=")[0]+"="))===desktopCookie) {
      assert.deepEqual(cookies.sort(),[desktopCookie,"_port_auth=synthetic-port",
        ...["app=active","unrelated=hidden"].filter(v=>ownerProfile && cookies.includes(v))].sort())
      // These authenticated reads reset stock cloud-power's activity clock
      // unless Home receives the background marker.
      if (ownerProfile && [sessionPath,inboxPath].includes(path) && req.headers.get("x-omb-background")!=="1") {
        lab.power={...lab.power,lastActivityAt:Date.now()}
      }
      const reply=await lab.desktopReply?.(req,path,body)
      if (reply) return reply
      if (path==="/api/auth/session") return Response.json({kind:"session",id:"computer"},{status:lab.expired?401:200})
      if (path==="/api/auth/logout") return Response.json({ok:true})
      if (path==="/") return new Response("<!doctype html><html><head><title>Home</title></head><body>Home</body></html>",{headers:{"content-type":"text/html; charset=utf-8"}})
      return Response.json({path})
    }
    if (req.headers.get("authorization")===phoneHeaders.authorization) {
      assert.equal(req.headers.get("cookie"),"_port_auth=synthetic-port")
      assert.equal(req.headers.get("x-openmausbot-companion"),null)
      if(path==="/api/auth/stream-ticket")return Response.json({ticket:streamTicket,expiresAt:Date.now()+300000})
      if(path==="/api/auth/session" && lab.expired)return Response.json({code:"session_expired"},{status:401})
      return Response.json({path,body},{headers:{"set-cookie":"app=hidden"}})
    }
    if(path==="/api/events")return new Response("data: live\n\n",{headers:{"content-type":"text/event-stream"}})
  }
  return lab
}

test("desktop link loads without a session, while unknown and mixed sign-ins cannot wake Boat",async t=>{
  const lab=await phoneFixture(t)
  const before=lab.calls.length
  const page=await lab.mobile("/pair")
  assert.equal(page.status,200)
  const text=await page.text()
  for (const tag of ["style","script"]) {
    const content=text.split("<"+tag+">")[1].split("</"+tag+">")[0]
    const digest=createHash("sha256").update(content).digest("base64")
    assert.ok(page.headers.get("content-security-policy").includes("sha256-"+digest))
  }
  assert.match(text,/history.replaceState/)
  assert.doesNotMatch(text,/omb_sess_|omb_pair_|__Host-omb-edge/)
  assert.equal((await lab.send("/pair")).status,403)
  assert.equal((await lab.mobile("/pair?code=anything")).status,403)
  assert.equal((await lab.mobile("/api/auth/pair",desktopPost(windows))).status,401)
  assert.equal((await lab.mobile("/api/bots",desktopRead)).status,403)
  const expiredOwner=await lab.mobile("/",{headers:{cookie:lab.session}})
  assert.equal(expiredOwner.status,401)
  assert.match(await expiredOwner.text(),/Owner key/)
  assert.equal(lab.calls.length,before)
  await lab.open()
  const opened=lab.calls.length
  for (const headers of [{origin:"null"},{origin:origin},{origin:bookmark,"sec-fetch-site":"cross-site"},
      {origin:bookmark,...phoneHeaders},{origin:bookmark,"content-encoding":"gzip"}]) {
    assert.equal((await lab.mobile("/api/auth/pair",jsonPost(windows,headers))).status,403)
  }
  for (const invalid of [{...windows,browser:true},{...windows,cookie:false},{...windows,code:"invalid"}]) {
    assert.equal((await lab.mobile("/api/auth/pair",desktopPost(invalid))).status,401)
  }
  assert.equal(lab.calls.length,opened)
})

test("desktop uses only Home's scoped cookie, survives reload and revokes before another wake",async t=>{
  const lab=await phoneFixture(t)
  await lab.open()
  lab.expectedPair=windows
  const redeem=()=>lab.mobile("/api/auth/pair",desktopPost(windows))
  for (let n=0;n<2;n++) {
    const response=await redeem()
    assert.equal(response.status,200)
    assert.equal(response.headers.get("set-cookie"),desktopSet)
    assert.equal((await response.json()).token,undefined)
  }
  await lab.restart()
  const session=await lab.mobile("/api/auth/session",desktopRead)
  assert.equal((await session.json()).id,"computer")
  const home=await lab.mobile("/",{...desktopRead,redirect:"manual"})
  assert.equal(home.status,200)
  assert.match(await home.text(),/Create computer link/)
  const before=lab.calls.length
  assert.equal((await lab.mobile("/api/auth/pair",desktopPost({...windows,attemptId:"another-try"}))).status,401)
  assert.equal((await lab.mobile("/api/auth/pair",jsonPost({...windows,cookie:false}))).status,401)
  for(const path of ["/_omb/status","/_omb/android","/api/cloud/pairing","/api/pair","/api/auth/pair"]) {
    assert.equal((await lab.mobile(path,desktopRead)).status,403)
  }
  for (const headers of [{cookie:desktopCookie+"; "+desktopCookie},{cookie:desktopCookie.replace("1584068f46a9","a584068f46a9")},
      {cookie:desktopCookie,authorization:"Bearer bogus"},{cookie:desktopCookie,origin:"https://other.example.com"},
      {authorization:"Bearer "+desktopCookie.split("=")[1]}]) {
    assert.equal((await lab.mobile("/api/bots",{headers})).status,403)
  }
  assert.equal((await lab.send("/api/bots",desktopRead)).status,403)
  assert.equal(lab.calls.length,before)
  const del=await lab.owner("/api/auth/sessions/computer",{method:"DELETE",headers:{origin:bookmark}})
  assert.equal(del.status,200)
  const after=lab.calls.length
  assert.equal((await lab.mobile("/",desktopRead)).status,401)
  assert.equal((await redeem()).status,401)
  assert.equal(lab.calls.length,after)
})

test("desktop rejects invalid cookies and honours cancellation while waiting for Home",async t=>{
  const lab=await phoneFixture(t)
  await lab.open()
  lab.expectedPair=windows
  const redeem=()=>lab.mobile("/api/auth/pair",desktopPost(windows))
  for (const invalid of [desktopSet.replace("; Secure",""),desktopSet+"; Domain=example.com",desktopSet.replace("omb_session_","other_")]) {
    lab.desktopCookie=invalid
    const response=await redeem()
    assert.equal(response.ok,false)
    assert.equal(response.headers.get("set-cookie"),null)
    assert.equal((await lab.mobile("/api/bots",desktopRead)).status,403)
  }
  lab.desktopCookie=null
  lab.onPair=async()=>lab.owner("/api/auth/pairing/test-offer",{method:"DELETE",headers:{origin:bookmark}})
  const cancelled=await redeem()
  assert.equal(cancelled.status,401)
  assert.equal(cancelled.headers.get("set-cookie"),null)
  assert.equal((await lab.mobile("/api/bots",desktopRead)).status,403)
})

test("desktop session can wake once and logout or expiry prevents future wakes",async t=>{
  const lab=await phoneFixture(t)
  lab.expectedPair=windows
  const connect=async()=>{
    await lab.open()
    assert.equal((await lab.mobile("/api/auth/pair",desktopPost(windows))).status,200)
  }
  await connect()
  await lab.restart()
  Object.assign(lab.machine,{state:"stopped",stop:{status:"completed"},archiveAfter:null,access:"owner"})
  const read=()=>lab.mobile("/api/bots",desktopRead)
  await Promise.all([read(),read()])
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
  lab.machine.state="idle"
  lab.machine.archiveAfter=new Date(Date.now()+900000).toISOString()
  assert.equal((await lab.mobile("/api/auth/logout",{method:"POST",headers:{cookie:desktopCookie,origin:bookmark}})).status,200)
  assert.equal((await read()).status,403)
  await connect()
  await lab.restart(3601000)
  assert.equal((await read()).status,403)
})

const sharing="/api/shared-computers"
const computerId="83ca7476-861f-41ad-96d2-8a8dc4f2dc67"
const computerSecret="a".repeat(64)
const background={cookie:desktopCookie,origin:bookmark,"x-omb-background":"1"}
const desktopBackground={headers:background}
const desktopStatus={headers:{cookie:desktopCookie,origin:bookmark}}
const inboxPath="/api/inbox/count"
const inboxCheck={headers:{cookie:desktopCookie,"x-omb-background":"1","sec-fetch-site":"none","sec-fetch-dest":"empty"}}
const desktopSharing=(body={},headers={})=>({
  method:"POST",body:JSON.stringify(body),
  headers:{"content-type":"application/json","x-omb-computer-secret":computerSecret,...background,...headers},
})
const sessionPath="/api/auth/session"
const pollPath=sharing+"/"+computerId+"/poll"

async function lendingFixture(t,{ownerProfile=false}={}) {
  const lab=await phoneFixture(t,{ownerProfile})
  lab.descriptor={environmentId,version:"0.1.227",label:"Home",platform:"linux",capabilities:{
    remoteSessions:true,jobs:true,cloudHome:true,botMove:1,selfUpdate:"operator",
    sharedComputers:true,lendingDetails:true,deviceLink:true,myChromeLink:true,
  }}
  lab.desktopIdentity={kind:"session",via:"cookie",id:desktopId,environmentId,label:"OpenMausBot desktop",
    scopes:["admin","client"],expiresAt:Date.now()+3600000,cloudHome:true,speechApproval:"mac"}
  lab.desktopReply=async(req,path,body)=>{
    const stock=async(value)=>{
      if (!lab.encoding) return Response.json(value)
      const json=JSON.stringify(value)
      return new Response(lab.encoding==="gzip" ? gzipSync(json) : json,{headers:{
        "content-type":"application/json","content-encoding":"gzip","etag":'"stock-json"',
      }})
    }
    if (path===sessionPath) {
      await lab.onSession?.()
      return lab.expired ? Response.json({code:"session_expired"},{status:401})
        : stock({...lab.desktopIdentity,...lab.sessionOverride})
    }
    if (path===discovery) return stock(lab.liveDescriptor ?? lab.descriptor)
    if (path===inboxPath) return stock({count:2})
    if (path.startsWith(sharing+"/")) {
      await lab.onSharing?.(path)
      return Response.json({
        path,body:JSON.parse(body),secret:req.headers.get("x-omb-computer-secret"),
        background:req.headers.get("x-omb-background"),forged:req.headers.get("x-omb-lease"),
      })
    }
  }
  if (ownerProfile) {
    // Stock login and device exchange both write the same cookie name.
    // The device exchange leaves the separate edge owner login in the jar.
    lab.session=desktopCookie.split("=")[0]+"="+phoneToken
    const first=await lab.owner("/",{redirect:"manual"})
    assert.equal(first.status,303)
    assert.ok(first.headers.get("set-cookie").startsWith(lab.session+";"))
    const signedIn=await lab.owner(sessionPath,{headers:{cookie:lab.owner.cookie+"; "+lab.session}})
    assert.equal((await signedIn.json()).owner,bindings.OWNER_EMAIL)
  }
  await lab.open()
  lab.expectedPair=windows
  if (ownerProfile) {
    // Stock Pair again probes without cookies and opens /pair#code=… .
    // The fragment is local to the app. Only the exchange sends credentials.
    assert.equal((await (await lab.mobile(discovery)).json()).environmentId,environmentId)
    assert.equal((await lab.mobile("/pair",{headers:{cookie:lab.owner.cookie+"; "+lab.session}})).status,200)
  }
  const exchange=desktopPost(windows)
  if (ownerProfile) exchange.headers.cookie=lab.owner.cookie+"; "+lab.session
  const paired=await lab.mobile("/api/auth/pair",exchange)
  assert.equal(paired.status,200)
  assert.equal(paired.headers.get("set-cookie"),desktopSet)
  return lab
}

function withOwner(lab,init) {
  return {...init,headers:{...init.headers,cookie:lab.owner.cookie+"; "+init.headers.cookie}}
}

async function browserPolls(lab) {
  const root=await lab.owner("/",{redirect:"manual"})
  assert.equal(root.status,303)
  await root.text()
  const cookie=lab.owner.cookie+"; "+lab.session
  return {headers:{cookie,"sec-fetch-site":"same-origin","sec-fetch-dest":"empty",
    "content-type":"application/json","x-omb-background":"1"}}
}

// Stock api.ts notes an authentication refusal. session-ended.ts then
// calls readSessionState(), which fetches the session without the marker.
async function stockRefusalPoll(lab,cookie,path="/api/inbox") {
  const headers={cookie,"sec-fetch-site":"same-origin","sec-fetch-dest":"empty"}
  const r=await lab.mobile(path,{headers:{...headers,"content-type":"application/json","x-omb-background":"1"}})
  await r.text()
  if ([401,403].includes(r.status)) {
    const diagnostic=await lab.mobile(sessionPath,{headers})
    await diagnostic.text()
  }
  return [r.status,r.headers.get("x-omb-cloud-power")]
}

for (const rollback of [false,true]) test(
  (rollback ? "a pre-rollback" : "an upgrade-era")+" browser cookie cannot wake sleeping Home through the stock refusal check",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const cookie=lab.owner.cookie+"; "+lab.session
  if (rollback) await browserPolls(lab)
  else {
    // A non-root foreground request binds the machine without
    // inserting a browser fingerprint for the pre-existing session.
    const active=await lab.mobile(sessionPath,{headers:{cookie}})
    assert.equal((await active.json()).owner,bindings.OWNER_EMAIL)
  }
  lab.power={idle:true,busy:[]}
  await lab.tick()
  const status=await lab.status()
  assert.equal(status.stopRequests,1)
  lab.rolledBackRegistry=rollback
  await lab.restart()
  const before=lab.calls.length
  const replies=[]
  for (const path of ["/api/inbox",sessionPath,"/api/inbox"]) {
    replies.push(await stockRefusalPoll(lab,cookie,path))
  }
  assert.equal((await lab.status()).resumeRequests,0)
  assert.equal((await lab.status()).visits,status.visits)
  assert.equal(lab.calls.length,before)
  assert.deepEqual(replies,Array(3).fill([503,"unconfirmed"]))
  const foreground=()=>lab.mobile("/",{headers:{cookie},redirect:"manual"})
  const waking=await foreground()
  assert.equal(waking.status,503)
  await waking.text()
  assert.equal((await lab.status()).resumeRequests,1)
  lab.machine.state="idle"
  const loaded=await foreground()
  assert.equal(loaded.status,200)
  await loaded.text()
  assert.deepEqual(await stockRefusalPoll(lab,cookie),[200,null])
})

test("logout leaves a second tab quiet with just its valid edge login",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const browser=await browserPolls(lab)
  lab.onHome=(req,url)=>url.pathname==="/api/auth/logout" && req.method==="POST"
    ? Response.json({ok:true},{headers:{"set-cookie":lab.session.split("=")[0]+"=; Max-Age=0; Path=/"}}) : undefined
  const logout=await lab.mobile("/api/auth/logout",{method:"POST",
    headers:{origin:bookmark,cookie:browser.headers.cookie}})
  assert.equal(logout.status,200)
  assert.match(logout.headers.get("set-cookie"),/Max-Age=0/)
  await logout.text()
  lab.power={idle:true,busy:[]}
  await lab.tick()
  const asleep=await lab.status()
  assert.equal(asleep.stopRequests,1)
  await lab.restart()
  const before=lab.calls.length
  // The actual browser drops the Home cookie for *all* tabs on logout.
  // An auth refusal here would trigger an unmarked stock session read.
  const owner=lab.owner.cookie
  const replies=[]
  for (const [path,cookie] of [["/api/inbox",owner],[sessionPath,owner+"; unrelated=hidden"],["/api/inbox/count",owner]]) {
    replies.push(await stockRefusalPoll(lab,cookie,path))
  }
  assert.equal((await lab.status()).resumeRequests,0)
  assert.equal((await lab.status()).visits,asleep.visits)
  assert.equal(lab.calls.length,before)
  assert.deepEqual(replies,Array(3).fill([503,"unconfirmed"]))
  const visit=()=>lab.mobile("/",{headers:{cookie:owner},redirect:"manual"})
  const waking=await visit()
  assert.equal(waking.status,503)
  await waking.text()
  assert.equal((await lab.status()).resumeRequests,1)
  lab.machine.state="idle"
  const root=await visit()
  assert.equal(root.status,303)
  assert.ok(root.headers.get("set-cookie").includes(lab.session))
  await root.text()
  assert.deepEqual(await stockRefusalPoll(lab,owner+"; "+lab.session),[200,null])
})

test("missing Home cookies defer only for verified edge owners on the matching origin",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const primary=await lab.login()
  const before=lab.calls.length
  for (const [site,owner] of [[bookmark,lab.owner.cookie],[origin,primary.cookie]]) {
    const read=cookie=>lab.send("/api/inbox",{headers:{cookie,"x-omb-background":"1"}},site)
    for (const extra of ["","; unrelated=abc"]) {
      const response=await read(owner+extra)
      assert.equal(response.status,503)
      assert.equal(response.headers.get("x-omb-cloud-power"),"unconfirmed")
      assert.equal(response.headers.has("set-cookie"),false)
      assert.equal(response.headers.has("location"),false)
      assert.equal((await response.json()).action,"reload_home")
    }
    for (const cookie of ["unrelated=other",owner+"x",owner+"; "+owner,
      site===bookmark ? primary.cookie : lab.owner.cookie,
      owner+"; omb_session_bad=",owner+"; omb_session_bad",owner+"; "+lab.session+"; "+lab.session]) {
      const denied=await read(cookie)
      assert.equal(denied.status,403)
      assert.equal(denied.headers.has("x-omb-cloud-power"),false)
      await denied.text()
    }
  }
  assert.equal(lab.calls.length,before)
})

test("stock browser polls leave Home's activity and edge storage alone",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const renderer=await browserPolls(lab)
  const paths=["/api/inbox",sessionPath,"/api/threads/thread-1/messages?limit=80",
    "/api/threads/thread-1/messages?limit=1&around=message-1",
    "/api/threads/thread-1/messages?limit=8&before=message-1",
    "/api/threads/thread-1/job?since=1792354900000",
    "/api/threads/thread-1/job?since=1792354900000&wait=25000&version=abcde-fghij_klmn",
    "/api/bots/bot-1?messages=80","/api/auth/sessions","/api/phones",
    "/api/shared-computers","/api/time-zone","/api/settings/custom-domain","/api/pending","/api/bots/bot-1/pending"]
  lab.power={lastActivityAt:Date.now()-600000}
  const lastActivityAt=lab.power.lastActivityAt
  lab.onHome=(req,url)=>{
    if (paths.includes(url.pathname+url.search) && req.headers.get("x-omb-background")!=="1") {
      lab.power.lastActivityAt=Date.now()
    }
  }
  lab.noWrites=true
  await lab.restart()
  const visits=(await lab.status()).visits
  for (const path of paths) {
    const before=lab.calls.length
    const r=await lab.mobile(path,renderer)
    assert.equal(r.status,200)
    await r.text()
    assert.deepEqual(lab.calls.slice(before).map(c=>c.path+c.search),[
      "/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID,"/api/cloud/power?idleMinutes=10",path,
    ])
    assert.equal(lab.calls.at(-1).headers.get("x-omb-background"),"1")
    assert.equal(lab.calls.at(-1).headers.get("cookie"),lab.session+"; _port_auth=synthetic-port")
  }
  assert.equal((await lab.status()).visits,visits)
  assert.equal(lab.power.lastActivityAt,lastActivityAt)
})

test("stock browser polls keep a sleeping Home off until an unmarked session wake",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const renderer=await browserPolls(lab)
  lab.power={idle:true,busy:[]}
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,1)
  const visits=(await lab.status()).visits
  const before=lab.calls.length
  const replies=[]
  for (const path of ["/api/inbox",sessionPath,"/api/threads/thread-1/messages?limit=80","/api/inbox"]) {
    const response=await lab.mobile(path,renderer)
    replies.push([response.status,response.headers.get("x-omb-cloud-power"),await response.text()])
  }
  assert.equal((await lab.status()).resumeRequests,0)
  for (const reply of replies) assert.deepEqual(reply,[503,"asleep",'{"error":"asleep"}'])
  assert.equal(lab.calls.length,before)
  assert.equal((await lab.status()).visits,visits)
  const wake={headers:{cookie:renderer.headers.cookie,"sec-fetch-site":"same-origin"}}
  const waking=await lab.mobile(sessionPath,wake)
  assert.equal(waking.status,503)
  await waking.text()
  assert.equal((await lab.status()).resumeRequests,1)
  const inTransition=await lab.mobile("/api/inbox",renderer)
  assert.equal(inTransition.headers.get("x-omb-cloud-power"),"asleep")
  await inTransition.text()
  lab.machine.state="idle"
  const foreground=await lab.mobile(sessionPath,wake)
  assert.equal((await foreground.json()).owner,bindings.OWNER_EMAIL)
  assert.equal(lab.calls.at(-1).headers.get("x-omb-background"),null)
  assert.equal((await lab.status()).resumeRequests,1)
  assert.equal((await lab.mobile("/api/inbox",renderer)).status,200)
})

test("only current origin-bound browser, desktop and phone grants enter quiet reads",async t=>{
  const lab=await lendingFixture(t,{ownerProfile:true})
  await lab.open()
  lab.expectedPair=byQr
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,200)
  const browser={cookie:lab.owner.cookie+"; "+lab.session,"sec-fetch-site":"same-origin"}
  const app={cookie:desktopCookie+"; unrelated=hidden","sec-fetch-site":"none"}
  for (const [path,headers,cookie,bearer] of [
    ["/api/inbox",browser,lab.session,null],
    ["/api/bots?messages=3",app,desktopCookie,null],
    ["/api/instances",app,desktopCookie,null],
    ["/api/live/call",app,desktopCookie,null],
    [sessionPath,{cookie:desktopCookie,"sec-fetch-site":"same-origin"},desktopCookie,null],
    ["/api/inbox/count",phoneHeaders,null,phoneHeaders.authorization],
  ]) {
    const before=lab.calls.length
    const r=await lab.mobile(path,{headers:{...headers,"x-omb-background":"1",
      "x-omb-probe":"address","x-omb-cloud-power":"asleep","x-omb-runtime":"forged",
      "x-omb-edge-received-at":"1","x-omb-cloud-signature":"forged","x-openmausbot-companion":"forged"}})
    assert.equal(r.status,200)
    assert.equal(r.headers.has("set-cookie"),false)
    await r.text()
    const calls=lab.calls.slice(before)
    assert.deepEqual(calls.map(c=>c.path+c.search),[
      "/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID,"/api/cloud/power?idleMinutes=10",path,
    ])
    const sent=calls.at(-1).headers
    assert.equal(sent.get("x-omb-background"),"1")
    assert.equal(sent.get("authorization"),bearer)
    assert.equal(sent.get("cookie"),[cookie,"_port_auth=synthetic-port"].filter(Boolean).join("; "))
    for (const name of ["x-omb-probe","x-omb-cloud-power","x-omb-edge-received-at",
      "x-omb-cloud-signature","x-openmausbot-companion"]) assert.equal(sent.has(name),false)
  }
  const operator=await lab.login()
  const before=lab.calls.length
  const bad=[
    [bookmark,{cookie:lab.session}],
    [bookmark,{cookie:browser.cookie+"; "+desktopCookie}], [bookmark,{cookie:browser.cookie+"x"}],
    [bookmark,{cookie:browser.cookie.replace("8799_","bad_")}],
    [bookmark,{cookie:operator.cookie+"; "+lab.session}],
    [bookmark,{cookie:browser.cookie,...phoneHeaders}],
    [bookmark,{cookie:browser.cookie,origin:"https://other.example.com"}],
    [bookmark,{...browser,"sec-fetch-site":"cross-site"}],
    [bookmark,{authorization:"Bearer omb_sess_"+key}], [bookmark,{...phoneHeaders,cookie:desktopCookie}],
    [origin,{cookie:operator.cookie+"; "+lab.session}], [origin,phoneHeaders],
  ]
  for (const [site,headers] of bad) {
    const r=await lab.send("/api/inbox",{headers:{...headers,"x-omb-background":"1"}},site)
    assert.equal(r.status,403)
    await r.text()
  }
  assert.equal(lab.calls.length,before)
  const revoke=await lab.mobile("/api/auth/sessions/phone",{method:"DELETE",headers:{origin:bookmark,cookie:browser.cookie}})
  assert.equal(revoke.status,200)
  await revoke.text()
  assert.equal((await lab.mobile("/api/inbox/count",{headers:{...phoneHeaders,"x-omb-background":"1"}})).status,403)
})

test("open browser background polls preserve x-omb-background while awake and stay quiet while asleep",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const renderer=await browserPolls(lab)
  const visits=(await lab.status()).visits
  const quietPaths=[
    "/api/limit-resets",
    "/api/diagnostics/storage",
    "/api/needs-you",
    "/api/me",
    "/api/computers/browsing",
    "/api/license",
    "/api/usb-phones",
    "/api/bots/bot_1/bot-api",
  ]
  for (const path of quietPaths) {
    const r=await lab.mobile(path,renderer)
    assert.equal(r.status,200,path)
    await r.text()
    const sent=lab.calls.at(-1)
    assert.equal(sent.path+sent.search,path==="/api/limit-resets" ? "/api/limit-resets?refresh=1" : path)
    assert.equal(sent.headers.get("x-omb-background"),"1",path)
  }
  assert.equal((await lab.status()).visits,visits)

  // Forced limit refresh and side-effecting GETs stay outside quiet admission.
  let expectedVisits=visits
  for (const path of [
    "/api/limit-resets?refresh=1",
    "/api/connectors/connected",
    "/api/browser-sites?bot=bot_1",
    "/api/published-apps",
    "/api/automation-folders",
    "/api/bots/bot_1/computer/recovery",
  ]) {
    const reply=await lab.mobile(path,renderer)
    assert.equal(reply.status,200,path)
    await reply.text()
    assert.equal(lab.calls.at(-1).headers.get("x-omb-background"),null,path)
    expectedVisits+=1
  }
  assert.equal((await lab.status()).visits,expectedVisits)

  lab.power={idle:true,busy:[]}
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,1)
  const before=lab.calls.length
  for (const path of quietPaths) {
    const r=await lab.mobile(path,renderer)
    assert.equal(r.status,503,path)
    assert.equal(r.headers.get("x-omb-cloud-power"),"asleep",path)
    assert.deepEqual(await r.json(),{error:"asleep"})
  }
  assert.equal(lab.calls.length,before)
  assert.equal((await lab.status()).resumeRequests,0)
})

test("limit-resets background poll awaits refresh=1 before sleep consent and preserves updated wake deadline",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true,probeAlarm:true})
  const renderer=await browserPolls(lab)
  const started=Promise.withResolvers()
  const release=Promise.withResolvers()
  const sleepSeen=[]
  const staleDue=Date.now()+48*3600_000
  const updatedDue=Date.now()+16*60_000
  lab.power={idle:false,busy:["recent-activity"]}
  lab.due=staleDue
  lab.onHome=async(req,url)=>{
    if (url.pathname==="/api/limit-resets") {
      assert.equal(url.search,"?refresh=1")
      assert.equal(req.headers.get("x-omb-background"),"1")
      started.resolve()
      await release.promise
      // Simulate LimitResetClock.ensureFresh releasing a hold and retiming a routine
      // before sending the awaited HTTP 200 reply.
      lab.due=updatedDue
      return Response.json({checkedAt:Date.now(),engines:[]})
    }
    if (url.pathname==="/api/cloud/power/sleep") sleepSeen.push(lab.due)
  }
  const poll=lab.mobile("/api/limit-resets",renderer)
  let tick
  try {
    await started.promise
    lab.power={idle:true,busy:[]}
    const overlap=await lab.mobile("/api/limit-resets",renderer)
    assert.equal(overlap.status,503)
    assert.equal(overlap.headers.get("x-omb-cloud-power"),"unconfirmed")
    await overlap.text()
    tick=lab.tick()
    await new Promise(resolve=>setTimeout(resolve,200))
    assert.deepEqual(sleepSeen,[])
    release.resolve()
    const reply=await poll
    assert.equal(reply.status,200)
    await reply.text()
    await tick
  } finally { release.resolve() }
  assert.deepEqual(sleepSeen,[updatedDue])
  const status=await lab.status()
  assert.equal(status.stopRequests,1)
  assert.equal(status.wakeAt,updatedDue-420_000)
  lab.machine.state="archived"
  await lab.tick()
  assert.equal(await lab.alarm(),updatedDue-420_000)
})

test("limit-resets gates idle and cooldown polls across restarts and fences sleep after interruption",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true,probeAlarm:true})
  lab.machine.archiveAfter=new Date(Date.now()+1_800_000).toISOString()
  const renderer=await browserPolls(lab)
  lab.power={idle:false,busy:["recent-activity"]}
  const first=await lab.mobile("/api/limit-resets",renderer)
  assert.equal(first.status,200)
  await first.text()

  // Cooldown holds within five minutes, across DO restart, and across clock rollback.
  for (const offset of [0,60_000,10_000]) {
    if (offset!==0) await lab.restart(offset)
    lab.power={idle:false,busy:["recent-activity"]}
    const before=lab.calls.length
    const cooled=await lab.mobile("/api/limit-resets",renderer)
    assert.equal(cooled.status,503)
    assert.equal(cooled.headers.get("x-omb-cloud-power"),"unconfirmed")
    await cooled.text()
    assert.equal(lab.calls.length,before)
  }

  // After five minutes, a 500 still consumes the five-minute admission window.
  await lab.restart(301_000)
  lab.power={idle:false,busy:["recent-activity"]}
  lab.onHome=(_req,url)=>url.pathname==="/api/limit-resets" ? new Response("err",{status:500}) : undefined
  const errored=await lab.mobile("/api/limit-resets",renderer)
  assert.equal(errored.status,500)
  await errored.text()
  lab.onHome=undefined
  let before=lab.calls.length
  const afterError=await lab.mobile("/api/limit-resets",renderer)
  assert.equal(afterError.status,503)
  assert.equal(afterError.headers.get("x-omb-cloud-power"),"unconfirmed")
  await afterError.text()
  assert.equal(lab.calls.length,before)

  // Once Home is already idle, marked /api/limit-resets never starts a refresh.
  await lab.restart(602_000)
  lab.power={idle:true,busy:[]}
  before=lab.calls.length
  const idlePoll=await lab.mobile("/api/limit-resets",renderer)
  assert.equal(idlePoll.status,503)
  assert.equal(idlePoll.headers.get("x-omb-cloud-power"),"unconfirmed")
  await idlePoll.text()
  assert.equal(lab.calls.slice(before).some(c=>c.path==="/api/limit-resets"),false)

  // An interrupted refresh (502 before Home replies) persists a 90s sleep fence
  // and still honors the five-minute admission cooldown after the fence expires.
  lab.power={idle:false,busy:["recent-activity"]}
  lab.onHome=(_req,url)=>url.pathname==="/api/limit-resets"
    ? new Response("upstream failed",{status:502}) : undefined
  const aborted=await lab.mobile("/api/limit-resets",renderer)
  assert.equal(aborted.status,502)
  await aborted.text()
  lab.onHome=undefined

  lab.power={idle:true,busy:[]}
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,0)
  const fenceAlarm=await lab.alarm()
  assert.ok(fenceAlarm>Date.now()+602_000)

  // A poll during the fence is deferred without touching Home or extending the fence.
  before=lab.calls.length
  const duringFence=await lab.mobile("/api/limit-resets",renderer)
  assert.equal(duringFence.status,503)
  assert.equal(duringFence.headers.get("x-omb-cloud-power"),"unconfirmed")
  await duringFence.text()
  assert.equal(lab.calls.length,before)

  // After the 90s fence expires (still inside the 5-minute cooldown), Home sleeps
  // cleanly and another poll is still refused without calling Home.
  await lab.restart(697_000)
  lab.power={idle:false,busy:["recent-activity"]}
  before=lab.calls.length
  const stillCooled=await lab.mobile("/api/limit-resets",renderer)
  assert.equal(stillCooled.status,503)
  assert.equal(stillCooled.headers.get("x-omb-cloud-power"),"unconfirmed")
  await stillCooled.text()
  assert.equal(lab.calls.length,before)

  lab.power={idle:true,busy:[]}
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,1)

  // Reconcile the stop into Asleep, wake Home (now with a committed backup head),
  // trigger a 502-interrupted refresh, pause and reactivate the same machine, and
  // verify both fence and cooldown remain enforced.
  await lab.tick()
  assert.equal((await lab.owner("/app")).status,503)
  lab.machine.state="idle"
  lab.power={idle:false,busy:["recent-activity"]}
  assert.equal((await lab.owner("/app")).status,200)
  lab.onHome=(_req,url)=>url.pathname==="/api/limit-resets"
    ? new Response("upstream failed",{status:502}) : undefined
  assert.equal((await lab.mobile("/api/limit-resets",renderer)).status,502)
  lab.onHome=undefined
  const paused=await lab.admin("pause",{})
  assert.equal(paused.status,200)
  const {pauseId}=await paused.json()
  const {generation,sha256}=await (await lab.admin("export/head")).json()
  const reactivated=await lab.admin("activate",{
    generation,sha256,boatMachineId:bindings.BOAT_MACHINE_ID,pauseId,
  })
  assert.equal(reactivated.status,200)
  lab.power={idle:true,busy:[]}
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,1)
  before=lab.calls.length
  const afterReactivate=await lab.mobile("/api/limit-resets",renderer)
  assert.equal(afterReactivate.status,503)
  assert.equal(afterReactivate.headers.get("x-omb-cloud-power"),"unconfirmed")
  await afterReactivate.text()
  assert.equal(lab.calls.length,before)
})

for (const failStatus of [502,504]) test(
  "limit-resets "+failStatus+" interruption during scheduled health check fences sleep across state save",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true,probeAlarm:true})
  const renderer=await browserPolls(lab)
  const refreshStarted=Promise.withResolvers()
  const refreshRelease=Promise.withResolvers()
  const healthStarted=Promise.withResolvers()
  const healthRelease=Promise.withResolvers()
  const staleDue=Date.now()+48*3600_000
  const updatedDue=Date.now()+16*60_000
  let holdHealth=false
  lab.power={idle:false,busy:["recent-activity"]}
  lab.due=staleDue
  lab.onHome=async(_req,url)=>{
    if (url.pathname==="/api/limit-resets") {
      refreshStarted.resolve()
      await refreshRelease.promise
      return new Response("interrupted",{status:failStatus})
    }
    if (holdHealth && url.pathname==="/api/health") {
      holdHealth=false
      healthStarted.resolve()
      await healthRelease.promise
      return Response.json({ok:true})
    }
  }
  const poll=lab.mobile("/api/limit-resets",renderer)
  let tick
  try {
    await refreshStarted.promise
    lab.power={idle:true,busy:[]}
    holdHealth=true
    tick=lab.tick()
    await healthStarted.promise
    // Interrupt the refresh while reconcile() holds stale State across /api/health.
    refreshRelease.resolve()
    const interrupted=await poll
    assert.equal(interrupted.status,failStatus)
    await interrupted.text()
    healthRelease.resolve()
    await tick
  } finally {
    refreshRelease.resolve()
    healthRelease.resolve()
  }
  assert.equal((await lab.status()).stopRequests,0)
  assert.ok((await lab.alarm())>Date.now())

  // Once the delayed backend refresh completes and the 90s fence expires,
  // sleep consent picks up the updated deadline instead of the stale 48h one.
  lab.onHome=undefined
  lab.due=updatedDue
  await lab.restart(95_000)
  lab.power={idle:true,busy:[]}
  await lab.tick()
  const status=await lab.status()
  assert.equal(status.stopRequests,1)
  assert.equal(status.wakeAt,updatedDue-420_000)
})

test("concurrent limit-resets polls serialize before Boat and Home checks",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const renderer=await browserPolls(lab)
  const powerStarted=Promise.withResolvers()
  const powerRelease=Promise.withResolvers()
  lab.power={idle:false,busy:["recent-activity"]}
  lab.onPower=async()=>{
    lab.onPower=null
    powerStarted.resolve()
    await powerRelease.promise
  }
  const before=lab.calls.length
  const requests=Array.from({length:8},()=>lab.mobile("/api/limit-resets",renderer))
  try {
    await powerStarted.promise
    powerRelease.resolve()
    const replies=await Promise.all(requests)
    const statuses=replies.map(r=>r.status).sort((a,b)=>a-b)
    await Promise.all(replies.map(r=>r.text()))
    assert.deepEqual(statuses,[200,503,503,503,503,503,503,503])
  } finally { powerRelease.resolve() }
  const calls=lab.calls.slice(before)
  assert.equal(calls.filter(c=>c.path==="/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID).length,1)
  assert.equal(calls.filter(c=>c.path==="/api/cloud/power").length,1)
  assert.equal(calls.filter(c=>c.path==="/api/limit-resets").length,1)
})

test("limit-resets write-ahead fence holds sleep even if the object restarts before cleanup",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true,probeAlarm:true})
  const renderer=await browserPolls(lab)
  const started=Promise.withResolvers()
  const release=Promise.withResolvers()
  const updatedDue=Date.now()+16*60_000
  lab.power={idle:false,busy:["recent-activity"]}
  lab.due=Date.now()+48*3600_000
  lab.onHome=async(_req,url)=>{
    if (url.pathname==="/api/limit-resets") {
      started.resolve()
      await release.promise
      return Response.json({checkedAt:Date.now(),engines:[]})
    }
  }
  const inflight=lab.mobile("/api/limit-resets",renderer).catch(()=>null)
  try {
    await started.promise
    // Evict/restart the Durable Object before finish_limit_resets cleanup can run.
    await lab.restart(5_000)
    lab.power={idle:true,busy:[]}
    await lab.tick()
    assert.equal((await lab.status()).stopRequests,0)
    assert.ok((await lab.alarm())>Date.now()+5_000)

    lab.onHome=undefined
    lab.due=updatedDue
    await lab.restart(96_000)
    lab.power={idle:true,busy:[]}
    await lab.tick()
    const status=await lab.status()
    assert.equal(status.stopRequests,1)
    assert.equal(status.wakeAt,updatedDue-420_000)
  } finally {
    release.resolve()
    await inflight
  }
})

test("quiet reads stay outside the power decision, backup, stop and pause",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const renderer=await browserPolls(lab)
  const visits=(await lab.status()).visits
  lab.power={idle:true,busy:[]}
  const stages=[]
  for (const name of ["onPower","onArchive","onStop"]) {
    const started=Promise.withResolvers()
    const release=Promise.withResolvers()
    stages.push({started,release})
    lab[name]=async()=>{lab[name]=null;started.resolve();await release.promise}
  }
  const tick=lab.tick()
  const read=()=>lab.mobile("/api/inbox",renderer)
  try {
    for (const [index,{started,release}] of stages.entries()) {
      await started.promise
      const before=lab.calls.length
      const r=await read()
      assert.equal(r.status,503)
      assert.equal(r.headers.get("x-omb-cloud-power"),index===0 ? "unconfirmed" : "asleep")
      await r.text()
      assert.equal(lab.calls.length,before)
      assert.equal((await lab.status()).visits,visits)
      release.resolve()
    }
  } finally { for (const {release} of stages) release.resolve() }
  await tick
  assert.equal((await lab.status()).stopRequests,1)
  assert.equal((await lab.admin("pause",{})).status,200)
  const before=lab.calls.length
  const r=await read()
  assert.equal(r.status,503)
  assert.equal(r.headers.get("x-omb-cloud-power"),"asleep")
  assert.deepEqual(await r.json(),{error:"asleep"})
  assert.equal(lab.calls.length,before)
})

test("quiet responses cannot renew or outlive a revoked browser grant",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const renderer=await browserPolls(lab)
  const transit=Promise.withResolvers()
  const release=Promise.withResolvers()
  lab.onHome=async(req,url)=>{
    if (url.pathname==="/api/inbox") {
      transit.resolve()
      await release.promise
      return Response.json({rows:[]},{headers:{"set-cookie":"stock=change; Secure"}})
    }
  }
  const poll=lab.mobile("/api/inbox",renderer)
  try {
    await transit.promise
    const r=await lab.mobile("/api/auth/sessions/test",{method:"DELETE",headers:{
      cookie:renderer.headers.cookie,origin:bookmark,"x-omb-background":"1",
    }})
    assert.equal(r.status,200)
    await r.text()
    assert.equal(lab.calls.at(-1).headers.has("x-omb-background"),false)
  } finally { release.resolve() }
  const refused=await poll
  assert.equal(refused.status,503)
  assert.equal(refused.headers.get("x-omb-cloud-power"),"unconfirmed")
  assert.equal(refused.headers.has("set-cookie"),false)
  await refused.text()
  const before=lab.calls.length
  assert.deepEqual(await stockRefusalPoll(lab,renderer.headers.cookie),[503,"unconfirmed"])
  assert.equal(lab.calls.length,before)
})

for (const cause of ["expiry","eviction"]) test(
  "an existing browser session can regain quiet access after registry "+cause,async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const renderer=await browserPolls(lab)
  if (cause==="expiry") {
    lab.machine.archiveAfter=new Date(Date.now()+4501000).toISOString()
    await lab.restart(3601000)
  } else {
    const original=lab.session
    for (let index=0;index<32;index++) {
      lab.session=original.split("=")[0]+"=omb_sess_"+Buffer.alloc(32,64+index).toString("base64url")
      await browserPolls(lab)
    }
    lab.session=original
  }
  const before=lab.calls.length
  const missing=await lab.mobile("/api/inbox",renderer)
  assert.equal(missing.status,503)
  assert.equal(missing.headers.get("x-omb-cloud-power"),"unconfirmed")
  const hint=await missing.json()
  assert.equal(hint.action,"reload_home")
  assert.match(hint.message,/32 browser sessions/)
  assert.equal(missing.headers.has("location"),false)
  assert.equal(missing.headers.has("set-cookie"),false)
  assert.deepEqual(await stockRefusalPoll(lab,renderer.headers.cookie),[503,"unconfirmed"])
  assert.equal(lab.calls.length,before)
  const root=await lab.mobile("/",{headers:{cookie:renderer.headers.cookie},redirect:"manual"})
  assert.equal(root.status,200)
  assert.equal(root.headers.has("location"),false)
  await root.text()
  const quiet=await lab.mobile("/api/inbox",renderer)
  assert.equal(quiet.status,200)
  await quiet.text()
  assert.equal(lab.calls.at(-1).headers.get("x-omb-background"),"1")
})

test("stock auth refusals on admitted cookie reads stay quiet without hiding phone refusals",async t=>{
  const lab=await lendingFixture(t,{ownerProfile:true})
  const owner=lab.owner.cookie+"; "+lab.session
  await lab.open()
  lab.expectedPair=byQr
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,200)
  let refusal=401
  lab.onHome=(_req,url)=>url.pathname==="/api/inbox"
    ? Response.json({code:"session_expired"},{status:refusal}) : undefined
  const initial=await lab.status()
  lab.noWrites=true
  await lab.restart()
  for (const status of [401,403]) {
    refusal=status
    for (const cookie of [owner,desktopCookie,lab.owner.cookie+"; "+desktopCookie]) {
      assert.deepEqual(await stockRefusalPoll(lab,cookie),[503,"unconfirmed"])
    }
    const phone=await lab.mobile("/api/inbox",{headers:{...phoneHeaders,"x-omb-background":"1"}})
    assert.equal(phone.status,status)
    await phone.text()
  }
  assert.equal((await lab.status()).visits,initial.visits)
  assert.equal((await lab.status()).resumeRequests,initial.resumeRequests)
})

const previewPath="/api/bots/Bot_1-2/browser/stream"
async function asleepStream(reply) {
  assert.equal(reply.status,503)
  assert.equal(reply.headers.get("x-omb-cloud-power"),"asleep")
  assert.deepEqual(await reply.json(),{error:"asleep"})
}

for (const desktop of [false,true]) {
  test((desktop ? "desktop" : "browser")+" passive streams preserve sleep while a foreground request wakes Home",async t=>{
    const lab=await lendingFixture(t,{ownerProfile:true})
    const read=path=>lab.mobile(path,desktop ? desktopRead : {headers:{cookie:lab.owner.cookie+"; "+lab.session}})
    const before=await lab.status()
    assert.equal((await read("/api/events")).status,200)
    assert.equal((await read(previewPath)).status,200)
    assert.equal((await lab.status()).visits,before.visits)
    lab.power={idle:true,busy:[]}
    await lab.tick()
    await lab.tick()
    assert.equal((await dashboard(lab.owner)).phase,"asleep")
    const n=lab.calls.length
    for (const path of ["/api/events",previewPath,"/api/events",previewPath+"?quality=low"]) {
      await asleepStream(await read(path))
    }
    if (desktop) {
      await asleepStream(await read(sessionPath))
      assert.equal((await lab.status()).resumeRequests,0)
    }
    assert.equal(lab.calls.length,n)
    assert.equal((await lab.status()).visits,before.visits)
    assert.equal((await read(desktop ? "/api/bots" : sessionPath)).status,503)
    assert.equal((await lab.status()).resumeRequests,1)
    const starting=lab.calls.length
    await asleepStream(await read("/api/events"))
    assert.equal(lab.calls.length,starting)
  })
}

test("a native phone event ticket still wakes an asleep Home and is spent once",async t=>{
  const lab=await phoneFixture(t)
  await lab.open()
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,200)
  const ticket=await lab.mobile("/api/auth/stream-ticket",jsonPost({},phoneHeaders))
  const path="/api/events?ticket="+(await ticket.json()).ticket
  lab.power={idle:true,busy:[]}
  await lab.tick()
  await lab.tick()
  assert.equal((await dashboard(lab.owner)).phase,"asleep")
  assert.equal((await lab.mobile(path)).status,503)
  assert.equal((await lab.status()).resumeRequests,1)
  assert.equal((await lab.mobile(path)).status,403)
})

async function previewFixture(t) {
  const lab=await lendingFixture(t,{ownerProfile:true})
  const save=value=>lab.owner(settingsPath,settingsRequest(value,bookmark))
  assert.equal((await save({idleMinutes:5})).status,204)
  lab.save=save
  lab.power={idle:false,busy:["maintenance","recent-activity"]}
  // Advance both ends of the signed power check without restarting workerd
  // or closing live response bodies.
  lab.advance=async(ms=0)=>{
    lab.elapsed=(lab.elapsed ?? 0)+ms
    lab.machine.archiveAfter=new Date(Date.now()+lab.elapsed+900000).toISOString()
    return (await lab.controller("https://test-time.invalid/"+lab.elapsed)).json()
  }
  lab.onHome=(_req,url)=>{
    if (url.pathname===previewPath) return new Response(new ReadableStream({
      start(c) { c.enqueue(Buffer.of(42)) },
    }),{headers:{"content-type":"text/event-stream"}})
  }
  lab.preview=async(desktop=false)=>{
    const response=await (desktop ? lab.mobile(previewPath,desktopRead) : lab.owner(previewPath))
    assert.equal(response.status,200)
    const reader=response.body.getReader()
    assert.deepEqual(Array.from((await reader.read()).value),[42])
    return reader
  }
  return lab
}

test("idle browser previews close across tabs, block retries and allow protected sleep",{timeout:15000},async t=>{
  const lab=await previewFixture(t)
  const first=await lab.preview()
  assert.equal(await lab.advance(290000),1)
  await lab.tick()
  const second=await lab.preview(true)
  assert.equal((await lab.owner("/api/events")).status,200)
  assert.equal(await lab.advance(11000),2)
  for (const work of ["turn","run","handoff","live-call","computer","due-soon"]) {
    lab.power.busy.push(work)
    await lab.tick()
    assert.equal(await lab.advance(),2,work)
    lab.power.busy.pop()
  }
  const now=Date.now()+lab.elapsed
  await lab.tick()
  assert.equal(await lab.advance(),0)
  for (const reader of [first,second]) {
    assert.equal((await reader.read()).done,true)
  }
  const {wakeAt}=await dashboard(lab.owner)
  assert.ok(wakeAt>=now+130000 && wakeAt<=Date.now()+lab.elapsed+130000)
  assert.equal((await lab.status()).stopRequests,0)
  const n=lab.calls.length
  await asleepStream(await lab.owner(previewPath))
  await asleepStream(await lab.mobile(previewPath,desktopRead))
  assert.equal(lab.calls.length,n)
  assert.equal((await lab.owner("/api/events")).status,200)
  await lab.advance(130000)
  lab.power={idle:true,busy:[]}
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,1)
  assert.ok(lab.calls.some(c=>c.path==="/api/cloud/power/sleep"))
  await lab.tick()
  assert.equal((await dashboard(lab.owner)).phase,"asleep")
  const stopped=lab.calls.length
  await asleepStream(await lab.owner(previewPath))
  assert.equal(lab.calls.length,stopped)
})

test("stay awake and foreground activity protect previews and reset the idle clock",{timeout:15000},async t=>{
  const lab=await previewFixture(t)
  await lab.preview()
  assert.equal((await lab.save({stayAwakeMinutes:120})).status,204)
  await lab.advance(301000)
  await lab.tick()
  assert.equal(await lab.advance(),1)
  assert.equal((await lab.save({stayAwakeMinutes:0})).status,204)
  await lab.tick()
  assert.equal(await lab.advance(290000),1)
  assert.equal((await lab.mobile("/api/bots",desktopRead)).status,200)
  await lab.advance(11000)
  await lab.tick()
  assert.equal(await lab.advance(),1)
  await lab.advance(290000)
  await lab.tick()
  assert.equal(await lab.advance(),0)
  await asleepStream(await lab.owner(previewPath))
  assert.equal((await lab.owner("/app")).status,200)
  const reopened=await lab.preview()
  await lab.tick()
  assert.equal(await lab.advance(),1)
  await reopened.cancel()
})

test("foreground settings during a delayed power check keep an open preview alive",{timeout:10000},async t=>{
  const lab=await previewFixture(t)
  const reader=await lab.preview()
  await lab.advance(301000)
  const gate=Promise.withResolvers(), reading=Promise.withResolvers()
  lab.onPower=async()=>{reading.resolve(); await gate.promise}
  const tick=lab.tick()
  await reading.promise
  try {
    assert.equal((await lab.save({idleMinutes:5})).status,204)
  } finally { gate.resolve() }
  await tick
  assert.equal(await lab.advance(),1)
  await lab.advance(301000)
  await lab.tick()
  assert.equal((await reader.read()).done,true)
  await asleepStream(await lab.owner(previewPath))
  // Eviction during the grace period must not let an abandoned tab back in.
  await lab.restart()
  await lab.advance()
  const n=lab.calls.length
  await asleepStream(await lab.owner(previewPath))
  assert.equal(lab.calls.length,n)
  assert.equal((await lab.owner(manualWakePath,postFrom(bookmark))).status,200)
  const afterWake=await lab.preview(true)
  await lab.advance(301000)
  await lab.tick()
  assert.equal((await afterWake.read()).done,true)
  await asleepStream(await lab.owner(previewPath))
  assert.equal((await lab.save({idleMinutes:10})).status,204)
  await (await lab.preview()).cancel()
})

test("completed previews cannot quiesce later connections and a pause blocks both streams",async t=>{
  const lab=await previewFixture(t)
  lab.onHome=()=>undefined
  assert.equal(await (await lab.owner(previewPath)).text(),"app:"+previewPath)
  assert.equal(await lab.advance(301000),0)
  await lab.tick()
  assert.equal((await lab.owner(previewPath)).status,200)
  assert.equal((await lab.admin("pause",{})).status,200)
  const n=lab.calls.length
  await asleepStream(await lab.owner(previewPath))
  await asleepStream(await lab.mobile("/api/events",desktopRead))
  assert.equal(lab.calls.length,n)
})

test("open event streams yield cleanly to sleep and retry a proxy sleep conflict",{timeout:15000},async t=>{
  const lab=await lendingFixture(t,{ownerProfile:true})
  await lab.open()
  lab.expectedPair=byQr
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,200)
  const ticket=await lab.mobile("/api/auth/stream-ticket",jsonPost({},phoneHeaders))
  const phoneEvents="/api/events?ticket="+(await ticket.json()).ticket
  lab.onHome=(_req,url)=>{
    if (url.pathname==="/api/events") return new Response(new ReadableStream({
      start(c) { c.enqueue(new TextEncoder().encode("data: live\n\n")) },
    }),{headers:{"content-type":"text/event-stream"}})
  }
  const open=async response=>{
    assert.equal(response.status,200)
    const reader=response.body.getReader()
    const first=await reader.read()
    assert.equal(first.done,false)
    return reader
  }
  const browser=await open(await lab.owner("/api/events"))
  const desktop=await open(await lab.mobile("/api/events",desktopRead))
  const phone=await open(await lab.mobile(phoneEvents))

  let negotiations=0
  lab.onSleep=()=>++negotiations===1 ? new Response(null,{status:409}) : null
  lab.power={idle:true,busy:[]}
  await lab.tick()
  assert.equal(negotiations,2)
  assert.equal((await lab.status()).stopRequests,1)
  for (const reader of [browser,desktop,phone]) {
    assert.equal((await reader.read()).done,true)
  }
  await lab.tick()
  assert.equal((await dashboard(lab.owner)).phase,"asleep")
  const stopped=lab.calls.length
  for (const path of ["/api/events","/api/%65vents","/API/EVENTS",
      previewPath,"/api/bots/Bot_1-2/browser/%73tream"]) {
    await asleepStream(await lab.owner(path))
    await asleepStream(await lab.mobile(path,desktopRead))
  }
  assert.equal(lab.calls.length,stopped)
})

test("a maintenance pause closes open event and preview streams cleanly",{timeout:10000},async t=>{
  const lab=await previewFixture(t)
  lab.onHome=(_req,url)=>{
    if (url.pathname===previewPath || url.pathname==="/api/events") {
      return new Response(new ReadableStream({
        start(c) { c.enqueue(Buffer.of(42)) },
      }),{headers:{"content-type":"text/event-stream"}})
    }
  }
  const preview=await lab.preview()
  const eventsResponse=await lab.mobile("/api/events",desktopRead)
  assert.equal(eventsResponse.status,200)
  const events=eventsResponse.body.getReader()
  assert.deepEqual(Array.from((await events.read()).value),[42])
  assert.equal((await lab.admin("pause",{})).status,200)
  assert.equal((await preview.read()).done,true)
  assert.equal((await events.read()).done,true)
  const n=lab.calls.length
  await asleepStream(await lab.owner(previewPath))
  await asleepStream(await lab.mobile("/api/events",desktopRead))
  assert.equal(lab.calls.length,n)
})

test("mcp oauth client metadata and cross-site callback work on the bookmark without waking an asleep Home",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const state="a".repeat(43)
  const metaPath="/mcp-oauth/client-metadata.json"
  const callbackPath="/mcp-oauth/callback?code=auth-code-123&state="+state

  // Client metadata is served directly at the edge on the bookmark, never on primary.
  const callsBeforeMeta=lab.calls.length
  const meta=await lab.mobile(metaPath)
  assert.equal(meta.status,200)
  assert.equal(meta.headers.get("content-type"),"application/json; charset=utf-8")
  assert.equal(meta.headers.get("cache-control"),"no-store")
  assert.deepEqual(await meta.json(),{
    client_id:bookmark+metaPath,
    client_name:"OpenMausBot",
    token_endpoint_auth_method:"none",
    response_types:["code"],
    grant_types:["authorization_code","refresh_token"],
    redirect_uris:[
      bookmark+"/mcp-oauth/callback",
      "http://127.0.0.1/mcp-oauth/callback",
      "http://[::1]/mcp-oauth/callback",
    ],
  })
  assert.equal((await lab.mobile(metaPath,{headers:{"sec-fetch-site":"cross-site","sec-fetch-mode":"navigate","sec-fetch-dest":"document"}})).status,200)
  assert.equal((await lab.mobile(metaPath,{headers:{"sec-fetch-site":"cross-site","sec-fetch-mode":"cors","sec-fetch-dest":"empty"}})).status,403)
  assert.equal((await lab.send(metaPath)).status,403)
  assert.equal((await lab.mobile(metaPath+"?x=1")).status,403)
  assert.equal((await lab.mobile(metaPath,{method:"POST",headers:{origin:bookmark}})).status,403)
  assert.equal(lab.calls.length,callsBeforeMeta)

  // Before Home is bound/awake, callback returns 503 without touching Boat.
  assert.equal((await lab.mobile(callbackPath)).status,503)
  assert.equal(lab.calls.length,callsBeforeMeta)
  assert.equal((await lab.owner("/",{redirect:"manual"})).status,303)

  // Awake Home handles cross-site and unauthenticated callbacks with cookies/auth stripped.
  let upstreamMode="ok"
  lab.onHome=(req,url)=>{
    if (url.pathname!=="/mcp-oauth/callback") return
    assert.equal(req.headers.get("cookie"),"_port_auth=synthetic-port")
    assert.equal(req.headers.get("authorization"),null)
    if (upstreamMode==="redirect") return new Response(null,{status:302,headers:{location:bookmark+"/"}})
    if (upstreamMode==="html") return new Response("<h1>bad</h1>",{status:200,headers:{"content-type":"text/html"}})
    if (upstreamMode==="invalid") return new Response("Invalid sign-in callback.",{status:400,headers:{"content-type":"text/plain; charset=utf-8"}})
    return new Response("Signed in. You can close this tab and return to OpenMausBot.",{
      status:200,headers:{"content-type":"text/plain; charset=utf-8","set-cookie":"app=must-not-leak"},
    })
  }
  const visitsBefore=(await lab.status()).visits
  // A callback overlapping a brief scheduled power check waits instead of failing 503.
  const powerHold=Promise.withResolvers(), powerEntered=Promise.withResolvers()
  lab.onPower=async()=>{ powerEntered.resolve(); await powerHold.promise }
  const tick=lab.tick()
  await powerEntered.promise
  const okPromise=lab.mobile(callbackPath,{headers:{
    cookie:"__Host-omb-edge=forged; app=secret",
    authorization:"Bearer omb_sess_should_strip",
    "sec-fetch-site":"cross-site","sec-fetch-mode":"navigate","sec-fetch-dest":"document",
  }})
  powerHold.resolve()
  await tick
  lab.onPower=undefined
  const ok=await okPromise
  assert.equal(ok.status,200)
  assert.equal(ok.headers.get("set-cookie"),null)
  assert.equal(ok.headers.get("referrer-policy"),"no-referrer")
  assert.match(ok.headers.get("content-security-policy"),/sandbox/)
  assert.equal(await ok.text(),"Signed in. You can close this tab and return to OpenMausBot.")
  assert.equal((await lab.status()).visits,visitsBefore)

  // Stock 400 plain-text replies pass through; redirects and non-text/plain fail closed with 502.
  upstreamMode="invalid"
  assert.equal((await lab.mobile(callbackPath)).status,400)
  upstreamMode="redirect"
  assert.equal((await lab.mobile(callbackPath)).status,502)
  upstreamMode="html"
  assert.equal((await lab.mobile(callbackPath)).status,502)
  upstreamMode="ok"

  // Malformed, primary-origin, non-navigation cross-site, or missing-state callbacks are denied.
  for (const [site,path,opts] of [
    [origin,callbackPath,{}],
    [bookmark,"/mcp-oauth/callback",{}],
    [bookmark,"/mcp-oauth/callback?state=short",{}],
    [bookmark,"/mcp-oauth/callback?state="+state+"&state="+state,{}],
    [bookmark,"/mcp-oauth/callback?state="+state+"&_token=1",{}],
    [bookmark,callbackPath,{headers:{origin:bookmark}}],
    [bookmark,callbackPath,{headers:{"sec-fetch-site":"cross-site","sec-fetch-mode":"no-cors","sec-fetch-dest":"image"}}],
    [bookmark,"/mcp-oauth/callback?state="+state+"&pad="+"x".repeat(4100),{}],
  ]) {
    assert.equal((await lab.send(path,opts,site)).status,403,path)
  }

  // Sleeping Home returns 503 without waking Boat or incrementing visits, while metadata stays 200.
  lab.power={idle:true,busy:[]}
  await lab.tick()
  await lab.tick()
  assert.equal((await dashboard(lab.owner)).phase,"asleep")
  const asleepCalls=lab.calls.length
  const asleepCb=await lab.mobile(callbackPath,{headers:{
    "sec-fetch-site":"cross-site","sec-fetch-mode":"navigate","sec-fetch-dest":"document",
  }})
  assert.equal(asleepCb.status,503)
  assert.equal((await lab.mobile(metaPath)).status,200)
  assert.equal(lab.calls.length,asleepCalls)
  assert.equal((await lab.status()).resumeRequests,0)
  assert.equal((await lab.status()).visits,visitsBefore)
})

test("a background marker cannot change write, event or restricted route admission",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const renderer=await browserPolls(lab)
  const api=async(path,options={})=>{
    const r=await lab.mobile(path,{...options,headers:{...renderer.headers,...options.headers}})
    await r.text()
    return r.status
  }
  const before=lab.calls.length
  for (const path of ["/_omb/export/head","/api/cloud/power","/api/auth/pair","/api/inbox?_token=one"]) {
    assert.equal(await api(path),403)
  }
  assert.equal(lab.calls.length,before)
  for (const [path,options] of [
    ["/api/inbox/read-all",{method:"POST",headers:{origin:bookmark}}],
    ["/api/events",{}],
    ["/api/inbox?",{}],
    ["/api/inbox?ticket=unrecognized",{}],
    ["/api/inbox",{headers:{"x-omb-background":"1, 1"}}],
  ]) {
    assert.equal(await api(path,options),200)
    assert.equal(lab.calls.at(-1).headers.has("x-omb-background"),false)
  }
})

test("quiet reads preserve stock sleep responses and never relay redirects or session cookies",async t=>{
  const lab=await phoneFixture(t)
  const renderer=await browserPolls(lab)
  let upstream
  lab.onHome=(_req,url)=>url.pathname==="/api/inbox" ? upstream() : undefined
  const read=()=>lab.mobile("/api/inbox",renderer)
  upstream=()=>new Response(gzipSync('{"rows":[]}'),{encodeBody:"manual",headers:{
    "content-type":"application/json","content-encoding":"gzip","set-cookie":"stock=change; Secure",
  }})
  let r=await read()
  assert.equal(r.status,200)
  assert.equal(r.headers.has("set-cookie"),false)
  assert.equal(r.headers.has("content-encoding"),false)
  assert.deepEqual(await r.json(),{rows:[]})
  upstream=()=>Response.json({error:"asleep"},{status:503,headers:{"x-omb-cloud-power":"asleep"}})
  r=await read()
  assert.equal(r.headers.get("x-omb-cloud-power"),"asleep")
  assert.deepEqual(await r.json(),{error:"asleep"})
  upstream=()=>new Response(null,{status:303,headers:{location:bookmark+"/api/auth/session"}})
  r=await read()
  assert.equal(r.headers.get("x-omb-cloud-power"),"unconfirmed")
  assert.equal(r.headers.has("location"),false)
  await r.text()
})

test("quiet read diagnostics report fixed stages once, without request data or lifecycle noise",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const renderer=await browserPolls(lab)
  const logs=[]
  lab.captureLog=entry=>logs.push(entry.message)
  await lab.restart()
  const before=await lab.status()
  async function deferred(state="unconfirmed") {
    const r=await lab.mobile("/api/inbox",renderer)
    assert.equal(r.status,503)
    assert.equal(r.headers.get("x-omb-cloud-power"),state)
    assert.deepEqual(await r.json(),{error:state})
  }
  const type=lab.machine.type
  lab.machine.type="private-provider-value"
  await deferred()
  await deferred()
  lab.machine.type=type
  lab.onHome=(_req,url)=>url.pathname==="/api/cloud/power"
    ? new Response("private-power-value",{status:502}) : undefined
  await deferred()
  lab.onHome=(_req,url)=>url.pathname==="/api/inbox"
    ? new Response(gzipSync(Buffer.alloc(4194305)),{encodeBody:"manual",headers:{"content-encoding":"gzip"}})
    : undefined
  await deferred()
  await deferred()
  lab.onHome=(_req,url)=>url.pathname==="/api/inbox"
    ? new Response("private-home-value",{status:502}) : undefined
  const failed=await lab.mobile("/api/inbox",renderer)
  assert.equal(failed.status,502)
  await failed.text()
  lab.onHome=undefined
  lab.power={sleeping:true,idle:false}
  await deferred("asleep")
  assert.equal((await lab.status()).visits,before.visits)
  assert.equal((await lab.admin("pause",{})).status,200)
  await deferred("asleep")
  await lab.restart()
  assert.deepEqual(logs,["provider","power","response","home"].map(stage=>
    JSON.stringify({event:"quiet_read_failed",stage})))
})

test("an interrupted stock poll releases the quiet read before maintenance pause",{timeout:8000},async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  const renderer=await browserPolls(lab)
  const started=Promise.withResolvers()
  const release=Promise.withResolvers()
  lab.onHome=async(_req,url)=>{
    if (url.pathname==="/api/inbox") {
      started.resolve()
      await release.promise
      return Response.json({rows:[]})
    }
  }
  const poll=lab.signalPoll(renderer)
  try {
    await started.promise
    assert.equal((await lab.signalPoll({method:"DELETE"})).status,204)
    const stopped=await poll
    assert.equal(stopped.headers.get("x-omb-cloud-power"),"unconfirmed")
    await stopped.text()
    const r=await lab.admin("pause",{})
    assert.equal(r.status,200)
    assert.ok((await r.json()).pauseId)
  } finally { release.resolve() }
  const refused=await lab.mobile("/api/inbox",renderer)
  assert.equal(refused.headers.get("x-omb-cloud-power"),"asleep")
  await refused.text()
})

test("saved desktop probes remain quiet after Pair again over a bookmark owner login",async t=>{
  const lab=await lendingFixture(t,{ownerProfile:true})
  const visits=(await lab.status()).visits
  const at=lab.power?.lastActivityAt ?? null
  const {cloudHome,...view}=lab.desktopIdentity
  for (const [path,init,expected] of [
    [sessionPath,desktopStatus,lab.desktopIdentity],
    [inboxPath,inboxCheck,{count:2}],
    [sessionPath,desktopBackground,{...view,own:true}],
    [pollPath,desktopSharing(),{path:pollPath,body:{},secret:computerSecret,background:"1",forged:null}],
  ]) {
    const r=await lab.mobile(path,withOwner(lab,init))
    assert.equal(r.status,200)
    assert.deepEqual(await r.json(),expected)
    assert.equal(lab.calls.at(-1).headers.get("cookie"),desktopCookie+"; _port_auth=synthetic-port")
    assert.equal(lab.calls.at(-1).headers.get("x-omb-background"),"1")
  }
  assert.equal((await lab.status()).visits,visits)
  assert.equal(lab.power?.lastActivityAt ?? null,at)
  const inbox=await lab.mobile(inboxPath,withOwner(lab,desktopRead))
  assert.deepEqual(await inbox.json(),{count:2})
  assert.equal(lab.calls.at(-1).headers.get("x-omb-background"),null)
  assert.equal((await lab.status()).visits,visits+1)
  assert.ok(lab.power.lastActivityAt>0)
})

test("paired desktop with the owner login can reload Home and sign out",async t=>{
  const lab=await lendingFixture(t,{ownerProfile:true})
  const foreground=withOwner(lab,{headers:{cookie:desktopCookie+"; app=active; _port_auth=untrusted",
    accept:"text/html","sec-fetch-mode":"navigate","x-omb-cloud-signature":"untrusted"},
    redirect:"manual"})
  const before=lab.calls.length
  const root=await lab.mobile("/",foreground)
  assert.equal(root.status,200)
  assert.equal(root.headers.get("set-cookie"),null)
  assert.match(await root.text(),/Create computer link/)
  const sent=lab.calls.at(-1).headers
  assert.deepEqual(sent.get("cookie").split(";").map(v=>v.trim()),[desktopCookie,"app=active","_port_auth=synthetic-port"])
  assert.equal(sent.get("x-omb-cloud-signature"),null)
  assert.equal(lab.calls.slice(before).some(c=>c.path==="/api/cloud/pairing"),false)
  const logout=await lab.mobile("/api/auth/logout",withOwner(lab,{
    method:"POST",headers:{cookie:desktopCookie,origin:bookmark},
  }))
  assert.equal(logout.status,200)
  const signedOut=lab.calls.length
  assert.equal((await lab.mobile(sessionPath,desktopStatus)).status,403)
  assert.equal(lab.calls.length,signedOut)
})

test("owner browser and ambiguous cookies get no desktop adaptation",async t=>{
  const lab=await lendingFixture(t,{ownerProfile:true})
  const visit=async(cookie,opts)=>lab.mobile(sessionPath,withOwner(lab,{
    headers:{...opts.headers,cookie,"x-omb-cloud-signature":"untrusted"},
  }))
  const browser=await visit(lab.session,desktopBackground)
  assert.equal(browser.status,200)
  const body=await browser.json()
  assert.equal(body.owner,bindings.OWNER_EMAIL)
  assert.equal(body.cloudHome,true)
  assert.equal(body.own,undefined)
  const sent=lab.calls.at(-1).headers
  assert.equal(sent.get("x-omb-background"),"1")
  assert.equal(sent.get("x-omb-cloud-signature"),null)
  const before=lab.calls.length
  assert.equal((await visit(desktopCookie+"; "+lab.session,desktopBackground)).status,403)
  assert.equal((await lab.mobile(sessionPath,{headers:{...background,cookie:desktopCookie+"; "+lab.session}})).status,403)
  assert.equal(lab.calls.length,before)
  const r=await lab.mobile("/",{headers:{cookie:lab.owner.cookie+"; "+lab.session},redirect:"manual"})
  assert.equal(await r.text(),"app:/")
})

test("a bookmark owner cookie cannot extend a desktop grant after expiry or revocation",async t=>{
  for (const ended of ["live expiry","registry expiry","revoked"]) {
    const lab=await lendingFixture(t,{ownerProfile:true})
    lab.expired=true
    if (ended==="registry expiry") {
      lab.machine.archiveAfter=new Date(Date.now()+4501000).toISOString()
      await lab.restart(3601000)
    }
    if (ended==="revoked") {
      const r=await lab.mobile("/api/auth/sessions/"+desktopId,withOwner(lab,{
        method:"DELETE",headers:{cookie:desktopCookie,origin:bookmark},
      }))
      assert.equal(r.status,200)
    }
    const prior=lab.calls.length
    const marked=await lab.mobile(sessionPath,withOwner(lab,desktopBackground))
    assert.equal(marked.status,503)
    assert.equal(marked.headers.get("x-omb-cloud-power"),"unconfirmed")
    await marked.text()
    if (ended==="live expiry") assert.equal(lab.calls.at(-1).headers.get("x-omb-background"),"1")
    else assert.equal(lab.calls.length,prior)
    const before=lab.calls.length
    assert.deepEqual(await stockRefusalPoll(lab,lab.owner.cookie+"; "+desktopCookie),[503,"unconfirmed"])
    const descriptor=await lab.mobile(discovery,withOwner(lab,desktopBackground))
    assert.equal(descriptor.status,503)
    assert.equal(descriptor.headers.get("x-omb-cloud-power"),"unconfirmed")
    await descriptor.text()
    assert.deepEqual(await stockRefusalPoll(lab,desktopCookie),[403,null])
    assert.equal((await lab.mobile(sessionPath,desktopBackground)).status,403)
    assert.equal(lab.calls.length,before)
  }
})

test("root recovers via verified browser owner bootstrap when an edge desktop grant expires, revokes or evicts while Home still accepts the cookie",async t=>{
  for (const cause of ["registry expiry","edge revoke","eviction"]) {
    const lab=await lendingFixture(t,{ownerProfile:true})
    if (cause==="registry expiry") {
      lab.machine.archiveAfter=new Date(Date.now()+4501000).toISOString()
      await lab.restart(3601000)
      lab.sessionOverride={expiresAt:Date.now()+7200000}
    } else if (cause==="edge revoke") {
      const normal=lab.desktopReply
      lab.desktopReply=(req,path,body)=>path===sessionPath && lab.expired
        ? Response.json({code:"session_expired"},{status:401}) : normal(req,path,body)
      lab.expired=true
      assert.equal((await lab.mobile(sessionPath,withOwner(lab,desktopStatus))).status,401)
      lab.expired=false
    } else {
      const first=lab.desktopIdentity
      for (let index=0; index<32; index++) {
        await lab.open()
        lab.desktopIdentity={...first,id:"fixture-device-"+index}
        const cookie=desktopCookie.split("=")[0]+"=omb_sess_"+Buffer.alloc(32,20+index).toString("base64url")
        lab.desktopCookie=cookie+desktopSet.slice(desktopCookie.length)
        assert.equal((await lab.mobile("/api/auth/pair",desktopPost(windows))).status,200)
      }
      lab.desktopIdentity=first
    }
    const before=lab.calls.length
    assert.equal((await lab.mobile(sessionPath,desktopStatus)).status,403)
    const calls=lab.calls.length
    assert.deepEqual(await stockRefusalPoll(lab,lab.owner.cookie+"; "+desktopCookie),[503,"unconfirmed"])
    assert.equal(lab.calls.length,calls)
    assert.equal(lab.calls.length,before)
    // Wrong owner, guest, or team sessions still fail closed on the root pre-check.
    for (const bad of [
      {owner:"other@example.invalid"},
      {cloudGuest:true},
      {team:{name:"Org"}},
    ]) {
      lab.sessionOverride={expiresAt:Date.now()+7200000,...bad}
      const refused=await lab.mobile("/",withOwner(lab,{headers:{cookie:desktopCookie},redirect:"manual"}))
      assert.equal(refused.status,503,cause+" "+JSON.stringify(bad))
      assert.equal(refused.headers.get("set-cookie"),null)
    }
    lab.sessionOverride={expiresAt:Date.now()+7200000}
    const root=await lab.mobile("/",withOwner(lab,{headers:{cookie:desktopCookie},redirect:"manual"}))
    assert.equal(root.status,303,cause)
    assert.equal(root.headers.get("location"),"/")
    assert.ok(root.headers.get("set-cookie").startsWith(lab.session+";"),cause)
    const reloaded=await lab.mobile("/",{headers:{cookie:lab.owner.cookie+"; "+lab.session},redirect:"manual"})
    assert.equal(reloaded.status,200,cause)
  }
})

test("native desktop lending view proves the owner and preserves stock Cloud identity elsewhere",async t=>{
  const lab=await lendingFixture(t)
  for (const encoding of [undefined,"gzip","decoded"]) {
    lab.encoding=encoding
    const [session,descriptor]=await Promise.all([
      lab.mobile(sessionPath,desktopBackground),lab.mobile(discovery,desktopBackground),
    ])
    assert.equal(session.status,200)
    assert.equal(session.headers.get("content-encoding"),null)
    assert.equal(session.headers.get("etag"),null)
    const {cloudHome,...unchanged}=lab.desktopIdentity
    assert.deepEqual(await session.json(),{...unchanged,own:true})
    assert.equal(descriptor.status,200)
    const data=Buffer.from(await descriptor.arrayBuffer())
    assert.deepEqual(JSON.parse(data[0]===0x1f ? gunzipSync(data) : data),lab.descriptor)
  }
  lab.encoding=undefined
  assert.deepEqual(await (await lab.mobile(discovery,desktopStatus)).json(),lab.descriptor)
  for (const [path,headers] of [
    [sessionPath,{cookie:desktopCookie}],
    [sessionPath,desktopStatus.headers],
    [sessionPath,{...background,origin:undefined}],
    [sessionPath,{...background,"sec-fetch-site":"same-site"}],
    [sessionPath,{...background,"x-omb-background":"1, 1"}],
    [sessionPath+"?extra=1",background],
    [sessionPath+"?",background],
    ["/api/auth/%73ession",background],
  ]) {
    const r=await lab.mobile(path,{headers:Object.fromEntries(Object.entries(headers).filter(([,v])=>v!==undefined))})
    if (path.includes("%")) {
      assert.equal(r.headers.get("x-omb-background"),null)
      assert.doesNotMatch(await r.text(),/"own"/)
    } else assert.deepEqual(await r.json(),lab.desktopIdentity)
  }
  assert.equal((await lab.mobile(sessionPath,{headers:{...background,"sec-fetch-site":"cross-site"}})).status,403)
  assert.equal((await lab.mobile(sessionPath,{headers:{...background,cookie:""}})).status,403)
  assert.equal((await lab.send(sessionPath,desktopBackground)).status,403)
  await lab.open()
  lab.expectedPair=byQr
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,200)
  const phone=await lab.mobile(sessionPath,{headers:{...phoneHeaders,"x-omb-background":"1"}})
  assert.deepEqual(await phone.json(),{path:sessionPath,body:""})
  for (const [site,visit] of [[bookmark,lab.owner],[origin,await lab.login()]]) {
    const root=await visit("/",{redirect:"manual"})
    assert.equal(root.status,303)
    await root.text()
    const r=await visit(sessionPath,{headers:{
      cookie:visit.cookie+"; "+lab.session,origin:site,"x-omb-background":"1",
    }})
    assert.equal(r.status,200)
    assert.equal((await r.json()).cloudHome,true)
    assert.equal(lab.calls.at(-1).headers.get("x-omb-background"),"1")
    assert.equal(lab.calls.at(-1).path,sessionPath)
  }
  assert.equal(lab.calls.filter(c=>c.headers.get("x-omb-background")==="1").every(c=>
    [sessionPath,discovery].includes(c.path)),true)
})

test("native desktop lending refuses mismatched, expired, shared, hosted or team identity",async t=>{
  const lab=await lendingFixture(t)
  for (const change of [
    {kind:"loopback"},{via:"bearer"},{id:computerId},{environmentId:computerId},{scopes:["client"]},
    {expiresAt:Date.now()-1},{cloudGuest:true},{hosted:true},{team:{name:"Team"}},
    {teamSignIn:"https://team.example.com"},{speaker:"someone"},{reactor:"someone"},{owner:"owner@example.invalid"},
  ]) {
    lab.sessionOverride=change
    assert.deepEqual(await (await lab.mobile(sessionPath,desktopBackground)).json(),
      {...lab.desktopIdentity,...change})
    assert.equal((await lab.mobile(pollPath,desktopSharing())).status,403)
  }
  lab.sessionOverride=undefined
  for (const descriptor of [
    {...lab.descriptor,environmentId:computerId},{...lab.descriptor,version:"0.1.228"},
    ...[{cloudTeam:true},{cloudHome:false},{botMove:undefined},{sharedComputers:false},{selfUpdate:"desktop-managed"}]
      .map(change=>({...lab.descriptor,capabilities:{...lab.descriptor.capabilities,...change}})),
  ]) {
    lab.liveDescriptor=descriptor
    assert.deepEqual(await (await lab.mobile(sessionPath,desktopBackground)).json(),lab.desktopIdentity)
    assert.equal((await lab.mobile(pollPath,desktopSharing())).status,403)
  }
  assert.equal(lab.calls.some(c=>c.path===pollPath),false)
})

test("native desktop lending forwards only the stock POST protocol and rechecks revocation",async t=>{
  const lab=await lendingFixture(t)
  for (const path of [sharing+"/connect",pollPath,...["lease","result","disconnect"].map(a=>sharing+"/"+computerId+"/"+a)]) {
    const body={id:computerId,environmentId}
    const r=await lab.mobile(path,desktopSharing(body,{"x-omb-lease":"forged"}))
    assert.equal(r.status,200)
    assert.deepEqual(await r.json(),{path,body,secret:computerSecret,background:"1",forged:null})
  }
  for (const secret of ["","b".repeat(63),computerSecret+", "+computerSecret,"A".repeat(64)]) {
    assert.equal((await lab.mobile(pollPath,desktopSharing({},{"x-omb-computer-secret":secret}))).status,403)
  }
  for (const [path,headers] of [
    [pollPath,{"x-omb-background":"0"}],[pollPath+"?x=1",{}],[pollPath+"?",{}],
    [pollPath.replace("/poll","/%70oll"),{}],[sharing+"/"+computerId+"/forget",{}],
    [sharing+"/wrong-id/poll",{}],[sharing+"/asks",{}],[sharing+"/"+computerId+"/link",{}],
  ]) {
    const r=await lab.mobile(path,desktopSharing({},headers))
    assert.equal((await r.json()).secret,null)
    assert.equal((lab.calls.at(-1)).headers.get("x-omb-background"),null)
  }
  lab.onSession=async()=>{
    lab.onSession=null
    assert.equal((await lab.owner("/api/auth/sessions/"+desktopId,{method:"DELETE",headers:{origin:bookmark}})).status,200)
  }
  assert.equal((await lab.mobile(sessionPath,desktopBackground)).status,403)
  const before=lab.calls.length
  assert.equal((await lab.mobile(pollPath,desktopSharing())).status,403)
  assert.equal((await lab.mobile(sessionPath,desktopBackground)).status,403)
  assert.equal(lab.calls.length,before)
})

test("the saved desktop's inbox badge stays quiet without changing normal inbox reads",async t=>{
  const lab=await lendingFixture(t)
  // place-inbox-watch.mjs checks the badge every two minutes. Electron
  // includes the cookie and background marker but sends no Origin.
  for (const [headers,expected] of [
    [inboxCheck.headers,"1"],
    [{cookie:desktopCookie,"x-omb-background":"1"},"1"],
    [desktopRead.headers,null],
    [{...inboxCheck.headers,"x-omb-background":"1, 1"},null],
    [{...inboxCheck.headers,"sec-fetch-site":"same-site"},null],
  ]) {
    const r=await lab.mobile(inboxPath,{headers})
    assert.equal(r.status,200)
    assert.deepEqual(await r.json(),{count:2})
    const sent=lab.calls.at(-1)
    assert.equal(sent.path,inboxPath)
    assert.equal(sent.headers.get("x-omb-background"),expected)
    assert.equal(sent.headers.get("origin"),null)
    assert.equal(sent.headers.get("x-omb-computer-secret"),null)
  }
  const before=lab.calls.length
  for (const extra of [{cookie:desktopCookie+"x"},{origin:"https://other.example.com"},{"sec-fetch-site":"cross-site"}]) {
    assert.equal((await lab.mobile(inboxPath,{headers:{...inboxCheck.headers,...extra}})).status,403)
  }
  assert.equal(lab.calls.length,before)
})

for (const ownerProfile of [false,true]) test(
  (ownerProfile ? "paired desktop with the owner login" : "native desktop lending")
    +" is quiet through pause and sleep and a foreground visit wakes Home",async t=>{
  const lab=await lendingFixture(t,{ownerProfile})
  const request=(path,init)=>lab.mobile(path,ownerProfile ? withOwner(lab,init) : init)
  // Electron's server-status.mjs polls GET /api/auth/session every 60s without
  // x-omb-background, and Chromium strips Origin on same-origin GETs.
  const desktopStatusNoOrigin={headers:{cookie:desktopCookie,"sec-fetch-site":"same-origin"}}
  const visitsBefore=(await lab.status()).visits
  for (const path of [sessionPath,discovery]) {
    const awake=await request(path,desktopStatusNoOrigin)
    assert.equal(awake.status,200,path)
    await awake.text()
    const sent=lab.calls.at(-1)
    assert.equal(sent.path,path)
    assert.equal(sent.headers.get("x-omb-background"),"1",path)
  }
  assert.equal((await lab.status()).visits,visitsBefore)
  lab.power={idle:true,busy:[]}
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,1)
  for (const [path,init] of [[sessionPath,desktopBackground],[sessionPath,desktopStatus],
      [sessionPath,desktopStatusNoOrigin],[discovery,desktopBackground],[discovery,desktopStatus],
      [discovery,desktopStatusNoOrigin],[inboxPath,inboxCheck],[pollPath,desktopSharing()]]) {
    const r=await request(path,init)
    assert.equal(r.status,503)
    assert.equal(r.headers.get("x-omb-cloud-power"),"asleep")
    assert.deepEqual(await r.json(),{error:"asleep"})
  }
  assert.equal((await lab.status()).resumeRequests,0)
  const r=await request("/api/bots",desktopRead)
  assert.equal(r.status,503)
  assert.equal((await lab.status()).resumeRequests,1)
  lab.machine.state="idle"
  assert.equal((await request("/api/bots",desktopRead)).status,200)
  assert.equal((await request(pollPath,desktopSharing())).status,200)
  assert.equal((await lab.admin("pause",{})).status,200)
  const before=lab.calls.length
  assert.equal((await request(pollPath,desktopSharing())).headers.get("x-omb-cloud-power"),"asleep")
  assert.equal(lab.calls.length,before)
})

test("native desktop lending checks the provider when stored state is awake and refuses a frozen Home",async t=>{
  const lab=await lendingFixture(t)
  lab.machine.state="archived"
  const before=lab.calls.length
  const off=await lab.mobile(pollPath,desktopSharing())
  assert.equal(off.headers.get("x-omb-cloud-power"),"asleep")
  assert.deepEqual(lab.calls.slice(before).map(c=>c.method+":"+c.path),[
    "GET:/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID,
  ])
  lab.machine.team="another-team"
  const unavailable=await lab.mobile(pollPath,desktopSharing())
  assert.equal(unavailable.headers.get("x-omb-cloud-power"),"unconfirmed")
  assert.deepEqual(await unavailable.json(),{error:"unconfirmed"})
  lab.machine.team=null
  lab.machine.state="idle"
  lab.power={idle:true,busy:[]}
  let start, release
  const started=new Promise(resolve=>{start=resolve})
  const archive=new Promise(resolve=>{release=resolve})
  lab.onArchive=async()=>{start();await archive}
  const tick=lab.tick()
  try {
    await started
    const before=lab.calls.length
    assert.equal((await lab.mobile(pollPath,desktopSharing())).headers.get("x-omb-cloud-power"),"asleep")
    assert.equal(lab.calls.length,before)
  } finally { release() }
  await tick
  assert.equal((await lab.status()).stopRequests,1)
})

test("native desktop lending drains a delayed poll before sleep and yields to a foreground arrival",async t=>{
  for (const foreground of [false,true]) {
    const lab=await lendingFixture(t,{ownerProfile:true})
    let start, release, checked
    const started=new Promise(resolve=>{start=resolve})
    const drained=new Promise(resolve=>{release=resolve})
    const checkedPower=new Promise(resolve=>{checked=resolve})
    lab.onSharing=async path=>{if(path===pollPath){lab.onSharing=null;start();await drained}}
    const check=()=>lab.mobile(pollPath,withOwner(lab,desktopSharing()))
    const poll=check()
    try {
      await started
      lab.power={idle:true,busy:[]}
      lab.onPower=()=>checked()
      const tick=lab.tick()
      await checkedPower
      assert.equal((await check()).headers.get("x-omb-cloud-power"),"asleep")
      assert.equal(lab.calls.some(c=>c.path==="/api/cloud/power/sleep"),false)
      if (foreground) assert.equal((await lab.mobile("/api/bots",withOwner(lab,desktopRead))).status,200)
      release()
      assert.equal((await poll).status,200)
      await tick
      assert.equal((await lab.status()).stopRequests,foreground ? 0 : 1)
    } finally { release() }
  }
})

test("native desktop lending accepts job heartbeats and results during a non-idle power check",async t=>{
  const lab=await lendingFixture(t)
  let start, release
  const started=new Promise(resolve=>{start=resolve})
  const power=new Promise(resolve=>{release=resolve})
  lab.onPower=async()=>{lab.onPower=null;start();await power}
  const tick=lab.tick()
  try {
    await started
    for (const action of ["lease","result","result"]) {
      const path=sharing+"/"+computerId+"/"+action
      const r=await lab.mobile(path,desktopSharing({jobId:desktopId}))
      assert.deepEqual(await r.json(),{path,body:{jobId:desktopId},secret:computerSecret,background:"1",forged:null})
    }
  } finally { release() }
  await tick
  assert.equal((await lab.status()).stopRequests,0)
})

test("native desktop lending discards an in-flight poll reply after withdrawal",async t=>{
  const lab=await lendingFixture(t)
  let start, release
  const started=new Promise(resolve=>{start=resolve})
  const pending=new Promise(resolve=>{release=resolve})
  lab.onSharing=async()=>{start();await pending}
  const poll=lab.mobile(pollPath,desktopSharing())
  try {
    await started
    const r=await lab.owner("/api/auth/sessions/"+desktopId,{method:"DELETE",headers:{origin:bookmark}})
    assert.equal(r.status,200)
  } finally { release() }
  assert.equal((await poll).status,403)
  const before=lab.calls.length
  assert.equal((await lab.mobile(pollPath,desktopSharing())).status,403)
  assert.equal(lab.calls.length,before)
})

test("Devices keeps the HTTPS computer link and renders the native phone QR from the same offer",async t=>{
  const lab=await phoneFixture(t)
  const offer=async()=>await (await lab.owner("/api/auth/pairing",jsonPost({scopes:["admin","client"]},{origin:bookmark}))).json()
  const body=await offer()
  assert.equal(body.url,bookmark+"/pair#code="+invitation.code)
  assert.match(body.bookmarkQr.path,/^[0-9 Mhvz-]+$/)
  const qr=await (await lab.owner(androidPath,androidForm)).text()
  assert.ok(qr.includes('d="'+body.bookmarkQr.path+'"'))
  lab.inviteUrl="openmausbot://pair?address=https%3A%2F%2Fother.example.com&token="+invitation.credential
  assert.equal((await offer()).bookmarkQr,undefined)
})

const pagePath="/api/published-pages/"+"a".repeat(32)+"/"
const otherPage="/api/published-pages/"+"b".repeat(32)+"/"
const pageToken=Buffer.alloc(32,21).toString("base64url")
const assetFolder="/api/owner-page-files/"+pageToken+"/"
const assetPath=assetFolder+"nested/example%20file.css?v=1"
const pageCookie="omb_owner_page="+Buffer.alloc(32,22).toString("base64url")
const openCode=Buffer.alloc(32,23).toString("base64url")
const pageCsp=site=>`default-src ${site}; base-uri ${site}/api/owner-page-files/; sandbox allow-scripts allow-forms`

function installOwnerPage(lab, site) {
  const stock=lab.phone
  const page={live:true, signedIn:true, folder:false, cookie:false, code:false, exchanges:0}
  lab.phone=async(req,path,body)=>{
    const url=new URL(req.url)
    if (!path.startsWith("/api/published-pages/") && !path.startsWith("/api/owner-page-files/")) {
      return stock?.(req,path,body)
    }
    const marker=req.headers.get("x-omb-page-origin")
    if (marker && marker!==site) return new Response(null,{status:403})
    const cookies=req.headers.get("cookie").split(";").map(v=>v.trim())
    const admitted=cookies.includes(lab.session) || cookies.includes(desktopCookie) ||
      req.headers.get("authorization")===phoneHeaders.authorization
    const headers=marker && !page.oldRuntime ? {"x-omb-page-origin":marker} : {}
    const answer=(status,payload=null,extra={})=>new Response(req.method==="HEAD" ? null : payload,{
      status,headers:{...headers,...extra},
    })
    if (req.method==="POST" && path===pagePath+"open") {
      if (!admitted || !page.signedIn) return answer(401)
      page.code=true
      return Response.json({url:site+pagePath+"?omb_page_code="+openCode})
    }
    if (marker) {
      assert.deepEqual(cookies.sort(),["_port_auth=synthetic-port",
        ...(cookies.includes(pageCookie) ? [pageCookie] : [])].sort())
      for (const header of ["authorization","x-openmausbot-companion","x-omb-computer-secret","if-none-match"]) {
        assert.equal(req.headers.get(header),null,header)
      }
    }
    await page.beforeReply?.(req)
    if (path.startsWith("/api/owner-page-files/")) {
      assert.deepEqual(cookies,["_port_auth=synthetic-port"])
      if (!page.folder || page.folderExpired || !page.live || !page.signedIn || !path.startsWith(assetFolder)) return answer(404)
      if (req.headers.get("sec-fetch-mode")==="navigate" && req.headers.get("sec-fetch-dest")==="document") {
        return answer(303,null,{location:pagePath+path.slice(assetFolder.length)+url.search})
      }
      return answer(200,page.fileBody?.() ?? "h1{color:navy}",{
        "content-type":"text/css","content-security-policy":page.csp ?? pageCsp(site),vary:"origin",
        ...(req.headers.get("origin")==="null" ? {"access-control-allow-origin":"null"} : {}),
      })
    }
    const code=url.searchParams.get("omb_page_code")
    const live=page.live && page.signedIn && path.startsWith(pagePath)
    if (code && page.code) {
      page.code=false
      if (live && code===openCode && !page.codeExpired) {
        page.cookie=true
        page.exchanges++
        return answer(303,null,{location:path,"set-cookie":
          pageCookie+"; Path="+pagePath+"; HttpOnly; SameSite=Lax; Max-Age=86400; Secure"})
      }
    }
    if (!live || (!admitted && !(page.cookie && !page.cookieExpired && cookies.includes(pageCookie)))) return answer(401)
    page.folder=true
    return answer(200,`<!doctype html><base href="${assetFolder}"><h1>Private page</h1>`,{
      "content-type":"text/html","content-security-policy":page.csp ?? pageCsp(site),
    })
  }
  return page
}

test("owner page opens a stock code and streams files without the app sign-in",async t=>{
  const lab=await fixture(t,{metrics:true})
  const stock=installOwnerPage(lab,origin)
  lab.machine.state="ready"
  const owner=await lab.login()
  assert.equal((await owner("/app")).status,200)
  const open=()=>owner(pagePath+"open",jsonPost({},{origin,cookie:owner.cookie+"; "+lab.session}))
  assert.equal((await owner(pagePath+"open",jsonPost({},{origin}))).status,401)
  const grant=await (await open()).json()
  const from=grant.url.slice(origin.length)
  const before=await lab.status()
  const calls=lab.calls.length
  const openBrowser=()=>lab.send(from,{redirect:"manual",headers:{
    "sec-fetch-site":"none","sec-fetch-mode":"navigate","sec-fetch-dest":"document",
  }})

  const attempted=await Promise.all([openBrowser(),openBrowser()])
  assert.deepEqual(attempted.map(r=>r.status).sort(),[303,401])
  const exchanged=attempted.find(r=>r.status===303)
  assert.equal(exchanged.headers.get("location"),origin+pagePath)
  assert.equal(exchanged.headers.get("set-cookie"),
    pageCookie+"; Path="+pagePath+"; HttpOnly; SameSite=Lax; Max-Age=86400; Secure")
  assert.equal(exchanged.headers.get("referrer-policy"),"no-referrer")
  assert.equal(stock.exchanges,1)
  const view=await lab.send(pagePath,{headers:{cookie:pageCookie+"; "+lab.session}})
  assert.equal(view.status,200)
  assert.equal(view.headers.get("content-security-policy"),pageCsp(origin))
  assert.match(await view.text(),new RegExp("<base href=\""+assetFolder))
  assert.equal(view.headers.get("x-omb-page-origin"),null)

  const headers={origin:"null","sec-fetch-site":"cross-site",cookie:pageCookie+"; "+owner.cookie+"; "+lab.session,
    authorization:"Bearer synthetic-personal","x-openmausbot-companion":"1","x-omb-computer-secret":"private","if-none-match":"ignored"}
  for (const method of ["GET","HEAD"]) {
    const r=await lab.send(assetPath,{method,headers})
    assert.equal(r.status,200)
    assert.equal(r.headers.get("access-control-allow-origin"),"null")
    assert.equal(r.headers.get("access-control-allow-credentials"),null)
    assert.equal(r.headers.get("set-cookie"),null)
    assert.match(r.headers.get("cache-control"),/private, no-store/)
    assert.equal(await r.text(),method==="GET" ? "h1{color:navy}" : "")
  }
  const noOrigin=await lab.send(assetPath,{headers:{"sec-fetch-mode":"no-cors","sec-fetch-site":"cross-site"}})
  assert.equal(noOrigin.status,200)
  assert.equal(noOrigin.headers.get("access-control-allow-origin"),null)
  assert.equal(await noOrigin.text(),"h1{color:navy}")
  const navigation=await lab.send(assetPath,{redirect:"manual",headers:{
    "sec-fetch-mode":"navigate","sec-fetch-dest":"document","sec-fetch-site":"cross-site",
  }})
  assert.equal(navigation.status,303)
  assert.equal(navigation.headers.get("location"),origin+pagePath+"nested/example%20file.css?v=1")
  assert.equal((await lab.status()).visits,before.visits)
  assert.ok(lab.calls.slice(calls).every(c=>c.path.startsWith("/api/published-pages/") ||
    c.path.startsWith("/api/owner-page-files/")))
})

test("only the current Home binding receives well-formed read-only page capabilities",async t=>{
  const lab=await fixture(t,{metrics:true,bookmarkOrigin:bookmark})
  const stock=installOwnerPage(lab,origin)
  const code=pagePath+"?omb_page_code="+openCode
  const opaque={origin:"null","sec-fetch-site":"cross-site"}
  const headers={cookie:pageCookie}
  assert.equal((await lab.send(code,{redirect:"manual"})).status,503)
  assert.equal((await lab.send(assetPath,{headers:opaque})).status,503)
  assert.equal(lab.calls.length,0)
  assert.equal((await lab.status()).visits,0)
  lab.machine.state="ready"
  const owner=await lab.login()
  assert.equal((await owner("/app")).status,200)
  const before=lab.calls.length
  for (const [path,opts] of [
    [pagePath,{}],[pagePath+"open",{method:"POST",headers:{origin,cookie:pageCookie}}],
    [otherPage,{headers:{cookie:"omb_owner_page=bad"}}],
    [pagePath,{headers:{cookie:pageCookie+"; "+pageCookie}}],
    [code+"&omb_page_code="+openCode,{}],[pagePath+"?omb_page_code=short",{}],
    [code,{headers:opaque}],[code,{headers:{"sec-fetch-site":"cross-site","sec-fetch-dest":"iframe"}}],
    [assetFolder.replace(pageToken,"short")+"x.css",{headers:opaque}],
    [assetFolder+"nested%2Fx.css",{headers:opaque}],[assetFolder+"nested//x.css",{headers:opaque}],
    [assetPath+"&_token=blocked",{headers:opaque}],[assetPath+"&omb_page_code="+openCode,{headers:opaque}],
    [assetPath,{method:"OPTIONS",headers:opaque}],[assetPath,{method:"POST",headers:opaque}],
    [assetPath,{headers:{origin:"https://another.example.com"}}],
    ["/api/page-files/"+pageToken+"/x.css",{headers:opaque}],
    ["/api/auth/session",{headers:{...opaque,cookie:owner.cookie}}],
  ]) {
    const r=await lab.send(path,{redirect:"manual",...opts})
    assert.equal(r.status,403,path)
    assert.equal(r.headers.get("access-control-allow-origin"),null)
  }
  assert.equal(lab.calls.length,before)

  stock.code=true
  assert.equal((await lab.send(code,{redirect:"manual"},bookmark)).status,403)
  assert.equal(stock.code,true)
  assert.equal((await lab.send(code,{method:"HEAD",redirect:"manual"})).status,403)
  assert.equal(stock.code,true)
  assert.equal((await owner(code,{method:"HEAD",redirect:"manual"})).status,403)
  assert.equal(stock.code,true)
  stock.codeExpired=true
  assert.equal((await lab.send(code,{redirect:"manual"})).status,401)
  assert.equal(stock.exchanges,0)
  stock.codeExpired=false
  stock.oldRuntime=true
  stock.code=true
  const mixed=await lab.send(code,{redirect:"manual"})
  assert.equal(mixed.status,403)
  assert.equal(mixed.headers.get("set-cookie"),null)
  assert.equal(stock.code,false)
  stock.oldRuntime=false
  stock.code=true
  assert.equal((await lab.send(otherPage+"?omb_page_code="+openCode,{redirect:"manual"})).status,401)
  assert.equal((await lab.send(code,{redirect:"manual"})).status,401)
  stock.cookie=true
  assert.equal((await lab.send(otherPage,{headers})).status,401)
  assert.equal((await lab.send(pagePath,{headers})).status,200)
  stock.csp=pageCsp(origin)+" allow-same-origin"
  assert.equal((await lab.send(pagePath,{headers})).status,403)
  assert.equal((await lab.send(assetPath,{headers:opaque})).status,403)
  stock.csp=undefined
  stock.cookieExpired=true
  stock.folderExpired=true
  assert.equal((await lab.send(pagePath,{headers})).status,401)
  assert.equal((await lab.send(assetPath,{headers:opaque})).status,404)
  stock.cookieExpired=false
  stock.folderExpired=false
  stock.live=false
  assert.equal((await lab.send(pagePath,{headers})).status,401)
  assert.equal((await lab.send(assetPath,{headers:opaque})).status,404)
  stock.live=true
  stock.signedIn=false
  assert.equal((await lab.send(pagePath,{headers})).status,401)
  assert.equal((await lab.send(assetPath,{headers:opaque})).status,404)
  await lab.restart()
  assert.equal((await lab.send(pagePath,{headers})).status,401)
  assert.equal((await lab.status()).visits,1)
  const attempts=lab.calls.length
  lab.machine.id="bx_replaced"
  await lab.restart()
  assert.equal((await lab.send(assetPath,{headers:opaque})).status,503)
  assert.equal(lab.calls.length,attempts)
})

test("cached page capabilities cannot wake an established sleeping Home",async t=>{
  const lab=await fixture(t,{metrics:true})
  const stock=installOwnerPage(lab,origin)
  await lab.idle()
  stock.cookie=true
  assert.equal((await lab.send(pagePath,{headers:{cookie:pageCookie}})).status,200)
  await lab.tick()
  const asleep=await lab.status()
  assert.equal(asleep.stopRequests,1)
  const calls=lab.calls.length
  for (const [path,headers] of [
    [pagePath,{cookie:pageCookie}],
    [pagePath+"?omb_page_code="+openCode,{}],
    [assetPath,{origin:"null"}],
  ]) {
    assert.equal((await lab.send(path,{headers,redirect:"manual"})).status,503)
  }
  assert.equal(lab.calls.length,calls)
  assert.deepEqual(await lab.status(),asleep)
})

test("page assets already streaming drain before sleep and new reads wait",{timeout:10000},async t=>{
  const lab=await fixture(t,{metrics:true})
  const stock=installOwnerPage(lab,origin)
  await lab.idle()
  stock.folder=true
  let content, atPower, continuePower
  stock.fileBody=()=>new ReadableStream({start(controller){
    content=controller
    content.enqueue(new TextEncoder().encode("first"))
  }})
  const options={headers:{origin:"null"}}
  const reply=await lab.send(assetPath,options)
  assert.equal(reply.status,200)
  const reader=reply.body.getReader()
  assert.equal(new TextDecoder().decode((await reader.read()).value),"first")
  const checking=new Promise(resolve=>{atPower=resolve})
  const hold=new Promise(resolve=>{continuePower=resolve})
  lab.onPower=async()=>{lab.onPower=null;atPower();await hold}
  const sleep=lab.tick()
  try {
    await checking
    const calls=lab.calls.length
    assert.equal((await lab.send(assetPath,options)).status,503)
    assert.equal(lab.calls.length,calls)
    continuePower()
    // Let the controller receive the idle report while the file remains open.
    await new Promise(resolve=>setTimeout(resolve,100))
    assert.equal(lab.calls.some(c=>c.path==="/api/cloud/power/sleep"),false)
    content.enqueue(new TextEncoder().encode("last"))
    content.close()
    assert.equal(new TextDecoder().decode((await reader.read()).value),"last")
    assert.equal((await reader.read()).done,true)
  } finally { continuePower() }
  await sleep
  assert.equal((await lab.status()).stopRequests,1)
})

test("a stalled page file body is cut off and releases maintenance admission",{timeout:10000},async t=>{
  const lab=await fixture(t)
  const stock=installOwnerPage(lab,origin)
  await lab.idle()
  stock.folder=true
  stock.fileBody=()=>new ReadableStream({start(controller){
    controller.enqueue(new TextEncoder().encode("first"))
  }})
  const reply=await lab.send(assetPath,{headers:{origin:"null"}})
  assert.equal(reply.status,200)
  const reader=reply.body.getReader()
  assert.equal(new TextDecoder().decode((await reader.read()).value),"first")
  assert.equal((await lab.admin("pause",{})).status,409)
  await assert.rejects(reader.read())
  assert.equal((await lab.admin("pause",{})).status,200)
})

test("a delayed page reply cannot cross a maintenance pause and a lost exchange is spent",{timeout:10000},async t=>{
  const lab=await fixture(t,{metrics:true})
  const stock=installOwnerPage(lab,origin)
  lab.machine.state="ready"
  const owner=await lab.login()
  assert.equal((await owner("/app")).status,200)
  const code=pagePath+"?omb_page_code="+openCode
  stock.code=true
  let arrived,release
  const waiting=new Promise(resolve=>{arrived=resolve})
  const delayed=new Promise(resolve=>{release=resolve})
  stock.beforeReply=async()=>{arrived();await delayed}
  const opening=lab.send(code,{redirect:"manual"})
  try {
    await waiting
    assert.equal((await lab.admin("pause",{})).status,409)
    assert.equal((await lab.send(code,{redirect:"manual"})).status,503)
  } finally {release()}
  const closed=await opening
  assert.equal(closed.status,503)
  assert.equal(closed.headers.get("set-cookie"),null)
  assert.equal(stock.exchanges,1)
  assert.equal(stock.code,false)
  assert.equal((await lab.admin("pause",{})).status,200)
  assert.equal((await lab.status()).visits,1)
})

test("paired desktop and device opens still use Home's authenticated grant endpoint",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  await lab.open()
  lab.expectedPair=windows
  assert.equal((await lab.mobile("/api/auth/pair",desktopPost(windows))).status,200)
  await lab.open()
  lab.expectedPair=byQr
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,200)
  const stock=installOwnerPage(lab,bookmark)
  for (const [headers,credential] of [
    [{cookie:desktopCookie,origin:bookmark},"cookie"],
    [phoneHeaders,"authorization"],
  ]) {
    const r=await lab.mobile(pagePath+"open",jsonPost({},headers))
    assert.equal(r.status,200)
    const mint=lab.calls.at(-1)
    assert.equal(mint.path,pagePath+"open")
    assert.ok(mint.headers.get(credential).includes(headers[credential]))
    assert.equal(mint.headers.get("x-omb-page-origin"),null)
    const link=(await r.json()).url
    assert.equal(link,bookmark+pagePath+"?omb_page_code="+openCode)
    const visits=(await lab.status()).visits
    const exchange=await lab.mobile(link.slice(bookmark.length),{redirect:"manual"})
    assert.equal(exchange.status,303)
    assert.equal((await lab.status()).visits,visits)
  }
  assert.equal(stock.exchanges,2)
})

test("Devices extends compressed and decoded bookmark shells without changing other pages",async t=>{
  const {gzipSync,gunzipSync}=await import("node:zlib")
  const lab=await phoneFixture(t)
  const stock=lab.phone
  const html="<!doctype html><html><head><title>Home</title></head><body>"+"home ".repeat(512)+"</body></html>"
  let mode="gzip"
  let validators
  lab.phone=(req,path,body)=>{
    if (path!=="/" && path!=="/other") return stock(req,path,body)
    validators=["if-none-match","if-modified-since"].map(k=>req.headers.has(k))
    const bytes=mode==="gzip" ? gzipSync(html) : Buffer.from(html)
    return new Response(bytes,{encodeBody:"manual",headers:{
      "content-type":"text/html; charset=utf-8","content-length":String(bytes.length),
      "content-security-policy":"frame-ancestors 'none'","x-frame-options":"DENY",
      etag:'W/"stock"',vary:"Accept-Encoding",
      ...(mode==="plain"?{}:{"content-encoding":"gzip"}),
    }})
  }
  for(const [site,path,encoding] of [[origin,"/","gzip"],[bookmark,"/other","gzip"],
      [bookmark,"/","gzip"],[bookmark,"/","decoded"],[bookmark,"/","plain"]]){
    mode=encoding
    const login=await lab.send("/_omb/login",{method:"POST",body:"key="+key,
      headers:{origin:site,"content-type":"application/x-www-form-urlencoded"},redirect:"manual"},site)
    const cookie=login.headers.get("set-cookie").split(";")[0]+"; "+lab.session
    const r=await lab.send(path,{headers:{cookie,"accept-encoding":"gzip","if-none-match":'W/"stock"',
      "if-modified-since":"Fri, 01 Jan 2021 12:00:00 GMT"},redirect:"manual"},site)
    assert.equal(r.status,200)
    assert.equal(r.headers.get("content-security-policy"),"frame-ancestors 'none'")
    assert.equal(r.headers.get("x-frame-options"),"DENY")
    const raw=Buffer.from(await r.arrayBuffer())
    const decoded=(raw[0]===31 && raw[1]===139 ? gunzipSync(raw) : raw).toString()
    if (site===bookmark && path==="/") {
      assert.deepEqual(validators,[false,false])
      assert.equal(decoded.split("Create computer link").length,2,encoding)
      assert.ok(decoded.includes("<title>Home</title>"))
      assert.equal(r.headers.get("etag"),null)
      assert.equal(r.headers.get("content-encoding"),null)
    } else {
      assert.deepEqual(validators,[true,true])
      assert.equal(decoded,html)
      assert.equal(r.headers.get("etag"),'W/"stock"')
    }
  }
})

if (process.env.OMB_EDGE_BROWSER_TEST==="1") {
  test("Devices browser pairs from the bookmark and scans the actual SVG",{timeout:60000},async t=>{
    const {deviceBrowser}=await import("./browser/devices.mjs")
    await deviceBrowser(t,{phoneFixture,windows,invitation,key,bookmark})
  })
}

const androidPath="/_omb/android"
const androidForm={method:"POST",body:"create=1",headers:{origin:bookmark,"content-type":"application/x-www-form-urlencoded"}}

test("Android QR requires the bookmark owner, a deliberate action and a live Home session",async t=>{
  const lab=await phoneFixture(t)
  const primary=await lab.login()
  const before=lab.calls.length
  for (const opts of [{},androidForm,{headers:phoneHeaders}]) {
    assert.equal((await lab.mobile(androidPath,opts)).status,403)
    assert.equal((await primary(androidPath,opts)).status,403)
  }
  const prompt=await lab.owner(androidPath)
  assert.equal(prompt.status,200)
  const html=await prompt.text()
  assert.match(html,/Create Android QR/)
  assert.doesNotMatch(html,/<svg|omb_pair_|<script/)
  const style=createHash("sha256").update(html.match(/<style>([^<]+)<\/style>/)[1]).digest("base64")
  assert.ok(prompt.headers.get("content-security-policy").includes("style-src 'sha256-"+style+"'"))
  assert.equal(prompt.headers.get("referrer-policy"),"same-origin")
  for (const opts of [{...androidForm,body:"create=0"}, {...androidForm,body:"x".repeat(33)},
    {...androidForm,headers:{...androidForm.headers,origin}},jsonPost({}, {origin:bookmark}),
    {...androidForm,headers:{"content-type":"application/x-www-form-urlencoded"}},
    {...androidForm,headers:{...androidForm.headers,"sec-fetch-site":"cross-site"}}]) {
    assert.equal((await lab.owner(androidPath,opts)).status,403)
  }
  assert.equal((await lab.owner(androidPath+"?create=1",androidForm)).status,403)
  assert.equal(lab.calls.length,before)
  lab.refuseOffer=true
  const refused=await lab.owner(androidPath,androidForm)
  assert.equal(refused.status,403)
  assert.doesNotMatch(await refused.text(),/private denial|svg|omb_pair_/)
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,401)
})

test("Android QR is rendered in the Worker from the stock direct invite and is single use",async t=>{
  const lab=await phoneFixture(t)
  const reply=await lab.owner(androidPath,androidForm)
  assert.equal(reply.status,200)
  assert.deepEqual(lab.inviteRequest,{scopes:["admin","client"],ttlMs:120000,label:"Android"})
  assert.match(reply.headers.get("cache-control"),/no-store/)
  assert.match(reply.headers.get("content-security-policy"),/frame-ancestors 'none'/)
  const html=await reply.text()
  assert.match(html,/<svg .*<path d="M4 4h1v1h-1z/)
  assert.ok(html.includes(invitation.code))
  assert.doesNotMatch(html,/omb_pair_|omb_sess_|<script|<img|openmausbot:\/\//)
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,200)
  assert.equal((await lab.mobile("/api/auth/pair",jsonPost(byCode))).status,401)
})

test("Android QR never advertises an unexpected destination or credential",async t=>{
  const lab=await phoneFixture(t)
  const expected="openmausbot://pair?address="+encodeURIComponent(bookmark)+"&token="+invitation.credential
  for (const invite of [expected.replace("bookmark","other"),expected+"x",expected+"&name=X&hosts=other",expected+"#x"]) {
    lab.inviteUrl=invite
    const r=await lab.owner(androidPath,androidForm)
    assert.equal(r.status,503)
    assert.doesNotMatch(await r.text(),/svg|omb_pair_/)
  }
})

test("phone discovery and unknown invitations cannot cause a Boat start",async t=>{
  const lab=await phoneFixture(t)
  lab.machine.state="archived"
  assert.deepEqual(await (await lab.mobile("/api/health")).json(),{app:"openmausbot"})
  assert.equal((await lab.mobile(discovery)).status,403)
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,401)
  assert.equal((await lab.mobile("/api/auth/pair",jsonPost(byCode))).status,401)
  assert.equal((await lab.mobile("/api/bots",{headers:phoneHeaders})).status,403)
  assert.equal((await lab.mobile("/api/events?ticket="+streamTicket)).status,403)
  assert.equal((await lab.send("/api/pair",jsonPost(byQr))).status,403)
  assert.equal(lab.calls.length,0)
})

test("phone QR, retry, fresh bearer after object restart, single-use events and removal",async t=>{
  const lab=await phoneFixture(t)
  await lab.open()
  const base=lab.calls.length
  assert.deepEqual(await (await lab.mobile(discovery)).json(),{environmentId:"fixture",label:new URL(bookmark).host,version:"1.2.3",
    capabilities:{remoteSessions:true,jobs:true,cloudHome:true,selfUpdate:"operator"}})
  for(const headers of [{origin:bookmark},{cookie:"some=value"},phoneHeaders,{"sec-fetch-site":"cross-site"}]){
    assert.equal((await lab.mobile("/api/pair",jsonPost(byQr,headers))).status,403)
  }
  for(const input of [{...byCode,browser:true},{...byCode,cookie:true},{code:"7KQ2-M9XD-H4TA"},{}]){
    assert.equal((await lab.mobile("/api/auth/pair",jsonPost(input))).status,401)
  }
  assert.equal((await lab.mobile("/api/pair?x",jsonPost(byQr))).status,403)
  assert.equal((await lab.mobile("/api/pair",jsonPost({...byQr,deviceName:"x".repeat(9000)}))).status,403)
  assert.equal(lab.calls.length,base)
  for(let n=0;n<2;n++){
    const reply=await lab.mobile("/api/pair",jsonPost(byQr))
    assert.equal(reply.status,200)
    assert.equal(reply.headers.get("set-cookie"),null)
    assert.equal((await reply.json()).token,phoneToken)
  }
  const paired=lab.calls.length
  assert.equal((await lab.mobile(discovery)).status,200)
  assert.equal((await lab.mobile("/api/auth/pair",jsonPost(byCode))).status,401)
  assert.equal((await lab.mobile("/api/pair",jsonPost({...byQr,pairRequestId:"new-attempt"}))).status,401)
  assert.equal((await lab.mobile("/",{headers:phoneHeaders})).status,401)
  for(const path of ["/_omb/status","/api/cloud/power","/api/auth/pair","/api/bots?_token=fixture","/api/auth/pairing"]){
    assert.equal((await lab.mobile(path,{headers:phoneHeaders})).status,403,path)
  }
  assert.equal((await lab.send("/api/bots",{headers:phoneHeaders})).status,403)
  assert.equal(lab.calls.length,paired)
  await lab.restart()
  const app=await lab.mobile("/api/bots",{headers:{...phoneHeaders,"x-openmausbot-companion":"1"}})
  assert.equal((await app.json()).path,"/api/bots")
  assert.equal(app.headers.get("set-cookie"),null)
  const ticket=await lab.mobile("/api/auth/stream-ticket",jsonPost({},phoneHeaders))
  assert.equal((await ticket.json()).ticket,streamTicket)
  const stream="/api/events?ticket="+streamTicket
  assert.equal((await lab.mobile(stream+"&ticket=other")).status,403)
  assert.equal(await (await lab.mobile(stream)).text(),"data: live\n\n")
  assert.equal((await lab.mobile(stream)).status,403)
  assert.equal((await lab.owner("/api/auth/sessions/phone",{method:"DELETE",headers:{origin:bookmark}})).status,200)
  const removed=lab.calls.length
  assert.equal((await lab.mobile(discovery)).status,403)
  assert.equal((await lab.mobile("/api/bots",{headers:phoneHeaders})).status,403)
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,401)
  assert.equal(lab.calls.length,removed)
})

test("saved phone can confirm the same Home while it sleeps until the grant expires",async t=>{
  const lab=await phoneFixture(t)
  await lab.open()
  const identity=await (await lab.mobile(discovery)).json()
  assert.equal((await lab.mobile("/api/auth/pair",jsonPost(byCode))).status,200)
  lab.machine.state="archived"
  await lab.restart(601000)
  const before=lab.calls.length
  const saved=await lab.mobile(discovery)
  assert.equal(saved.status,200)
  assert.deepEqual(await saved.json(),identity)
  await lab.restart(3601000)
  assert.equal((await lab.mobile(discovery)).status,403)
  assert.equal(lab.calls.length,before)
})

test("link code accepts pasted separators and preserves the stock JSON",async t=>{
  const lab=await phoneFixture(t)
  await lab.open()
  lab.expectedPair={...byCode,code:" 7kQ2\tm9Xd\u00a0H4tP "}
  assert.equal((await lab.mobile("/api/auth/pair",jsonPost(lab.expectedPair))).status,200)
})

test("phone accepts the stock HTTPS QR link and app link in the credential field",async t=>{
  for (const credential of [bookmark+"/pair#code="+invitation.code,
    "openmausbot://pair?address="+encodeURIComponent(bookmark)+"&token="+invitation.credential]) {
    const lab=await phoneFixture(t)
    await lab.open()
    lab.expectedPair={...byQr,credential}
    assert.equal((await lab.mobile("/api/pair",jsonPost(lab.expectedPair))).status,200)
  }
})

test("Home can use the Android User-Agent to classify a typed-code device",async t=>{
  const lab=await phoneFixture(t)
  await lab.open()
  const agent="OpenMausBot Android/1.0"
  assert.equal((await lab.mobile("/api/auth/pair",jsonPost(byCode,{"user-agent":agent}))).status,200)
  assert.equal(lab.pairAgent,agent)
})

test("phone link code reaches Home, rejected pair grants nothing, expired session stops visits",async t=>{
  const lab=await phoneFixture(t)
  await lab.open()
  lab.pairStatus=401
  assert.equal((await lab.mobile("/api/auth/pair",jsonPost(byCode))).status,401)
  assert.equal((await lab.mobile("/api/bots",{headers:phoneHeaders})).status,403)
  lab.pairStatus=null
  const paired=await lab.mobile("/api/auth/pair",jsonPost(byCode))
  assert.equal((await paired.json()).session.id,"phone")
  const reply=await lab.mobile("/api/bots",jsonPost({example:true},phoneHeaders))
  assert.deepEqual(JSON.parse((await reply.json()).body),{example:true})
  lab.expired=true
  assert.equal((await lab.mobile("/api/auth/session",{headers:phoneHeaders})).status,401)
  assert.equal((await lab.mobile("/api/bots",{headers:phoneHeaders})).status,403)
})

test("phone invitation cancelled during delayed pairing cannot register the reply",async t=>{
  const lab=await phoneFixture(t)
  await lab.open()
  lab.onPair=async()=>{
    const reply=await lab.owner("/api/auth/pairing/test-offer",{method:"DELETE",headers:{origin:bookmark}})
    assert.equal(reply.status,200)
  }
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,401)
  assert.equal((await lab.mobile("/api/bots",{headers:phoneHeaders})).status,403)
  await lab.open()
  await lab.restart(601000)
  const before=lab.calls.length
  assert.equal((await lab.mobile("/api/auth/pair",jsonPost(byCode))).status,401)
  assert.equal(lab.calls.length,before)
})

test("phone session can wake once and logout removes later wake permission",async t=>{
  const lab=await phoneFixture(t)
  await lab.open()
  assert.equal((await lab.mobile("/api/pair",jsonPost(byQr))).status,200)
  await lab.restart()
  Object.assign(lab.machine,{state:"stopped",stop:{status:"completed"},archiveAfter:null,access:"owner"})
  const read=()=>lab.mobile("/api/bots",{headers:phoneHeaders})
  const before=lab.calls.length
  await lab.mobile("/api/bots",{headers:{authorization:"Bearer omb_sess_"+"A".repeat(43)}})
  assert.equal(lab.calls.length,before)
  await Promise.all([read(),read()])
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
  lab.machine.state="idle"
  lab.machine.archiveAfter=new Date(Date.now()+900000).toISOString()
  assert.equal((await read()).status,200)
  assert.equal((await lab.mobile("/api/auth/logout",jsonPost({},phoneHeaders))).status,200)
  const after=lab.calls.length
  assert.equal((await read()).status,403)
  assert.equal(lab.calls.length,after)
})

const linkPairPath="/api/bot-link/pair"
const linkSyncPath="/api/bot-link/sync"
const linkFilePath="/api/bot-link/file?id=task&way=sent&index=0&name=hello+there.txt"
const fileLimit=100*1024*1024
const linkPlace={id:"home-workspace",name:"Home"}
const linkPeer={id:"linked-computer",name:"Desktop"}
const linkServer={id:"linked-server",name:"Server"}
const linkBody={computer:linkPeer,name:"Home",kind:"computer"}
const serverBody={computer:linkServer,name:"Home",kind:"server"}
const linkBackground={"x-omb-background":"1"}
const linkLevel={"x-omb-bot-link":"3"}
const linkAuth=(token,site=origin)=>({authorization:"Bearer "+token,origin:site})
const linkSync=(token,{site=origin,payload={ack:0,frames:[],wait:25000},headers={}}={})=>
  jsonPost(payload,{...linkAuth(token,site),...linkBackground,...linkLevel,...headers})
const linkUpload=(token,body,headers={})=>({method:"PUT",body,duplex:"half",headers:{
  ...linkAuth(token),"content-type":"application/octet-stream",...headers,
}})

function installBotLink(lab) {
  lab.linkCalls=()=>lab.calls.filter(c=>c.path.startsWith("/api/bot-link/"))
  lab.onHome=async(req,url)=>{
    const call=lab.calls.at(-1)
    if (url.pathname===discovery && call.headers.get("x-omb-background")==="1") {
      assert.equal(req.method,"GET")
      assert.equal(req.headers.get("cookie"),"_port_auth=synthetic-port")
      assert.equal(req.headers.has("authorization"),false)
      return Response.json({environmentId:linkPlace.id,label:"private label",platform:"linux",version:"0.1.227",
        capabilities:{cloudHome:true,botLink:3,botLinkInvite:1,...lab.linkCapabilities}})
    }
    if (!url.pathname.startsWith("/api/bot-link/")) return
    const override=await lab.onLink?.(call)
    if (override) return override
    if (url.pathname===linkPairPath) {
      if (req.method==="DELETE") return Response.json({ok:true})
      assert.equal(req.method,"POST")
      const parsed=JSON.parse(call.body)
      assert.equal(typeof parsed.computer?.id,"string")
      assert.ok(parsed.computer.id.length>0)
      assert.equal(typeof parsed.computer?.name,"string")
      assert.equal(typeof parsed.name,"string")
      if (parsed.invite) assert.equal(parsed.kind,"server")
      const token="omb_sess_"+randomBytes(32).toString("base64url")
      return Response.json(parsed.invite
        ? {invite:token,place:linkPlace,expiresInMs:600000}
        : {token,place:linkPlace})
    }
    if (url.pathname===linkSyncPath) return Response.json({session:"one",frames:[]},{headers:linkLevel})
    return Response.json({ok:true})
  }
}

async function linkFixture(t) {
  const lab=await fixture(t,{metrics:true,bookmarkOrigin:bookmark})
  installBotLink(lab)
  lab.machine.state="idle"
  const owner=await lab.login()
  await (await owner("/app")).text()
  lab.owner=owner
  lab.pair=async(input=linkBody,headers=linkBackground)=>{
    const response=await owner(linkPairPath,jsonPost(input,{cookie:owner.cookie+"; "+lab.session,origin,...headers}))
    assert.equal(response.status,200,await response.clone().text())
    return response.json()
  }
  lab.unlink=(peer=linkPeer.id)=>owner(linkPairPath+"?"+new URLSearchParams({computer:peer}),{
    method:"DELETE",headers:{cookie:owner.cookie+"; "+lab.session,origin,...linkBackground},
  })
  lab.registry=async()=>(await lab.controller("https://test-link.invalid/")).json()
  return lab
}

test("bot-link captures only successful stock owner pairing and keeps its digest across an object restart",async t=>{
  const lab=await linkFixture(t)
  const before=await lab.status()
  const paired=await lab.pair()
  assert.deepEqual(paired.place,linkPlace)
  const pair=lab.linkCalls()[0]
  assert.equal(pair.headers.get("cookie"),lab.session+"; _port_auth=synthetic-port")
  assert.equal(pair.headers.get("origin"),boat)
  assert.equal(pair.headers.get("x-omb-background"),"1")
  assert.equal((await lab.status()).visits,before.visits)
  const persisted=await lab.registry()
  assert.equal(persisted.grants.length,1)
  assert.equal(persisted.grants[0].site,origin)
  assert.equal(persisted.grants[0].peer,linkPeer.id)
  assert.ok(!JSON.stringify(persisted).includes(paired.token))
  assert.ok(!JSON.stringify(persisted).includes(lab.session))
  await lab.restart()
  const exchange=await lab.send(linkSyncPath,linkSync(paired.token,{headers:{
    "x-omb-runtime":"forged","x-openmausbot-companion":"forged",
  }}))
  assert.equal(exchange.status,200,await exchange.clone().text())
  assert.equal(exchange.headers.get("x-omb-bot-link"),"3")
  assert.deepEqual(await exchange.json(),{session:"one",frames:[]})
  const sent=lab.linkCalls().at(-1)
  assert.equal(sent.headers.get("authorization"),"Bearer "+paired.token)
  assert.equal(sent.headers.get("cookie"),"_port_auth=synthetic-port")
  assert.equal(sent.headers.get("x-omb-bot-link"),"3")
  assert.equal(sent.headers.get("x-omb-background"),"1")
  assert.equal(sent.headers.get("x-openmausbot-companion"),null)
  assert.equal(sent.headers.get("x-omb-runtime"),bindings.RUNTIME_TOKEN)
  assert.equal((await lab.status()).visits,before.visits)

  const leaked="omb_sess_"+randomBytes(32).toString("base64url")
  const leakedInvite="omb_sess_"+randomBytes(32).toString("base64url")
  for (const [status,answer,expected] of [
    [403,{error:"owner refused",token:leaked},403],
    [200,{token:"invalid",place:linkPlace},502],
    [200,{invite:leakedInvite,place:linkPlace,expiresInMs:600000},502],
  ]) {
    lab.onLink=()=>Response.json(answer,{status})
    const reply=await lab.owner(linkPairPath,jsonPost(linkBody,{cookie:lab.owner.cookie+"; "+lab.session,origin}))
    assert.equal(reply.status,expected)
    await reply.text()
  }
  lab.onLink=null
  assert.equal((await lab.registry()).grants.length,1)
  assert.equal((await lab.send(linkSyncPath,linkSync(leaked))).status,403)
  assert.equal((await lab.send(linkPairPath,jsonPost(serverBody,linkAuth(leakedInvite)))).status,403)
})

test("paired desktop can issue a bot-link token at the bookmark without an edge owner cookie",async t=>{
  const lab=await phoneFixture(t,{ownerProfile:true})
  await lab.open()
  lab.expectedPair=windows
  const desktop=await lab.mobile("/api/auth/pair",desktopPost(windows))
  assert.equal(desktop.status,200)
  await desktop.text()
  installBotLink(lab)
  const before=(await lab.status()).visits
  const response=await lab.mobile(linkPairPath,jsonPost({computer:linkPeer,name:"Home"},{
    cookie:desktopCookie,origin:bookmark,...linkBackground,
  }))
  assert.equal(response.status,200,await response.clone().text())
  const {token}=await response.json()
  assert.equal((await lab.send(linkSyncPath,linkSync(token))).status,403)
  const sync=await lab.mobile(linkSyncPath,linkSync(token,{site:bookmark}))
  assert.equal(sync.status,200,await sync.clone().text())
  await sync.text()
  assert.equal((await lab.status()).visits,before)
})

test("bot-link rejects unrecorded, mixed, cross-origin and cross-route bearer requests before Boat",async t=>{
  const lab=await linkFixture(t)
  const {token}=await lab.pair()
  const auth=linkAuth(token)
  const before=lab.calls.length
  const wrong="omb_sess_"+randomBytes(32).toString("base64url")
  for (const [path,opts,site] of [
    [linkSyncPath,linkSync(wrong)],
    [linkSyncPath,linkSync(token,{site:bookmark}),bookmark],
    [linkSyncPath,linkSync(token,{headers:{origin:bookmark}})],
    [linkSyncPath,linkSync(token,{headers:{cookie:lab.owner.cookie+"; "+lab.session}})],
    [linkSyncPath,linkSync(token,{headers:{"x-omb-background":"1, 1"}})],
    [linkSyncPath,linkSync(token,{headers:{"content-encoding":"gzip"}})],
    [linkSyncPath+"?x=1",linkSync(token)],
    [linkSyncPath+"?",linkSync(token)],
    [linkSyncPath.replace("/sync","/%73ync"),linkSync(token)],
    [linkSyncPath+"/",linkSync(token)],
    ["/api/bot-link/Sync",linkSync(token)],
    [linkSyncPath,{headers:auth}],
    [linkFilePath,{method:"HEAD",headers:auth}],
    [linkPairPath,jsonPost(linkBody,auth)],
    [linkPairPath,{method:"DELETE",headers:auth}],
    ["/api/bot-link/commands",{headers:auth}],
    ["/api/auth/session",{headers:{...auth,cookie:lab.owner.cookie+"; "+lab.session}}],
    ["/api/inbox",{headers:{...auth,origin:bookmark}},bookmark],
    ["/api/bot-link/commands",{headers:linkAuth(phoneToken,bookmark)},bookmark],
  ]) {
    const response=await lab.send(path,opts,site)
    assert.equal(response.status,403,path)
    await response.body?.cancel()
  }
  assert.equal(lab.calls.length,before)
  const foreground=linkSync(token)
  delete foreground.headers["x-omb-background"]
  const scoped=await lab.send(linkSyncPath,foreground)
  assert.equal(scoped.status,200)
  await scoped.text()
  assert.equal(lab.linkCalls().at(-1).headers.get("x-omb-background"),"1")
  const normal=await lab.owner("/api/bots",{headers:linkLevel})
  assert.equal(normal.status,200)
  assert.equal(lab.calls.at(-1).headers.has("x-omb-bot-link"),false)
})

test("stock invite discovery is quiet and a server invite is single-use and bound to its named server",async t=>{
  const lab=await linkFixture(t)
  const before=await lab.status()
  const inspect=()=>lab.send(discovery,{headers:linkBackground})
  const descriptor=await inspect()
  assert.deepEqual(await descriptor.json(),{environmentId:linkPlace.id,capabilities:{botLink:3,botLinkInvite:1}})
  lab.linkCapabilities={cloudTeam:true}
  assert.equal((await inspect()).status,404)
  const {invite,expiresInMs}=await lab.pair({...serverBody,invite:true})
  assert.equal(expiresInMs,600000)
  const beforeInvite=lab.linkCalls().length
  assert.equal((await lab.send(linkSyncPath,linkSync(invite))).status,403)
  assert.equal((await lab.send(linkFilePath,{headers:linkAuth(invite)})).status,403)
  assert.equal(lab.linkCalls().length,beforeInvite)

  const wrong=await lab.send(linkPairPath,jsonPost({...serverBody,computer:linkPeer},linkAuth(invite)))
  assert.equal(wrong.status,403)
  await wrong.text()
  assert.equal(lab.linkCalls().length,beforeInvite)
  const replay=()=>lab.send(linkPairPath,jsonPost(serverBody,linkAuth(invite)))
  assert.equal((await replay()).status,403)
  const next=await lab.pair({...serverBody,invite:true})
  const admitted=()=>lab.send(linkPairPath,jsonPost(serverBody,{...linkAuth(next.invite),...linkLevel}))
  const replies=await Promise.all([admitted(),admitted()])
  assert.deepEqual(replies.map(r=>r.status).sort(),[200,403])
  const {token}=await replies.find(r=>r.ok).json()
  const stock=lab.linkCalls().at(-1)
  assert.equal(stock.headers.get("x-omb-bot-link"),"3")
  assert.equal(stock.headers.get("x-omb-background"),"1")
  assert.equal(stock.headers.get("cookie"),"_port_auth=synthetic-port")
  assert.equal((await lab.send(linkSyncPath,linkSync(token))).status,200)
  assert.equal((await lab.status()).visits,before.visits)
})

test("bot-link grants fail closed on peer replacement, unlink, goodbye, logout and Home auth refusal",async t=>{
  const lab=await linkFixture(t)
  const sync=token=>lab.send(linkSyncPath,linkSync(token))
  const {token:replaced}=await lab.pair()
  const {token:unlinked}=await lab.pair()
  assert.equal((await sync(replaced)).status,403)
  const otherBody={...linkBody,computer:{...linkPeer,id:"other-peer"}}
  const {token:other}=await lab.pair(otherBody)
  // A malformed targeted unlink leaves unrelated peers intact.
  const malformedUnlink=await lab.owner(linkPairPath+"?"+new URLSearchParams({computer:"x".repeat(201)}),{
    method:"DELETE",headers:{cookie:lab.owner.cookie+"; "+lab.session,origin,...linkBackground},
  })
  assert.equal(malformedUnlink.status,200)
  await malformedUnlink.text()
  assert.equal((await sync(unlinked)).status,200)
  assert.equal((await sync(other)).status,200)
  await (await lab.unlink()).text()
  assert.equal((await sync(unlinked)).status,403)
  assert.equal((await sync(other)).status,200)
  // Unlink-all (no computer query parameter) revokes every active grant.
  const {token:another}=await lab.pair()
  const unlinkAll=await lab.owner(linkPairPath,{
    method:"DELETE",headers:{cookie:lab.owner.cookie+"; "+lab.session,origin,...linkBackground},
  })
  assert.equal(unlinkAll.status,200)
  await unlinkAll.text()
  assert.equal((await lab.registry()).grants.length,0)
  assert.equal((await sync(another)).status,403)
  assert.equal((await sync(other)).status,403)
  const {token:byePeer}=await lab.pair(otherBody)
  const bye=await lab.send(linkSyncPath,linkSync(byePeer,{payload:{ack:0,frames:[{t:"bye"}],wait:0}}))
  assert.equal(bye.status,200)
  await bye.text()
  assert.equal((await sync(byePeer)).status,403)

  for (const status of [401,403]) {
    const {token}=await lab.pair()
    lab.onLink=call=>call.path===linkSyncPath ? Response.json({error:"session ended"},{status}) : undefined
    const refused=await sync(token)
    assert.equal(refused.status,status)
    await refused.text()
    const before=lab.calls.length
    assert.equal((await sync(token)).status,403)
    assert.equal(lab.calls.length,before)
  }
  lab.onLink=null
  const {token}=await lab.pair()
  await lab.pair({...serverBody,invite:true})
  const logout=await lab.owner("/api/auth/logout",{method:"POST",headers:{cookie:lab.owner.cookie+"; "+lab.session,origin}})
  assert.equal(logout.status,200)
  await logout.text()
  assert.equal((await lab.registry()).grants.length,0)
  assert.equal((await sync(token)).status,403)
})

test("logout fences a delayed pairing response and unlink aborts a pending exchange", {timeout:8000},async t=>{
  const lab=await linkFixture(t)
  let started, release
  let pending=new Promise(resolve=>{started=resolve})
  let gate=new Promise(resolve=>{release=resolve})
  lab.onLink=async call=>{
    if (call.path===linkPairPath && call.method==="POST") { started(); await gate }
  }
  const pair=lab.owner(linkPairPath,jsonPost(linkBody,{cookie:lab.owner.cookie+"; "+lab.session,origin,...linkBackground}))
  try {
    await pending
    await (await lab.owner("/api/auth/logout",{method:"POST",headers:{cookie:lab.owner.cookie+"; "+lab.session,origin}})).text()
  } finally { release() }
  assert.equal((await pair).status,502)
  assert.equal((await lab.registry()).grants.length,0)
  lab.onLink=null

  const {token}=await lab.pair()
  pending=new Promise(resolve=>{started=resolve})
  gate=new Promise(resolve=>{release=resolve})
  lab.onLink=async call=>{
    if (call.path===linkSyncPath) { started(); await gate }
  }
  const exchange=lab.send(linkSyncPath,linkSync(token))
  try {
    await pending
    await (await lab.unlink()).text()
    assert.equal((await exchange).status,403)
  } finally { release() }
})

test("bot-link evicts the oldest grant, expires invites and links, and requires the current machine binding",async t=>{
  const lab=await linkFixture(t)
  const first=(await lab.pair()).token
  let newest
  for (let n=0;n<32;n++) {
    newest=(await lab.pair({...linkBody,computer:{...linkPeer,id:"peer-"+n}})).token
  }
  const before=lab.calls.length
  assert.equal((await lab.registry()).grants.length,32)
  assert.equal((await lab.send(linkSyncPath,linkSync(first))).status,403)
  assert.equal(lab.calls.length,before)
  assert.equal((await lab.send(linkSyncPath,linkSync(newest))).status,200)

  const {invite}=await lab.pair({...serverBody,invite:true})
  await lab.restart(600001)
  const expired=lab.calls.length
  assert.equal((await lab.send(linkPairPath,jsonPost(serverBody,linkAuth(invite)))).status,403)
  assert.equal(lab.calls.length,expired)
  const previous=lab.machine.id
  lab.machine.id="bx_00000000"
  await lab.restart()
  assert.equal((await lab.send(linkSyncPath,linkSync(newest))).status,403)
  assert.equal(lab.calls.length,expired)

  // Restoring the previous binding must not revive cleared grants.
  lab.machine.id=previous
  await lab.restart()
  assert.equal((await lab.send(linkSyncPath,linkSync(newest))).status,403)
  assert.equal(lab.calls.length,expired)

  const {token:expiring}=await lab.pair()
  await lab.restart(30*86400000+1)
  const expiredLink=lab.calls.length
  assert.equal((await lab.send(linkSyncPath,linkSync(expiring))).status,403)
  assert.equal(lab.calls.length,expiredLink)
})

test("bot-link sync never starts a stopped, unready, sleeping or paused Home",async t=>{
  const lab=await linkFixture(t)
  const {token}=await lab.pair()
  const before=await lab.status()
  const exchange=()=>lab.send(linkSyncPath,linkSync(token))
  for (const [state,power] of [["archived",{}],["starting",{}],["idle",{sleeping:true}]]) {
    lab.machine.state=state
    lab.power=power
    const response=await exchange()
    assert.equal(response.status,503)
    await response.text()
  }
  lab.machine.state="idle"
  lab.power={idle:true,busy:[]}
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,1)
  const noCalls=lab.calls.length
  assert.equal((await exchange()).headers.get("x-omb-cloud-power"),"asleep")
  assert.equal((await lab.admin("pause",{})).status,200)
  assert.equal((await exchange()).headers.get("x-omb-cloud-power"),"asleep")
  assert.equal(lab.calls.length,noCalls)
  assert.equal((await lab.status()).visits,before.visits)
  assert.equal((await lab.status()).resumeRequests,before.resumeRequests)
  assert.equal(lab.linkCalls().length,1)
})

for (const mode of ["sleep","pause"]) test("a held bot-link exchange yields immediately to "+mode,{timeout:8000},async t=>{
  const lab=await linkFixture(t)
  const {token}=await lab.pair()
  let started,release
  const pending=new Promise(resolve=>{started=resolve})
  const hold=new Promise(resolve=>{release=resolve})
  lab.onLink=async call=>{
    if (call.path===linkSyncPath) { started(); await hold }
  }
  const exchange=()=>lab.send(linkSyncPath,linkSync(token))
  const poll=exchange()
  try {
    await pending
    if (mode==="sleep") {
      let negotiations=0
      lab.onSleep=()=>++negotiations===1 ? new Response(null,{status:409}) : null
      lab.power={idle:true,busy:[]}
      await lab.tick()
      assert.equal(negotiations,2)
      assert.equal((await lab.status()).stopRequests,1)
    } else {
      assert.equal((await lab.admin("pause",{})).status,200)
    }
    assert.equal((await poll).headers.get("x-omb-cloud-power"),"asleep")
    assert.equal((await exchange()).headers.get("x-omb-cloud-power"),"asleep")
    assert.equal(lab.linkCalls().filter(c=>c.path===linkSyncPath).length,1)
  } finally { release() }
})

function fileChunks(size) {
  const data=new Uint8Array(1024*1024).fill(41)
  let remaining=size
  return new ReadableStream({
    pull(controller) {
      const length=Math.min(remaining,data.length)
      if (!length) return controller.close()
      controller.enqueue(data.subarray(0,length))
      remaining-=length
    },
  })
}

test("bot-link streams its file probes and binary transfers with the upstream 100 MiB limit", {timeout:30000},async t=>{
  const lab=await linkFixture(t)
  const {token}=await lab.pair()
  const visits=(await lab.status()).visits
  const read=(suffix="")=>lab.send(linkFilePath+suffix,{headers:linkAuth(token)})
  const write=body=>lab.send(linkFilePath,linkUpload(token,body))
  let received=0
  let interrupted=false
  lab.onLinkFile=async(req,url)=>{
    assert.equal(req.headers.get("cookie"),"_port_auth=synthetic-port")
    assert.equal(req.headers.get("authorization"),"Bearer "+token)
    assert.equal(req.headers.get("x-omb-background"),"1")
    assert.equal(url.searchParams.get("name"),"hello there.txt")
    if (req.method==="PUT") {
      received=0
      try { for await (const chunk of req.body) received+=chunk.length }
      catch { interrupted=true; return new Response(null,{status:400}) }
      return Response.json({ok:true})
    }
    if (url.searchParams.has("probe")) return Response.json({have:true})
    if (url.searchParams.has("too-big")) return new Response("large",{
      headers:{"content-length":String(fileLimit+1),"content-type":"application/octet-stream"},
    })
    if (url.searchParams.has("medium")) return new Response(fileChunks(2*1024*1024),{
      headers:{"content-type":"application/octet-stream"},
    })
    if (url.searchParams.has("stream")) return new Response(fileChunks(fileLimit+1),{
      headers:{"content-type":"application/octet-stream"},
    })
    return new Response(new Uint8Array([0,1,2,255]),{headers:{
      "content-type":"application/octet-stream","set-cookie":"must-not-leak=1",
    }})
  }
  assert.deepEqual(await (await read("&probe=1&bytes=4")).json(),{have:true})
  const file=await read()
  assert.equal(file.headers.get("set-cookie"),null)
  assert.deepEqual(new Uint8Array(await file.arrayBuffer()),new Uint8Array([0,1,2,255]))
  const medium=await read("&medium=1")
  assert.equal(medium.status,200)
  const mediumBytes=new Uint8Array(await medium.arrayBuffer())
  assert.equal(mediumBytes.length,2*1024*1024)
  assert.equal(mediumBytes[0],41)
  assert.equal(mediumBytes.at(-1),41)
  assert.equal((await read("&too-big=1")).status,413)
  const large=await read("&stream=1")
  let readCount=0
  await assert.rejects(async()=>{for await (const chunk of large.body) readCount+=chunk.length})
  assert.ok(readCount<=fileLimit)

  assert.deepEqual(await (await write(fileChunks(fileLimit))).json(),{ok:true})
  assert.equal(received,fileLimit)
  const upload=await write(fileChunks(fileLimit+1))
  assert.equal(upload.status,413,await upload.clone().text())
  assert.ok(received<=fileLimit)
  assert.ok(interrupted || received<fileLimit)
  const before=lab.linkCalls().length
  const declared=await lab.controller("https://test-link.invalid/oversized",{headers:{
    "x-test-link-auth":linkAuth(token).authorization,
  }})
  assert.equal(declared.status,413,await declared.clone().text())
  await declared.text()
  assert.equal(lab.linkCalls().length,before)
  assert.equal((await lab.status()).visits,visits)
})

for (const mode of ["sleep","pause"]) test("a bot-link file already in progress drains before "+mode,{timeout:8000},async t=>{
  const lab=await linkFixture(t)
  const {token}=await lab.pair()
  let started,finish
  const pending=new Promise(resolve=>{started=resolve})
  lab.onLinkFile=()=>new Response(new ReadableStream({
    start(controller) {
      controller.enqueue(new Uint8Array([1]))
      finish=()=>controller.close()
      started()
    },
  }))
  const read=()=>lab.send(linkFilePath,{headers:linkAuth(token)})
  const file=read()
  let tick
  try {
    await pending
    if (mode==="pause") {
      assert.equal((await lab.admin("pause",{})).status,409)
    } else {
      const checked=new Promise(resolve=>{lab.onPower=resolve})
      lab.power={idle:true,busy:[]}
      tick=lab.tick()
      await checked
      assert.equal(lab.calls.some(c=>c.path==="/api/cloud/power/sleep"),false)
    }
    const before=lab.linkCalls().length
    assert.equal((await read()).status,503)
    assert.equal((await lab.send(linkSyncPath,linkSync(token))).status,503)
    assert.equal(lab.linkCalls().length,before)
  } finally { finish() }
  assert.deepEqual(new Uint8Array(await (await file).arrayBuffer()),new Uint8Array([1]))
  if (mode==="pause") {
    assert.equal((await lab.admin("pause",{})).status,200)
  } else {
    await tick
    assert.equal((await lab.status()).stopRequests,1)
  }
})

test("bot-link preserves a stock sleep reply and rejects redirects without losing the live grant",async t=>{
  const lab=await linkFixture(t)
  const {token}=await lab.pair()
  const exchange=()=>lab.send(linkSyncPath,linkSync(token))
  lab.onLink=()=>Response.json({error:"asleep"},{status:503,headers:{"x-omb-cloud-power":"asleep"}})
  const asleep=await exchange()
  assert.equal(asleep.status,503)
  assert.equal(asleep.headers.get("x-omb-cloud-power"),"asleep")
  assert.deepEqual(await asleep.json(),{error:"asleep"})

  lab.onLink=()=>new Response(null,{status:307,headers:{location:origin+"/api/auth/session"}})
  const redirect=await exchange()
  assert.equal(redirect.status,502)
  assert.equal(redirect.headers.get("location"),null)
  lab.onLink=null
  const ready=await exchange()
  assert.equal(ready.status,200)
  await ready.text()
})

test("bot-link cancellation releases the held request without withdrawing its grant",{timeout:8000},async t=>{
  const lab=await linkFixture(t)
  const {token}=await lab.pair()
  let started,release
  const pending=new Promise(resolve=>{started=resolve})
  const hold=new Promise(resolve=>{release=resolve})
  lab.onLink=async call=>{
    if (call.path===linkSyncPath) { started(); await hold }
  }
  const interrupted=lab.controller("https://test-abort.invalid/bot-link",
    jsonPost({ack:0,frames:[],wait:25000},{"x-test-link-auth":linkAuth(token).authorization}))
  try {
    await Promise.race([pending,interrupted.then(async reply=>assert.fail(await reply.text()))])
    assert.equal((await lab.signalPoll({method:"DELETE"})).status,204)
    assert.equal((await interrupted).status,503)
  } finally { release() }
  lab.onLink=null
  const retry=await lab.send(linkSyncPath,linkSync(token))
  assert.equal(retry.status,200)
  await retry.text()
})

test("bot-link serializes pairing for the same peer across origins and accepts a retry",{timeout:8000},async t=>{
  const lab=await linkFixture(t)
  const alias=await lab.login(bookmark)
  let started,release
  const pending=new Promise(resolve=>{started=resolve})
  const hold=new Promise(resolve=>{release=resolve})
  lab.onLink=async call=>{
    if (call.path===linkPairPath) { started(); await hold }
  }
  const first=lab.pair()
  const pairedAtAlias=()=>alias(linkPairPath,jsonPost(linkBody,{cookie:alias.cookie+"; "+lab.session,origin:bookmark,...linkBackground}))
  try {
    await pending
    const overlap=await pairedAtAlias()
    assert.equal(overlap.status,409)
    await overlap.text()
    assert.equal(lab.linkCalls().length,1)
  } finally { release() }
  const {token:old}=await first
  lab.onLink=null
  const retry=await pairedAtAlias()
  assert.equal(retry.status,200)
  const {token}=await retry.json()
  assert.equal((await lab.send(linkSyncPath,linkSync(old))).status,403)
  const exchange=await lab.send(linkSyncPath,linkSync(token,{site:bookmark}),bookmark)
  assert.equal(exchange.status,200)
  await exchange.text()
})

const manage="/_omb/manage"
const dashboardPath=manage+"/data"
const manualWakePath=manage+"/wake"
const postFrom=origin=>({method:"POST",headers:{origin},redirect:"manual"})
const navigationHeaders={accept:"text/html","sec-fetch-mode":"navigate","sec-fetch-dest":"document"}

function assertPrivate(body) {
  for (const secret of [key,bindings.EXPORT_KEY,bindings.BOAT_ORIGIN,bindings.BOAT_API_KEY,
    bindings.BOAT_PORT_AUTH,bindings.OWNER_EMAIL,bindings.OMB_CLOUD_BOOTSTRAP_SECRET,
    bindings.RUNTIME_TOKEN,desktopId,phoneToken,desktopCookie,"private-key","private-report"]) {
    assert.ok(!body.includes(secret))
  }
  assert.doesNotMatch(body,/omb_sess_|omb_pair_|__Host-omb-edge|pauseId|lastActivation|sha256|signatureHash/i)
}

async function ownerDocument(response,status) {
  assert.equal(response.status,status)
  assert.equal(response.headers.get("x-robots-tag"),"noindex, nofollow")
  assert.match(response.headers.get("cache-control"),/no-store/)
  const csp=response.headers.get("content-security-policy")
  const text=await response.text()
  for (const directive of ["default-src 'none'","frame-ancestors 'none'","base-uri 'none'","form-action 'self'"]) {
    assert.ok(csp.includes(directive))
  }
  assert.doesNotMatch(csp,/unsafe-|https?:/)
  for (const tag of ["style","script"]) {
    const source=text.split("<"+tag+">")[1].split("</"+tag+">")[0]
    assert.ok(csp.includes(tag+"-src 'sha256-"+createHash("sha256").update(source).digest("base64")+"'"))
  }
  assert.match(text,/prefers-color-scheme:dark/)
  assertPrivate(text)
  return text
}

test("owner login keeps a safe destination through the prompt, cold wake and stock session redirect",async t=>{
  const lab=await fixture(t,{bookmarkOrigin:bookmark})
  const path="/inbox/thread%20one?q=a%2Bb&sort=old&sort=new"
  const escaped=path.replaceAll("&","&amp;")
  for (const entry of [path,"/_omb/login?"+new URLSearchParams({next:path})]) {
    const prompt=await lab.send(entry,{headers:navigationHeaders},bookmark)
    assert.equal(prompt.headers.get("referrer-policy"),"same-origin")
    const html=await ownerDocument(prompt,401)
    assert.ok(html.includes('name="next" value="'+escaped+'"'))
    assert.match(html,/label for="key"/)
    assert.match(html,/aria-controls="key"/)
    assert.match(html,/current-password/)
  }
  const login=await lab.send("/_omb/login",{method:"POST",redirect:"manual",
    headers:{origin:bookmark,"content-type":"application/x-www-form-urlencoded"},
    body:new URLSearchParams({key,next:path}).toString()},bookmark)
  assert.equal(login.status,303)
  assert.equal(login.headers.get("location"),path)
  assert.equal(lab.calls.length,0)
  const cookie=login.headers.get("set-cookie").split(";")[0]
  const open=()=>lab.send(path,{headers:{...navigationHeaders,cookie},redirect:"manual"},bookmark)
  const waiting=await open()
  assert.equal(waiting.headers.get("refresh"),"5")
  assert.equal(waiting.headers.get("retry-after"),"5")
  assert.match(waiting.headers.get("content-security-policy"),/connect-src 'self'/)
  const body=await ownerDocument(waiting,503)
  assert.match(body,/Waking your Home…/)
  assert.ok(body.includes('href="'+escaped+'"'))
  assert.ok(body.includes('fetch("/_omb/ready"'))
  assert.ok(body.includes('location.replace(retryLink.getAttribute("href"))'))
  assert.ok(body.includes("setInterval(check, 1000)"))
  assert.equal((await lab.send(path,{headers:{cookie,accept:"application/json"}},bookmark)).headers.get("refresh"),null)
  lab.machine.state="idle"
  const paired=await open()
  assert.equal(paired.status,303)
  assert.equal(paired.headers.get("location"),path)
  assert.equal(paired.headers.get("set-cookie").split(";")[0],lab.session)
  const app=await lab.send(path,{headers:{...navigationHeaders,cookie:cookie+"; "+lab.session}},bookmark)
  assert.equal(await app.text(),"app:"+path)
})

test("owner login rejects ambiguous, external, secret-bearing and looping return paths on GET and POST",async t=>{
  const lab=await fixture(t)
  const submit=(values,query="")=>lab.send("/_omb/login"+query,{method:"POST",redirect:"manual",
    headers:{origin,"content-type":"application/x-www-form-urlencoded"},
    body:new URLSearchParams([["key",key],...values.map(v=>["next",v])]).toString()})
  for (const next of ["", "https://other.invalid/", "//other.invalid", "/\\other.invalid", "/%2fother.invalid",
    "/%5cevil", "/a/..//other.invalid","/_OMB/login?x", "/%5fomb/login", "/a/../_omb/login",
    "/_omb/login/retry", "/a\r\nX-Test: x", "/a%0Ab", "/a%00b", "/a?key="+key,
    "/?omb_page_code="+key, "/?_token="+key, "/api/owner-page-files/"+key+"/file"]) {
    const form=await lab.send("/_omb/login?"+new URLSearchParams({next}))
    const html=await ownerDocument(form,401)
    assert.ok(html.includes('name="next" value="/"'))
    assert.equal((await submit([next])).headers.get("location"),"/")
  }
  assert.equal((await submit(["/one","/two"])).headers.get("location"),"/")
  assert.equal((await submit([],"?next=/_omb/manage")).headers.get("location"),manage)
  assert.equal(lab.calls.length,0)
})

test("owner dashboard and logout enforce host-bound cookies, POST origins and zero-wake reads",async t=>{
  const lab=await fixture(t,{bookmarkOrigin:bookmark,metrics:true,probeAlarm:true})
  for (const site of [origin,bookmark]) {
    const prompt=await ownerDocument(await lab.send(manage,{},site),401)
    assert.ok(prompt.includes('name="next" value="/_omb/manage"'))
    const visit=await lab.login(site)
    const page=await visit(manage)
    assert.match(page.headers.get("content-security-policy"),/connect-src 'self'/)
    assert.equal(page.headers.get("referrer-policy"),"same-origin")
    const html=await ownerDocument(page,200)
    for (const text of ["Refresh","Wake Home Now","Back to Home","Pair Android","Sign Out","/_omb/logout",
      "Idle sleep","Stay awake 2h","Allow sleep","Awake Time &amp; Sleep Efficiency","/_omb/manage/settings"]) {
      assert.ok(html.includes(text))
    }
    if (site===origin) {
      const pairPath="/_omb/login?next=/_omb/android"
      assert.ok(html.includes('href="'+bookmark+pairPath+'"'))
      const headers={...navigationHeaders,"sec-fetch-site":"cross-site"}
      const login=await ownerDocument(await lab.send(pairPath,{headers},bookmark),401)
      assert.ok(login.includes('name="next" value="/_omb/android"'))
      assert.equal((await lab.send(manage,{headers},bookmark)).status,403)
    } else {
      assert.ok(html.includes('href="/_omb/android"'))
    }
    const other=site===origin ? bookmark : origin
    assert.equal((await visit(dashboardPath,{},other)).status,403)
    assert.equal((await lab.send(dashboardPath,{},site)).status,403)
    assert.equal((await lab.controller(site+dashboardPath)).status,403)
    for (const action of [manualWakePath,"/_omb/logout"]) {
      assert.equal((await visit(action)).status,403)
      assert.equal((await lab.send(action,postFrom(site),site)).status,403)
      assert.equal((await lab.controller(site+action,postFrom(site))).status,403)
      for (const headers of [{},{origin:other},{origin:site,"sec-fetch-site":"cross-site"},
        {origin:site,cookie:desktopCookie},{origin:site,cookie:visit.cookie+"; "+visit.cookie}]) {
        assert.equal((await visit(action,{method:"POST",headers,redirect:"manual"})).status,403)
      }
    }
    const response=await visit(dashboardPath)
    assert.equal(response.status,200)
    assert.match(response.headers.get("cache-control"),/no-store/)
    const data=await response.json()
    assertPrivate(JSON.stringify(data))
    assert.equal(data.boatMachineId,bindings.BOAT_MACHINE_ID)
    assert.equal(data.phase,"asleep")
    assert.equal(data.wakeAt,null)
    assert.deepEqual(data.home,{status:"asleep"})
    assert.deepEqual(data.r2,{available:false})
    assert.equal((await lab.status()).visits,0)
    assert.equal(await lab.alarm(),null)
    const out=await visit("/_omb/logout",postFrom(site))
    assert.equal(out.status,303)
    assert.equal(out.headers.get("location"),"/")
    assert.equal(out.headers.get("set-cookie"),"__Host-omb-edge=; Max-Age=0; HttpOnly; Secure; SameSite=Lax; Path=/")
  }
  assert.equal(lab.calls.length,0)
})

test("owner dashboard reads sleeping backup, budget, alarm and wake receipt without changing state",async t=>{
  const lab=await fixture(t,{metrics:true,probeAlarm:true})
  await lab.idle()
  await lab.tick()
  await lab.tick()
  assert.equal((await lab.send(wokePath,wokeRequest())).status,204)
  const n=lab.calls.length
  lab.noWrites=true
  await lab.restart()
  const before=await lab.status()
  const data=await (await lab.visit(dashboardPath)).json()
  assertPrivate(JSON.stringify(data))
  assert.equal(data.phase,"asleep")
  assert.equal(data.archiveBytes,lab.data.length)
  assert.equal(data.generation,1)
  assert.equal(data.stopRequests,1)
  assert.equal(data.storageBytes,before.dbBytes)
  assert.deepEqual(data.archiveBudget,{used:3,limit:16384})
  assert.equal(data.wakeAt,await lab.alarm())
  assert.deepEqual(data.lastHomeWake,before.lastHomeWake)
  assert.deepEqual(data.home,{status:"asleep"})
  assert.equal(lab.calls.length,n)
  assert.equal((await lab.status()).visits,before.visits)
})

test("owner dashboard lists a real R2 bucket and caps pagination at five pages",async t=>{
  const lab=await fixture(t,{files:true})
  await lab.files.put("private-key","abc")
  await lab.files.put("another","12345")
  const visit=await lab.login()
  const usage=async()=>{
    const result=await (await visit(dashboardPath)).json()
    assertPrivate(JSON.stringify(result))
    return result.r2
  }
  assert.deepEqual(await usage(),{available:true,objectCount:2,totalBytes:8,truncated:false})
  lab.filePages=true
  await lab.restart()
  assert.deepEqual(await usage(),{available:true,objectCount:5000,totalBytes:15000,truncated:true})
  assert.equal(lab.calls.length,0)
})

function reports(path) {
  const now=Date.now()
  if (path==="/api/cloud/health") return Response.json({v:1,version:"private-report",at:now,bootedAt:now-600000,
    system:{disk:{totalBytes:9000,freeBytes:1500}},clock:{v:1,errorMs:-5,measuredAt:now}})
  return Response.json({v:1,at:now,box:"bwrap",checks:"5/7",failed:["keyring-denied","private-report"],
    hardening:{seccomp:"on",hidepid:true}})
}

test("owner dashboard projects signed live reports, handles pinned box and drops unavailable or oversized replies",async t=>{
  const lab=await fixture(t,{metrics:true,probeAlarm:true})
  await lab.idle()
  const before=await lab.status()
  const alarm=await lab.alarm()
  const n=lab.calls.length
  lab.power={idle:false,busy:["private-report"],nextDueAt:Date.now()+60000}
  lab.report=reports
  const read=async()=>{
    const data=await (await lab.visit(dashboardPath)).json()
    assertPrivate(JSON.stringify(data))
    assert.equal(data.phase,"awake")
    return data.home
  }
  const live=await read()
  assert.deepEqual(live,{status:"awake",disk:{totalBytes:9000,freeBytes:1500},clock:{errorMs:-5},
    box:"bwrap",checks:{passed:5,total:7,warnings:1},seccomp:"on",power:{idle:false,busy:1,reasons:[],nextDueAt:lab.power.nextDueAt}})
  assert.deepEqual(lab.calls.slice(n).map(c=>c.path),["/api/v1/sandboxes/"+lab.machine.id,
    "/api/cloud/power","/api/cloud/health","/api/cloud/box"])
  for (const reply of [()=>new Response("private-report",{status:500}),()=>new Response("x".repeat(65537)),()=>Response.json({})]) {
    lab.report=reply
    assert.deepEqual(await read(),{status:"unavailable"})
  }
  lab.machine.state="archived"
  assert.deepEqual(await read(),{status:"asleep"})
  assert.ok(lab.calls.slice(n).every(c=>c.method==="GET"))
  assert.equal(await lab.alarm(),alarm)
  assert.equal((await lab.status()).visits,before.visits)
})

test("the hashed dashboard renders only fixed busy codes and falls back to the count",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.report=reports
  const codes=["turn","run","handoff","live-call","computer","due-soon","maintenance","recent-activity","recent-work","just-woke"]
  const unknown=["private-report","turn: private-key","RUN","run ","computer/secret","<script>"]
  const html=await ownerDocument(await lab.visit(manage),200)
  const element=()=>({
    dataset:{},children:[],addEventListener(){},
    append(...items){this.children.push(...items)},
    replaceChildren(){this.children=[]},
  })
  const elements={}
  const document={createElement:element,getElementById:id=>elements[id]??=element()}
  for (const [busy,reasons,label] of [
    [[...unknown,...codes,...codes],codes,"Busy ("+codes.join(", ")+")"],
    [["maintenance","private-report","recent-activity"],["maintenance","recent-activity"],"Busy (maintenance, recent-activity)"],
    [unknown,[],"Busy ("+unknown.length+")"],
    [[],[],"Idle"],
  ]) {
    lab.power={idle:!busy.length,busy}
    const data=await dashboard(lab.visit)
    assertPrivate(JSON.stringify(data))
    assert.deepEqual(data.home.power,{idle:!busy.length,busy:busy.length,reasons,nextDueAt:null})
    await runInNewContext(html.split("<script>")[1].split("</script>")[0],{
      document,window:{},fetch:async()=>Response.json(data),
    })
    const row=elements.live.children.find(row=>row.children[0].textContent==="Power")
    assert.equal(row.children[1].textContent,label)
  }
})

test("owner dashboard stops live reads on a concurrent maintenance pause and hides pause IDs",{timeout:8000},async t=>{
  const lab=await fixture(t)
  await lab.idle()
  const gate=Promise.withResolvers()
  const start=Promise.withResolvers()
  lab.report=async path=>{start.resolve(); await gate.promise; return reports(path)}
  const pending=lab.visit(dashboardPath)
  await start.promise
  try {
    assert.equal((await lab.admin("pause",{})).status,409)
  } finally { gate.resolve() }
  assert.deepEqual((await (await pending).json()).home,{status:"asleep"})
  assert.equal(lab.calls.at(-1).path,"/api/cloud/health")
  const {pauseId}=await (await lab.admin("pause",{})).json()
  const n=lab.calls.length
  const data=await (await lab.visit(dashboardPath)).json()
  assertPrivate(JSON.stringify(data))
  assert.ok(!JSON.stringify(data).includes(pauseId))
  assert.equal(data.phase,"paused")
  assert.equal((await lab.visit(manualWakePath,postFrom(origin))).status,409)
  assert.equal(lab.calls.length,n)
})

test("manual owner wake shares admission, capacity checks and durable resume suppression",async t=>{
  const lab=await fixture(t,{bookmarkOrigin:bookmark})
  const visit=await lab.login(bookmark)
  const wake=()=>visit(manualWakePath,postFrom(bookmark))
  lab.capacity.nextStartDollars=1
  assert.equal((await wake()).status,503)
  assert.ok(lab.calls.every(c=>c.method==="GET"))
  lab.capacity=limits()
  assert.equal((await wake()).status,202)
  await lab.restart()
  assert.equal((await wake()).status,202)
  const data=await (await visit(dashboardPath)).json()
  assert.equal(data.phase,"starting")
  assert.equal(data.resumeRequests,1)
  assert.equal(data.resumeAccepted,1)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
  lab.machine.state="idle"
  assert.equal((await wake()).status,200)
})

test("owner dashboard counts only active browser, device and link grants, never their identifiers",async t=>{
  const lab=await lendingFixture(t,{ownerProfile:true})
  lab.expectedPair=byCode
  await lab.open()
  assert.equal((await lab.mobile("/api/auth/pair",jsonPost(byCode))).status,200)
  const counts=async lab=>{
    const data=await (await lab.owner(dashboardPath)).json()
    assertPrivate(JSON.stringify(data))
    return data.grants
  }
  assert.deepEqual(await counts(lab),{browsers:1,phones:1,desktops:1,botLinks:0,unclassified:0})
  await lab.restart(3601000)
  assert.deepEqual(await counts(lab),{browsers:0,phones:0,desktops:0,botLinks:0,unclassified:0})
  const linked=await linkFixture(t)
  await linked.pair()
  assert.equal((await counts(linked)).botLinks,1)
  await linked.unlink()
  assert.equal((await counts(linked)).botLinks,0)
})

test("owner dashboard releases live admission on a stalled report and recovers on refresh",{timeout:10000},async t=>{
  const lab=await fixture(t)
  await lab.idle()
  const gate=Promise.withResolvers()
  lab.report=async path=>{
    if (path.endsWith("/box")) await gate.promise
    return reports(path)
  }
  try {
    const data=await (await lab.visit(dashboardPath)).json()
    assert.deepEqual(data.home,{status:"unavailable"})
  } finally { gate.resolve() }
  assert.equal((await (await lab.visit(dashboardPath)).json()).home.status,"awake")
  assert.equal((await lab.admin("pause",{})).status,200)
})

test("owner dashboard does not contact Home during a protected stop",{timeout:8000},async t=>{
  const lab=await fixture(t)
  await lab.idle()
  const gate=Promise.withResolvers()
  const started=Promise.withResolvers()
  lab.onArchive=async()=>{started.resolve(); await gate.promise}
  const tick=lab.tick()
  await started.promise
  try {
    const n=lab.calls.length
    const data=await (await lab.visit(dashboardPath)).json()
    assert.equal(data.phase,"stopping")
    await asleepStream(await lab.visit("/api/events"))
    await asleepStream(await lab.visit(previewPath))
    assert.equal((await lab.visit(settingsPath,settingsRequest({stayAwakeMinutes:120}))).status,409)
    assert.deepEqual(await (await lab.visit(readyPath)).json(),{ready:false,phase:"stopping"})
    assert.deepEqual(data.home,{status:"asleep"})
    assert.equal(lab.calls.length,n)
  } finally { gate.resolve() }
  await tick
  assert.equal((await lab.status()).stopRequests,1)
})

test("owner dashboard bounds a stalled R2 listing and tolerates an alarm read failure",{timeout:8000},async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.report=reports
  lab.stallFiles=true
  lab.failAlarmRead=true
  await lab.restart()
  const reply=await lab.visit(dashboardPath)
  assert.equal(reply.status,200)
  const data=await reply.json()
  assert.equal(data.boatMachineId,bindings.BOAT_MACHINE_ID)
  assert.equal(data.wakeAt,null)
  assert.deepEqual(data.r2,{available:false})
  assert.equal(data.home.status,"awake")
})

const readyPath="/_omb/ready"
const settingsPath=manage+"/settings"
const settingsRequest=(value,site=origin)=>({
  method:"POST",headers:{origin:site,"content-type":"application/json"},
  body:typeof value==="string" ? value : JSON.stringify(value),
})
const dashboard=async visit=>(await visit(dashboardPath)).json()

test("owner readiness and settings require canonical routes and host-bound owner authorization",async t=>{
  const lab=await fixture(t,{bookmarkOrigin:bookmark,metrics:true,probeAlarm:true})
  for (const site of [origin,bookmark]) {
    const visit=await lab.login(site)
    const other=site===origin ? bookmark : origin
    const post=settingsRequest({idleMinutes:5},site)
    for (const [path,opts] of [[readyPath,{}],[settingsPath,post]]) {
      assert.equal((await lab.send(path,opts,site)).status,403)
      assert.equal((await lab.controller(site+path,opts)).status,403)
      assert.equal((await visit(path,opts,other)).status,403)
      assert.equal((await visit(path+"?x",opts)).status,403)
      assert.equal((await visit(path.replaceAll("_","%5F"),opts)).status,403)
      for (const extra of [{origin:other},{"sec-fetch-site":"cross-site"},{cookie:desktopCookie},
        {authorization:"Bearer "+bindings.EXPORT_KEY},{"content-encoding":"gzip"}]) {
        assert.equal((await visit(path,{...opts,headers:{...opts.headers,...extra}})).status,403)
      }
    }
    assert.equal((await visit(settingsPath)).status,403)
    assert.equal((await visit(readyPath,post)).status,403)
    for (const headers of [{"content-type":"application/json"},{origin:site,"content-type":"text/plain"}]) {
      assert.equal((await visit(settingsPath,{...post,headers})).status,403)
    }
    const response=await visit(readyPath)
    assert.match(response.headers.get("cache-control"),/no-store/)
    assert.equal(response.headers.get("x-robots-tag"),"noindex, nofollow")
    assert.deepEqual(await response.json(),{ready:false,phase:"asleep"})
    assert.equal((await visit(settingsPath,post)).status,204)
  }
  assert.equal((await lab.status()).visits,0)
  assert.equal(await lab.alarm(),null)
  assert.equal(lab.calls.length,0)
})

test("owner readiness completes an interrupted wake without extra visits, resumes or idle stops",async t=>{
  const lab=await fixture(t,{metrics:true,probeAlarm:true,bookmarkOrigin:bookmark})
  const visit=await lab.login(bookmark)
  const poll=async()=>(await visit(readyPath)).json()
  const starting={ready:false,phase:"starting"}
  assert.equal((await visit("/app")).status,503)
  const retry=await lab.alarm()
  assert.deepEqual(await poll(),starting)
  assert.equal(await lab.alarm(),retry)
  await lab.restart(100_000)
  assert.deepEqual(await poll(),starting)
  lab.machine.state="idle"
  lab.health={}
  assert.deepEqual(await poll(),starting)
  assert.deepEqual(await poll(),starting)
  lab.health={app:"openmausbot"}
  lab.power={idle:true,busy:[]}
  assert.deepEqual(await poll(),{ready:true,phase:"awake"})
  const alarm=await lab.alarm()
  assert.deepEqual(await poll(),{ready:true,phase:"awake"})
  assert.equal(await lab.alarm(),alarm)
  assert.equal((await lab.status()).visits,1)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/resume")).length,1)
  assert.equal(lab.calls.filter(c=>c.path.endsWith("/commands")).length,1)
  assert.ok(!lab.calls.some(c=>c.path.endsWith("/sleep")))
  assert.equal((await visit("/app")).status,200)
  await lab.restart(110_000)
  assert.deepEqual(await poll(),{ready:true,phase:"awake"})
  assert.equal(await lab.alarm(),alarm)
  assert.equal((await lab.admin("pause",{})).status,200)
  const n=lab.calls.length
  assert.deepEqual(await poll(),{ready:false,phase:"paused"})
  assert.equal(lab.calls.length,n)
})

test("readiness cannot retry a refused paid start or wake an archived Home",async t=>{
  const lab=await fixture(t,{metrics:true})
  const visit=await lab.login()
  lab.capacity.nextStartDollars=1
  assert.equal((await visit("/app")).status,503)
  lab.capacity=limits()
  assert.equal((await (await visit(readyPath)).json()).ready,false)
  assert.equal((await lab.status()).resumeRequests,0)
  await lab.idle()
  await lab.tick()
  await lab.tick()
  const n=lab.calls.length
  assert.deepEqual(await (await visit(readyPath)).json(),{ready:false,phase:"asleep"})
  assert.equal(lab.calls.length,n)
})

test("power settings reject ambiguous inputs and sign the chosen idle time on reads and sleep",async t=>{
  const lab=await fixture(t,{metrics:true})
  await lab.idle()
  const save=value=>lab.visit(settingsPath,settingsRequest(value))
  const prefs=async()=>(await dashboard(lab.visit)).powerPrefs
  assert.deepEqual(await prefs(),{idleMinutes:10,stayAwakeUntil:null})
  assert.equal(lab.calls.find(c=>c.path==="/api/cloud/power").search,"?idleMinutes=10")
  for (const value of [{},{idleMinutes:"5"},{idleMinutes:null},{idleMinutes:5.5},{idleMinutes:1440},
    {stayAwakeUntil:123},{stayAwakeMinutes:null},{stayAwakeMinutes:1},{stayAwakeMinutes:-120},
    {idleMinutes:30,extra:"private-report"},[5,120],'{"idleMinutes":5,"idleMinutes":10}',"{"," ".repeat(256)+"{}"]) {
    assert.equal((await save(value)).status,400)
  }
  assert.deepEqual(await prefs(),{idleMinutes:10,stayAwakeUntil:null})
  lab.refuse=true
  for (const idleMinutes of [5,10,30]) {
    assert.equal((await save({idleMinutes})).status,204)
    await lab.restart()
    assert.deepEqual(await prefs(),{idleMinutes,stayAwakeUntil:null})
    const n=lab.calls.length
    await lab.tick()
    const calls=lab.calls.slice(n)
    assert.equal(calls.find(c=>c.path==="/api/cloud/power").search,"?idleMinutes="+idleMinutes)
    assert.deepEqual(JSON.parse(calls.find(c=>c.path.endsWith("/sleep")).body),{idleMinutes})
  }
  assert.equal((await lab.status()).visits,1)
})

test("stay awake holds an idle Home, renews TTL and expires across restarts without overriding pause",async t=>{
  const lab=await fixture(t,{metrics:true})
  await lab.idle()
  const save=value=>lab.visit(settingsPath,settingsRequest(value))
  const before=Date.now()
  assert.equal((await save({idleMinutes:30,stayAwakeMinutes:120})).status,204)
  const deadline=Date.now()+7200000
  assert.equal((await save({idleMinutes:5})).status,204)
  const prefs=(await dashboard(lab.visit)).powerPrefs
  assert.equal(prefs.idleMinutes,5)
  assert.ok(prefs.stayAwakeUntil>=before+7200000 && prefs.stayAwakeUntil<=deadline)
  assert.equal((await save({stayAwakeMinutes:0})).status,204)
  assert.deepEqual((await dashboard(lab.visit)).powerPrefs,{idleMinutes:5,stayAwakeUntil:null})
  assert.equal((await save({stayAwakeMinutes:120})).status,204)
  lab.machine.archiveAfter=new Date(Date.now()+300000).toISOString()
  await lab.restart()
  await lab.tick()
  assert.equal(lab.calls.filter(c=>c.method==="PATCH").length,1)
  assert.ok(!lab.calls.some(c=>c.path.endsWith("/sleep")))
  lab.noWrites=true
  await lab.restart(7201000)
  lab.machine.archiveAfter=new Date(Date.now()+8101000).toISOString()
  lab.report=reports
  const expired=await dashboard(lab.visit)
  assert.equal(expired.powerPrefs.stayAwakeUntil,null)
  assert.equal(expired.home.status,"awake")
  lab.noWrites=false
  await lab.restart(7201000)
  lab.due=null
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,1)
  await lab.tick()
  const n=lab.calls.length
  assert.equal((await dashboard(lab.visit)).powerPrefs.stayAwakeUntil,null)
  assert.equal((await save({stayAwakeMinutes:120})).status,204)
  await lab.tick()
  assert.equal((await lab.admin("pause",{})).status,200)
  assert.equal((await save({stayAwakeMinutes:120})).status,409)
  await lab.tick()
  assert.equal(lab.calls.length,n)
})

test("a stay-awake update overtaking a delayed power read prevents sleep",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  const gate=Promise.withResolvers()
  const reading=Promise.withResolvers()
  lab.onPower=async()=>{reading.resolve(); await gate.promise}
  const tick=lab.tick()
  await reading.promise
  try {
    assert.equal((await lab.visit(settingsPath,settingsRequest({stayAwakeMinutes:120}))).status,204)
  } finally { gate.resolve() }
  await tick
  assert.ok(!lab.calls.some(c=>c.path.endsWith("/sleep")))
})

test("awake ledger records one interval per wake, closes on stop and pause, and survives eviction",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  const usage=async()=>(await dashboard(lab.visit)).usage
  assert.equal((await usage()).intervals,1)
  await lab.restart(60000)
  await lab.tick()
  const closed=await usage()
  assert.ok(closed.awakeMs24h>=60000 && closed.awakeMs24h<90000)
  await lab.restart(120000)
  await lab.tick()
  const sleeping=await usage()
  assert.equal(sleeping.awakeMs24h,closed.awakeMs24h)
  assert.ok(sleeping.sleepPercent30d>40 && sleeping.sleepPercent30d<60)
  assert.ok(Object.values(sleeping).every(Number.isFinite))
  await lab.visit("/app")
  lab.machine.state="idle"
  assert.equal((await lab.visit("/app")).status,200)
  await lab.restart(180000)
  assert.equal((await lab.admin("pause",{})).status,200)
  const paused=await usage()
  assert.equal(paused.intervals,2)
  assert.ok(paused.awakeMs7d>=closed.awakeMs24h+60000)
  await lab.restart(240000)
  assert.equal((await usage()).awakeMs30d,paused.awakeMs30d)
})

test("the hashed poller skips overlapping checks, retries errors and navigates once when ready",async t=>{
  const lab=await fixture(t)
  const visit=await lab.login()
  const path="/inbox?q=first&sort=old"
  const html=await ownerDocument(await visit(path),503)
  const source=html.split("<script>")[1].split("</script>")[0]
  const delayed=Promise.withResolvers()
  let tick, count=0
  const destinations=[]
  runInNewContext(source,{
    document:{querySelector:selector=>selector===".retry" && {getAttribute:name=>name==="href" && path}},
    location:{replace:value=>destinations.push(value)},
    setInterval(callback,ms) { assert.equal(ms,1000); tick=callback; return 1 },
    clearInterval(id) { assert.equal(id,1); tick=null },
    fetch(url) {
      assert.equal(url,readyPath)
      count++
      if (count===1) return delayed.promise
      return Response.json({ready:count===3})
    },
  })
  const pending=tick()
  await tick()
  assert.equal(count,1)
  delayed.reject(Error("offline"))
  await pending
  await tick()
  assert.deepEqual(destinations,[])
  await tick()
  assert.deepEqual(destinations,[path])
  assert.equal(tick,null)
})

test("replacement keeps prior awake time and opens a new interval only after confirmation",async t=>{
  const lab=await maintenance(t)
  await lab.restart(60000)
  await lab.beginPause()
  const prior=(await dashboard(lab.visit)).usage
  assert.equal(prior.intervals,1)
  assert.ok(prior.awakeMs30d>=60000)
  lab.machine.id=replacement
  await lab.restart(120000)
  assert.equal((await lab.activate()).status,200)
  const before=(await dashboard(lab.visit)).usage
  assert.equal(before.awakeMs30d,prior.awakeMs30d)
  assert.equal(before.intervals,1)
  assert.equal((await lab.visit("/app")).status,200)
  assert.equal((await dashboard(lab.visit)).usage.intervals,2)
})

const bundle="/assets/home-B8c_0-Kz.js"
const staticHeaders={"cache-control":"public, max-age=31536000, immutable","content-type":"text/javascript; charset=utf-8"}

test("immutable assets require live owner or desktop admission even with Home asleep",async t=>{
  const lab=await phoneFixture(t)
  lab.onHome=(_req,url)=>url.pathname===bundle ? new Response("bundle",{headers:staticHeaders}) : undefined
  assert.equal((await lab.mobile(bundle)).status,403)
  assert.equal((await lab.mobile(bundle,desktopRead)).status,403)
  assert.deepEqual(lab.calls,[])
  await lab.open()
  lab.expectedPair=windows
  assert.equal((await lab.mobile("/api/auth/pair",desktopPost(windows))).status,200)
  const miss=await lab.owner(bundle)
  assert.equal(await miss.text(),"bundle")
  assert.equal(miss.headers.get("x-omb-edge-cache"),null)
  assert.equal(lab.calls.filter(c=>c.path===bundle).length,1)
  await lab.idle()
  await lab.tick()
  await lab.tick()
  assert.equal(lab.machine.state,"archived")
  lab.calls.length=0
  for (const visit of [lab.owner,path=>lab.mobile(path,desktopRead)]) {
    const hit=await visit(bundle)
    assert.equal(hit.headers.get("x-omb-edge-cache"),"hit")
    assert.equal(hit.headers.get("cache-control"),"private, max-age=31536000, immutable")
    assert.equal(hit.headers.get("set-cookie"),null)
    assert.equal(await hit.text(),"bundle")
  }
  assert.equal((await lab.mobile(bundle)).status,403)
  assert.equal((await lab.mobile(bundle,{headers:{cookie:desktopCookie.slice(0,-2)+"AA"}})).status,403)
  assert.equal((await lab.send(bundle,{headers:{cookie:lab.owner.cookie}})).status,403)
  assert.deepEqual(lab.calls,[])
})

test("immutable assets exclude unsafe responses, noncanonical requests and other origins",async t=>{
  const lab=await fixture(t,{bookmarkOrigin:bookmark})
  lab.machine.state="idle"
  const visit=await lab.login()
  const other=await lab.login(bookmark)
  let headers=staticHeaders, n=0
  lab.onHome=(_req,url)=>url.pathname.startsWith("/assets/") ?
    new Response("body"+(++n),{headers}) : undefined
  const miss=async(path,options,send=visit)=>{
    const prior=n
    const response=await send(path,options)
    assert.equal(response.headers.get("x-omb-edge-cache"),null,path)
    assert.equal(await response.text(),"body"+(prior+1),path)
  }
  for (const [i,extra] of [
    {"set-cookie":"_port_auth=secret"},{"set-cookie":"app=session"},{"cache-control":"no-store, immutable"},
    {"cache-control":"private, max-age=86400"},{"cache-control":"max-age=86399"},{"content-type":"text/html"},
    {"content-type":"image/png"},{vary:"cookie"},{"cache-control":"no-cache, immutable"},
  ].entries()) {
    headers={...staticHeaders,...extra}
    const path=bundle.replace("home","home"+i)
    await miss(path)
    await miss(path)
  }
  headers={...staticHeaders,"cache-control":"max-age=86400"}
  for (const path of ["/assets/home.js",bundle+"?v=1","/assets/home-1234567.js"]) {
    await miss(path)
    await miss(path)
  }
  await miss(bundle)
  await miss(bundle,{},other)
  await miss(bundle,{headers:{range:"bytes=0-4"}})
  await miss(bundle+"?v=1")
  assert.equal((await visit(bundle)).headers.get("x-omb-edge-cache"),"hit")
})

const passkeyPath="/_omb/passkeys/"
const b64=data=>Buffer.from(data).toString("base64url")
const sha=data=>createHash("sha256").update(data).digest()
function authData(site,flags,count) {
  const data=Buffer.alloc(37)
  sha(new URL(site).hostname).copy(data)
  data[32]=flags
  data.writeUInt32BE(count,33)
  return data
}

async function authenticatorFixture(t) {
  const lab=await fixture(t,{bookmarkOrigin:bookmark})
  const owner=await lab.login(bookmark)
  const id=randomBytes(32)
  const keys=await crypto.subtle.generateKey({name:"ECDSA",namedCurve:"P-256"},false,["sign","verify"])
  const {x,y}=await crypto.subtle.exportKey("jwk",keys.publicKey)
  const post=(path,body,visit=lab.mobile)=>visit(passkeyPath+path,jsonPost(body,{origin:bookmark}))
  lab.mobile=(path,options)=>lab.send(path,options,bookmark)
  const options=async(action="login")=>{
    const r=await post(action+"/options",undefined,action==="login" ? lab.mobile : owner)
    assert.equal(r.status,200)
    assert.match(r.headers.get("cache-control"),/no-store/)
    return r.json()
  }
  async function register({flags=0x45,label="  My laptop  ",credential=id,point=x}={}) {
    const creation=await options("register")
    assert.equal(creation.rp.id,new URL(bookmark).hostname)
    assert.deepEqual(creation.pubKeyCredParams,[{type:"public-key",alg:-7}])
    assert.equal(creation.authenticatorSelection.userVerification,"required")
    assert.equal(creation.authenticatorSelection.residentKey,"preferred")
    const data=Buffer.concat([
      authData(bookmark,flags,0),Buffer.alloc(16),Buffer.from([0,credential.length]),credential,
      Buffer.from([0xa5,1,2,3,0x26,0x20,1,0x21,0x58,32]),Buffer.from(point,"base64url"),
      Buffer.from([0x22,0x58,32]),Buffer.from(y,"base64url"),
    ])
    const attestationObject=Buffer.concat([
      Buffer.from("a363666d74646e6f6e656761747453746d74a068617574684461746158","hex"),
      Buffer.from([data.length]),data,
    ])
    const client={type:"webauthn.create",challenge:creation.challenge,origin:bookmark,crossOrigin:false}
    return post("register/verify",{id:b64(credential),label,attestationObject:b64(attestationObject),
      clientDataJSON:b64(JSON.stringify(client))},owner)
  }
  async function assertion({count=0,flags=5,rp=bookmark,client={},next="/inbox?q=hello",challenge}={}) {
    const data=authData(rp,flags,count)
    const raw=JSON.stringify({type:"webauthn.get",challenge:challenge ?? (await options()).challenge,
      origin:bookmark,crossOrigin:false,...client})
    const signed=Buffer.concat([data,sha(raw)])
    const sig=Buffer.from(await crypto.subtle.sign({name:"ECDSA",hash:"SHA-256"},keys.privateKey,signed))
    function integer(part) {
      while (part.length>1 && !part[0]) part=part.subarray(1)
      if (part[0]>=128) part=Buffer.concat([Buffer.of(0),part])
      return Buffer.concat([Buffer.of(2,part.length),part])
    }
    const pair=Buffer.concat([integer(sig.subarray(0,32)),integer(sig.subarray(32))])
    return {id:b64(id),clientDataJSON:b64(raw),authenticatorData:b64(data),next,
      signature:b64(Buffer.concat([Buffer.of(0x30,pair.length),pair]))}
  }
  const verify=body=>post("login/verify",body)
  return {lab,owner,options,register,assertion,verify,id:b64(id)}
}

test("passkey enrollment, verified owner cookie, per-origin metadata, removal and key recovery never wake Home",async t=>{
  const {lab,owner,options,register,assertion,verify,id}=await authenticatorFixture(t)
  const page=await lab.mobile("/_omb/login")
  assert.match(page.headers.get("content-security-policy"),/connect-src 'self'/)
  assert.match(await ownerDocument(page,401),/Sign in with Passkey/)
  assert.match(await ownerDocument(await owner(manage),200),/Add passkey/)
  assert.deepEqual(await options(),{available:false})
  assert.equal((await register({flags:0x41})).status,403)
  assert.equal((await register({label:"<script>"})).status,403)
  assert.equal((await register({point:b64(Buffer.alloc(32))})).status,403)
  assert.equal((await register()).status,200)
  assert.equal((await register()).status,403)
  await lab.restart()
  const descriptor={type:"public-key",id}
  assert.deepEqual((await options("register")).excludeCredentials,[descriptor])
  const request=await options()
  assert.deepEqual(request.allowCredentials,[descriptor])
  assert.equal(request.rpId,new URL(bookmark).hostname)
  assert.equal(request.userVerification,"required")
  assert.ok(!JSON.stringify(request).includes("My laptop"))
  const primary=await lab.login()
  assert.deepEqual((await (await primary(dashboardPath)).json()).passkeys,[])
  assert.deepEqual(await (await lab.send(passkeyPath+"login/options",jsonPost({}, {origin}))).json(),{available:false})
  const [entry]=(await (await owner(dashboardPath)).json()).passkeys
  assert.deepEqual(entry,{id,label:"My laptop",createdAt:entry.createdAt,lastUsedAt:null})
  assert.ok(entry.createdAt>0)
  const signed=await assertion({challenge:request.challenge})
  const login=await verify(signed)
  assert.equal(login.status,200)
  assert.deepEqual(await login.json(),{ok:true,redirect:"/inbox?q=hello"})
  const cookie=login.headers.get("set-cookie")
  assert.match(cookie,/^__Host-omb-edge=\d+\.[\w-]+; Path=\/; Max-Age=604800; HttpOnly; Secure; SameSite=Strict$/)
  const headers={cookie:cookie.split(";")[0]}
  assert.equal((await lab.send(dashboardPath,{headers})).status,403)
  const dashboard=await (await lab.mobile(dashboardPath,{headers})).json()
  assert.ok(dashboard.passkeys[0].lastUsedAt>=entry.createdAt)
  assert.equal((await verify(signed)).status,403)
  assert.deepEqual(await (await verify(await assertion({next:"//wrong.invalid"}))).json(),{ok:true,redirect:"/"})
  const remove={method:"DELETE",headers:{origin:bookmark}}
  assert.equal((await lab.mobile(passkeyPath+id,remove)).status,403)
  assert.equal((await primary(passkeyPath+id,{method:"DELETE",headers:{origin}})).status,403)
  const outstanding=await assertion()
  assert.equal((await owner(passkeyPath+id,remove)).status,200)
  assert.equal((await verify(outstanding)).status,403)
  assert.deepEqual(await options(),{available:false})
  const recovered=await lab.login(bookmark)
  assert.deepEqual((await (await recovered(dashboardPath)).json()).passkeys,[])
  assert.deepEqual(lab.calls,[])
})

test("passkey failures spend challenges and reject wrong origin, RP, flags, signature, expiry and counter rollback",async t=>{
  const {lab,register,assertion,verify}=await authenticatorFixture(t)
  assert.equal((await register()).status,200)
  const refuse=async body=>{
    const r=await verify(body)
    assert.equal(r.status,403)
    assert.equal(r.headers.get("set-cookie"),null)
  }
  for (const bad of [{flags:1},{flags:4},{rp:origin},{client:{origin}},{client:{crossOrigin:true}},
    {client:{type:"webauthn.create"}}]) await refuse(await assertion(bad))
  const good=await assertion()
  const corrupted=Buffer.from(good.signature,"base64url")
  corrupted[corrupted.length-1]^=1
  await refuse({...good,signature:b64(corrupted)})
  await refuse(good)
  const malformed=await assertion()
  await refuse({...malformed,id:null})
  await refuse(malformed)
  const concurrent=await assertion()
  assert.deepEqual((await Promise.all([verify(concurrent),verify(concurrent)])).map(r=>r.status).sort(),[200,403])
  const attempts=await Promise.all([assertion({count:2}),assertion({count:2})])
  assert.deepEqual((await Promise.all(attempts.map(verify))).map(r=>r.status).sort(),[200,403])
  for (const count of [2,1,0]) await refuse(await assertion({count}))
  const expired=await assertion({count:3})
  await lab.restart(120000)
  await refuse(expired)
  assert.equal((await verify(await assertion({count:3}))).status,200)
  assert.deepEqual(lab.calls,[])
})

test("passkey endpoints require canonical exact-origin requests and owner-only enrollment",async t=>{
  const {lab,owner,register}=await authenticatorFixture(t)
  const base=passkeyPath+"login/options"
  for (const path of [base+"?",base+"?x=1",base+"/",base.replace("login","%6cogin"),base.toUpperCase()]) {
    assert.equal((await owner(path,jsonPost({},{origin:bookmark}))).status,403)
  }
  for (const headers of [{},{origin},{origin:bookmark,"sec-fetch-site":"cross-site"},
    {origin:bookmark,authorization:"Bearer bogus"},{origin:bookmark,"content-encoding":"identity"}]) {
    assert.equal((await owner(base,jsonPost({},headers))).status,403)
  }
  for (const path of ["register/options","register/verify"]) {
    assert.equal((await lab.mobile(passkeyPath+path,jsonPost({},{origin:bookmark}))).status,403)
    assert.equal((await lab.controller(bookmark+passkeyPath+path,jsonPost({},{origin:bookmark}))).status,403)
  }
  for (const [action,max] of [["register",16384],["login",8192]]) {
    const path=passkeyPath+action+"/verify"
    assert.equal((await owner(path,jsonPost({},{origin:bookmark,"content-type":"text/plain"}))).status,403)
    assert.equal((await owner(path,jsonPost("x".repeat(max),{origin:bookmark}))).status,403)
  }
  for (let n=0;n<8;n++) assert.equal((await register({credential:randomBytes(32)})).status,200)
  assert.equal((await owner(passkeyPath+"register/options",jsonPost({},{origin:bookmark}))).status,403)
  assert.deepEqual(lab.calls,[])
})

test("passkey removal while WebCrypto is pending prevents a late login and registry resurrection",async t=>{
  const {lab,owner,register,assertion,verify,id,options}=await authenticatorFixture(t)
  assert.equal((await register()).status,200)
  lab.delayPasskey=true
  await lab.restart()
  const started=Promise.withResolvers(), release=Promise.withResolvers()
  lab.armGate=()=>{ started.resolve(); return release.promise }
  const pending=verify(await assertion())
  try {
    await Promise.race([started.promise,pending.then(()=>assert.fail("verification did not wait"))])
    const removed=await owner(passkeyPath+id,{method:"DELETE",headers:{origin:bookmark}})
    assert.equal(removed.status,200)
  } finally { release.resolve() }
  const result=await pending
  assert.equal(result.status,403)
  assert.equal(result.headers.get("set-cookie"),null)
  assert.deepEqual(await options(),{available:false})
  assert.deepEqual(lab.calls,[])
})

test("immutable assets stream before EOF and skip oversized bodies even without a length", {timeout:10000},async t=>{
  const lab=await fixture(t)
  lab.machine.state="idle"
  const visit=await lab.login()
  let controller
  lab.onHome=(_req,url)=>url.pathname===bundle ? new Response(new ReadableStream({
    start(c) { controller=c; c.enqueue(Buffer.of(42)) },
  }),{headers:staticHeaders}) : undefined
  const response=await visit(bundle)
  const reader=response.body.getReader()
  assert.deepEqual(Array.from((await reader.read()).value),[42])
  for (let n=0;n<10;n++) controller.enqueue(Buffer.alloc(1024*1024))
  controller.close()
  let total=1
  for (;;) {
    const {value,done}=await reader.read()
    if (done) break
    total+=value.length
  }
  assert.equal(total,10*1024*1024+1)
  lab.onHome=(_req,url)=>url.pathname===bundle ? new Response("fresh",{headers:staticHeaders}) : undefined
  assert.equal(await (await visit(bundle)).text(),"fresh")
  assert.equal(lab.calls.filter(c=>c.path===bundle).length,2)
})

test("the hashed passkey login script keeps the key form usable after cancellation and retries with a fresh challenge",async t=>{
  const {lab,register,assertion,id}=await authenticatorFixture(t)
  assert.equal((await register()).status,200)
  const next="/inbox?q=hello"
  const page=await ownerDocument(await lab.mobile("/_omb/login?next="+encodeURIComponent(next)),401)
  const visible=Promise.withResolvers()
  const button={
    set hidden(value) { if (!value) visible.resolve() },
    addEventListener(event,handler) { assert.equal(event,"click"); this.click=handler },
  }
  const elements={passkey:button,hint:{},toggle:{addEventListener(){}},key:{type:"password"}}
  const challenges=[], destinations=[]
  runInNewContext(page.split("<script>")[1].split("</script>")[0],{
    atob,btoa,window:{PublicKeyCredential:{}},
    document:{getElementById:name=>elements[name],querySelector:name=>name==='[name="next"]' && {value:next}},
    location:{replace:value=>destinations.push(value)},
    fetch:(path,opts)=>lab.mobile(path,{...opts,headers:{...opts.headers,origin:bookmark}}),
    navigator:{credentials:{async get({publicKey}) {
      assert.equal(b64(publicKey.allowCredentials[0].id),id)
      const challenge=b64(publicKey.challenge)
      challenges.push(challenge)
      if (challenges.length===1) throw Error("cancelled")
      const body=await assertion({challenge})
      const response={}
      for (const field of ["clientDataJSON","authenticatorData","signature"]) response[field]=Buffer.from(body[field],"base64url")
      return {id,response}
    }}},
  })
  await visible.promise
  await button.click()
  assert.equal(button.disabled,false)
  assert.match(elements.hint.textContent,/owner key/)
  assert.equal(elements.key.type,"password")
  await button.click()
  assert.deepEqual(destinations,[next])
  assert.equal(new Set(challenges).size,2)
  assert.deepEqual(lab.calls,[])
})
