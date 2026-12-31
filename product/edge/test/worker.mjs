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
    id:bindings.BOAT_MACHINE_ID, team:null, subdomain:"fixture", type:"default", billingMultiplier:1,
    state:"archived", snapshotAvailable:true, stoppedAt:new Date().toISOString(),
    archiveAfter:new Date(Date.now()+900000).toISOString(),
  }
  const lab = {machine, calls, capacity:limits(), health:{app:"openmausbot"}}
  lab.data=Buffer.alloc(131073,3)
  const nonces=new Set()
  const session={id:"test",owner:bindings.OWNER_EMAIL,scopes:["admin","client"],expiresAt:Date.now()+3600000}
  const pair="omb_pair_"+"A".repeat(43)
  lab.session="omb_session_8799_test=omb_sess_"+"B".repeat(43)
  const persist = await mkdtemp(tmpdir()+"/edge-")
  const launch = (offset=0) => new Miniflare(convertV4MiniflareOptions({
    compatibilityDate:"2026-07-01", bindings:{...bindings,BOAT_MACHINE_ID:machine.id},
    modules:[
      {type:"ESModule",path:"test-clock.mjs",contents:`
        import worker, {Home as Base} from "./worker.mjs"
        export default worker
        export class Home extends Base {
          now(){return Date.now()+${offset}}
          async alarm_time(){return ${lab.badAlarm?"null":"super.alarm_time()"}}
          chunk(key){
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
      const body = await req.text()
      calls.push({path:url.pathname, method:req.method, headers:req.headers, body})
      if (url.origin === "https://boat.dev") {
        assert.equal(req.headers.get("authorization"),"Bearer synthetic-boat")
        if (url.pathname === "/api/v1/limits") return Response.json(lab.capacity)
        const base="/api/v1/sandboxes/"+machine.id
        if (url.pathname === base && req.method==="GET") {
          if (lab.afterStop && machine.state==="archived") lab.afterStop()
          return Response.json({ok:true,sandbox:machine})
        }
        if (url.pathname === base+"/resume") {
          assert.deepEqual(JSON.parse(body),{ttlSeconds:900})
          return new Response(null,{status:lab.resumeStatus || 202})
        }
        if (url.pathname === base+"/stop") {
          if (lab.onStop) await lab.onStop()
          machine.state="archived"
          machine.stoppedAt=new Date().toISOString()
          return new Response(null,{status:lab.stopStatus || 202})
        }
        if (url.pathname === base+"/commands") return Response.json({ok:true})
        if (url.pathname === base && req.method==="PATCH") {
          machine.archiveAfter=new Date(Date.now()+900000).toISOString()
          return new Response(null,{status:502})
        }
        throw new Error("unexpected Boat request")
      }
      assert.equal(url.origin, boat)
      if (url.pathname.startsWith("/_omb/")){
        assert.equal(req.headers.get("authorization"),"Bearer "+bindings.RUNTIME_TOKEN)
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
        if(req.method==="HEAD")return new Response(null,{status:lab.frozen || 200})
        if(lab.onArchive)await lab.onArchive()
        return new Response(lab.corrupt?Buffer.alloc(lab.data.length):lab.data)
      }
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
        if(url.pathname==="/api/cloud/power/sleep"){
          if(lab.refuse)return Response.json({ok:false,busy:["work"]},{status:409})
          return Response.json({ok:true,nextDueAt:lab.due??null})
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
  lab.tick=async()=>await (await mf.getWorker()).scheduled({cron:"*/5 * * * *"})
  lab.admin=(path,body)=>lab.send("/_omb/"+path,{method:body?"POST":"GET",body:body&&JSON.stringify(body),headers:{authorization:"Bearer "+bindings.EXPORT_KEY}})
  lab.status=async()=>await (await lab.admin("status")).json()
  lab.idle=async()=>{
    lab.machine.state="idle"
    await lab.login()
    assert.equal((await lab.visit("/app")).status,200)
    lab.power={idle:true,busy:[],nextDueAt:Date.now()+900000}
    lab.due=Date.now()+480000
  }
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
    ]
    for (const [ownership,wallet] of cases) {
      Object.assign(sandbox,{teamId:undefined,visibility:null,access:"owner"},ownership)
      lab.capacity={...limits(),...wallet}
      const start=lab.calls.length
      const response=await lab.visit("/app")
      const received=lab.calls.slice(start)
      assert.deepEqual(received.filter(c=>c.method!=="GET").map(c=>c.method+" "+c.path),[])
      assert.equal(response.status,503)
      assert.equal(received[0].path,"/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID)
      assert.ok(received.every(c=>c.path.startsWith("/api/v1/")))
    }
    lab.capacity=limits()
    const result=await lab.visit("/app")
    const mutations=lab.calls.filter(c=>c.method!=="GET")
    assert.equal(mutations.length,1)
    assert.equal(mutations[0].method,state==="archived"?"POST":"PATCH")
    assert.equal(mutations[0].path,"/api/v1/sandboxes/"+bindings.BOAT_MACHINE_ID+(state==="archived"?"/resume":""))
    assert.equal(result.status,state==="archived"?503:200)
  })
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

test("frozen multi-chunk backup, lost stop reply and missed wake across restarts",async t=>{
  const lab=await fixture(t)
  await lab.idle()
  lab.stopStatus=502
  await lab.tick()
  const asleep=await lab.status()
  assert.equal(asleep.generation,1)
  assert.equal(asleep.stopRequests,1)
  assert.equal(asleep.wakeAt,lab.due-120000)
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
  assert.equal((await lab.admin("pause",{})).status,200)
  const n=lab.calls.length
  assert.equal((await lab.visit("/app")).status,503)
  assert.equal(lab.calls.length,n)
  const boatMachineId="bx_87654322"
  assert.notEqual((await lab.admin("activate",{...head,boatMachineId})).status,200)
  lab.machine.id=boatMachineId
  await lab.restart()
  assert.notEqual((await lab.admin("activate",{...first,boatMachineId})).status,200)
  assert.deepEqual(await (await lab.admin("activate",{...head,boatMachineId})).json(),{paused:false,boatMachineId})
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
  lab.receipt={bytes:8388609}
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
  assert.equal(status.wakeAt,lab.due-120000)
})

test("maximum encrypted archive round-trips through SQLite storage",async t=>{
  const lab=await fixture(t)
  lab.data=Buffer.alloc(8*1024*1024,23)
  await lab.idle()
  await lab.tick()
  assert.equal((await lab.status()).stopRequests,1)
  await lab.restart()
  const restored=await lab.admin("export/1")
  assert.equal(restored.status,200)
  assert.equal(createHash("sha256").update(Buffer.from(await restored.arrayBuffer())).digest("hex"),lab.sha)
})
