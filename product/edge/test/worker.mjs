import { createHash, createHmac } from "node:crypto"
import { test } from "node:test"
import assert from "node:assert/strict"
import { Miniflare, convertV4MiniflareOptions, Response, WebSocketPair } from "miniflare"
import { mkdtemp } from "node:fs/promises"
import { tmpdir } from "node:os"

const origin = "https://fixture.example.workers.dev"
const boat = "https://fixture-8787.on.boat.dev"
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
  starts:{hour:{remaining:1},minute:{remaining:1},day:{remaining:1}},
})

async function fixture(t) {
  const calls = []
  const machine = {
    id:bindings.BOAT_MACHINE_ID, subdomain:"fixture", type:"default", billingMultiplier:1,
    state:"archived", snapshotAvailable:true, stoppedAt:new Date().toISOString(),
    archiveAfter:new Date(Date.now()+900000).toISOString(),
  }
  const lab = {machine, calls, capacity:limits(), health:{app:"openmausbot"}}
  const nonces=new Set()
  const session={id:"test",owner:bindings.OWNER_EMAIL,scopes:["admin","client"],expiresAt:Date.now()+3600000}
  const pair="omb_pair_"+"A".repeat(43)
  lab.session="omb_session_8799_test=omb_sess_"+"B".repeat(43)
  const persist = await mkdtemp(tmpdir()+"/edge-")
  const launch = (offset=0) => new Miniflare(convertV4MiniflareOptions({
    compatibilityDate:"2026-07-01", bindings,
    modules:[
      {type:"ESModule",path:"test-clock.mjs",contents:`
        import worker, {Home as Base} from "./worker.mjs"
        export default worker
        export class Home extends Base {now(){return Date.now()+${offset}}}
      `},
      {type:"ESModule",path:"worker.mjs"},
      {type:"ESModule",path:"pkg/omb_edge.js"},
      {type:"CompiledWasm",path:"pkg/omb_edge_bg.wasm"},
    ],
    durableObjects:{HOME:{className:"Home",useSQLite:true}}, resourcePersistencePath:persist,
    outboundService:async req=>{
      const url = new URL(req.url)
      const body = await req.text()
      calls.push({path:url.pathname, method:req.method, headers:req.headers, body})
      if (url.origin === "https://boat.dev") {
        assert.equal(req.headers.get("authorization"),"Bearer synthetic-boat")
        if (url.pathname === "/api/v1/limits") return Response.json(lab.capacity)
        const base="/api/v1/sandboxes/bx_23456789"
        if (url.pathname === base && req.method==="GET") return Response.json({ok:true,sandbox:machine})
        if (url.pathname === base+"/resume") {
          assert.deepEqual(JSON.parse(body),{ttlSeconds:900})
          return new Response(null,{status:lab.resumeStatus || 202})
        }
        if (url.pathname === base+"/commands") return Response.json({ok:true})
        if (url.pathname === base && req.method==="PATCH") {
          machine.archiveAfter=new Date(Date.now()+900000).toISOString()
          return new Response(null,{status:502})
        }
        throw new Error("unexpected Boat request")
      }
      assert.equal(url.origin, boat)
      assert.equal(req.headers.get("x-omb-runtime"),bindings.RUNTIME_TOKEN)
      assert.match(req.headers.get("cookie"),/_port_auth=synthetic-port/)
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
        if (url.pathname==="/api/cloud/pairing") {
          assert.deepEqual(JSON.parse(body),{owner:session.owner,purpose:"browser"})
          return Response.json({purpose:"browser",credential:pair,expiresAt:Date.now()+120000})
        }
        const now=Date.now()+offset
        return Response.json({v:1,at:now,bootedAt:now-600000,wokeAt:now-600000,idle:false,busy:["work"],
          lastActivityAt:null,lastWorkAt:null,nextDueAt:null,sleeping:false,wokeBy:null,...lab.power})
      }
      if (url.pathname==="/api/auth/pair"){
        assert.deepEqual(JSON.parse(body),{code:pair,browser:true,cookie:true})
        return Response.json({session},{headers:{"set-cookie":lab.session+"; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=3600"}})
      }
      if (url.pathname==="/api/auth/session"){
        assert.ok(req.headers.get("cookie").includes(lab.session))
        return Response.json({...session,kind:"session",via:"cookie",cloudHome:true,...lab.readback})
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
      if (url.pathname === "/redirect") return Response.redirect("https://elsewhere.invalid/")
      return new Response("app:"+url.pathname+url.search+body,{headers:[
        ["set-cookie","_port_auth=private"],["set-cookie","app=kept; Secure"],
      ]})
    },
  }))
  let mf = launch()
  t.after(()=>mf.dispose())
  lab.restart = async(offset=0)=>{await mf.dispose(); mf=launch(offset)}
  lab.send = (path="/",opts={})=>mf.dispatchFetch(origin+path,opts)
  lab.login = async()=>{
    const r=await lab.send("/_omb/login",{method:"POST",body:"key="+key,
      headers:{origin,"content-type":"application/x-www-form-urlencoded"},redirect:"manual"})
    assert.equal(r.status,303)
    assert.equal(r.headers.get("cache-control"),"no-store")
    const cookie=r.headers.get("set-cookie")
    assert.match(cookie,/HttpOnly; Secure; SameSite=Strict/)
    lab.visit=(path="/",opts={})=>lab.send(path,{...opts,headers:{cookie:cookie.split(";")[0]+"; app=active; _port_auth=untrusted",accept:"text/html",...opts.headers}})
  }
  return lab
}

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

test("concurrent visits, ambiguous resume, eviction and delayed health",async t=>{
  const lab=await fixture(t)
  await lab.login()
  lab.resumeStatus=502
  for(const r of await Promise.all([lab.visit(),lab.visit()])) {
    assert.equal(r.status,503)
    assert.equal(r.headers.get("refresh"),"3")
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
  const expired=await lab.visit()
  assert.equal(expired.status,503)
  assert.equal(expired.headers.get("refresh"),null)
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
