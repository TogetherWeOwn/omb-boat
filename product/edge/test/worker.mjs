import { createHash, createHmac, randomBytes } from "node:crypto"
import { runInNewContext } from "node:vm"
import { test } from "node:test"
import assert from "node:assert/strict"
import { Miniflare, convertV4MiniflareOptions, Response, WebSocketPair } from "miniflare"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { gzipSync, gunzipSync } from "node:zlib"

const { equal: eq, deepEqual: deq, notEqual: neq, ok, match, doesNotMatch: noMatch } = assert
const b64 = d => Buffer.from(d).toString("base64url")
const sha = d => createHash("sha256").update(d).digest()
const J = (b, init) => Response.json(b, init)
const hdr = (r, k) => r.headers.get(k)
const cookiesOf = r => hdr(r, "cookie").split(";").map(v => v.trim())
const [pilotBytes, previousMaxBytes, maxBytes, fileLimit] = [13_408_459, 32 << 20, 128 << 20, 100 << 20]
const [origin, bookmark, boat] = ["https://fixture.example.workers.dev", "https://bookmark.example.com", "https://fixture-8787.on.boat.dev"]
const [replacement, externalWakeSecret, key] = ["bx_87654322", b64(Buffer.alloc(32, 5)), b64(Buffer.alloc(32, 1))]
const bindings = {
  OMB_CLOUD_BOOTSTRAP_SECRET: b64(Buffer.alloc(32, 4)), OMB_CLOUD_MACHINE_ID: "fixture-home",
  OWNER_EMAIL: "owner@example.invalid", PUBLIC_ORIGIN: origin, BOAT_ORIGIN: boat, BOAT_MACHINE_ID: "bx_23456789",
  BOAT_PORT_AUTH: "synthetic-port", BOAT_API_KEY: "synthetic-boat",
  EXPORT_KEY: b64(Buffer.alloc(32, 3)), OWNER_KEY: key, RUNTIME_TOKEN: b64(Buffer.alloc(32, 2)),
}
const exportAuth = { authorization: "Bearer " + bindings.EXPORT_KEY }
const [desktopId, environmentId, computerId] = [
  "4dd66937-baa6-4d4a-9b06-e32760b88c9d", "1584068f-46a9-4bf8-827a-f8ede7136980", "83ca7476-861f-41ad-96d2-8a8dc4f2dc67",
]
const computerSecret = "a".repeat(64)
const invitation = { id: "test-offer", code: "7KQ2-M9XD-H4TP", credential: "omb_pair_" + b64(Buffer.alloc(32, 5)) }
const [phoneToken, streamTicket] = ["omb_sess_" + b64(Buffer.alloc(32, 6)), "omb_tick_" + b64(Buffer.alloc(24, 7))]
const desktopCookie = "omb_session_8799_1584068f46a9=omb_sess_" + b64(Buffer.alloc(32, 8))
const desktopSet = desktopCookie + "; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600; Secure"
const [pageToken, pageCookie, openCode] = [b64(Buffer.alloc(32, 21)), "omb_owner_page=" + b64(Buffer.alloc(32, 22)), b64(Buffer.alloc(32, 23))]
const P = {
  extWake: "/api/cloud/machines/wake", woke: "/api/cloud/machines/woke", discovery: "/.well-known/openmausbot/environment",
  session: "/api/auth/session", inbox: "/api/inbox/count", sharing: "/api/shared-computers",
  poll: `/api/shared-computers/${computerId}/poll`, preview: "/api/bots/Bot_1-2/browser/stream", android: "/_omb/android",
  page: `/api/published-pages/${"a".repeat(32)}/`, otherPage: `/api/published-pages/${"b".repeat(32)}/`,
  assetDir: `/api/owner-page-files/${pageToken}/`, asset: `/api/owner-page-files/${pageToken}/nested/example%20file.css?v=1`,
  linkPair: "/api/bot-link/pair", linkSync: "/api/bot-link/sync",
  linkFile: "/api/bot-link/file?id=task&way=sent&index=0&name=hello+there.txt",
  manage: "/_omb/manage", dash: "/_omb/manage/data", wake: "/_omb/manage/wake",
  ready: "/_omb/ready", settings: "/_omb/manage/settings", bundle: "/assets/home-B8c_0-Kz.js", pk: "/_omb/passkeys/",
}
const windows = { code: invitation.code, label: "OpenMausBot desktop", cookie: true, attemptId: "desktop-retry" }
const byQr = { credential: invitation.credential, deviceName: "Android", platform: "android", pairRequestId: "fixture-retry" }
const byCode = { code: "7kq2m9xdh4tp", label: "Android", attemptId: "fixture-code" }
const phoneHeaders = { authorization: "Bearer " + phoneToken }
const bg = { cookie: desktopCookie, origin: bookmark, "x-omb-background": "1" }
const desktopBg = { headers: bg }, desktopSt = { headers: { cookie: desktopCookie, origin: bookmark } }
const desktopRead = { headers: { cookie: desktopCookie + "; unrelated=hidden" } }
const inboxCheck = { headers: { cookie: desktopCookie, "x-omb-background": "1", "sec-fetch-site": "none", "sec-fetch-dest": "empty" } }
const androidForm = { method: "POST", body: "create=1", headers: { origin: bookmark, "content-type": "application/x-www-form-urlencoded" } }
const pageCsp = site => `default-src ${site}; base-uri ${site}/api/owner-page-files/; sandbox allow-scripts allow-forms`
const linkPlace = { id: "home-workspace", name: "Home" }, linkPeer = { id: "linked-computer", name: "Desktop" }, linkServer = { id: "linked-server", name: "Server" }
const linkBody = { computer: linkPeer, name: "Home", kind: "computer" }, serverBody = { computer: linkServer, name: "Home", kind: "server" }
const linkBg = { "x-omb-background": "1" }, linkLevel = { "x-omb-bot-link": "3" }
const staticHeaders = { "cache-control": "public, max-age=31536000, immutable", "content-type": "text/javascript; charset=utf-8" }
const navHeaders = { accept: "text/html", "sec-fetch-mode": "navigate", "sec-fetch-dest": "document" }

const jsonPost = (body, headers = {}) => ({ method: "POST", body: JSON.stringify(body), headers: { "content-type": "application/json; charset=utf-8", ...headers } })
const desktopPost = payload => jsonPost(payload, { origin: bookmark, "sec-fetch-site": "same-origin" })
const desktopSharing = (body = {}, headers = {}) => jsonPost(body, { "content-type": "application/json", "x-omb-computer-secret": computerSecret, ...bg, ...headers })
const withOwner = (lab, init) => ({ ...init, headers: { ...init.headers, cookie: `${lab.owner.cookie}; ${init.headers.cookie}` } })
const linkAuth = (token, site = origin) => ({ authorization: "Bearer " + token, origin: site })
const linkSync = (token, { site = origin, payload = { ack: 0, frames: [], wait: 25000 }, headers = {} } = {}) => jsonPost(payload, { ...linkAuth(token, site), ...linkBg, ...linkLevel, ...headers })
const linkUpload = (token, body, headers = {}) => ({ method: "PUT", body, duplex: "half", headers: { ...linkAuth(token), "content-type": "application/octet-stream", ...headers } })
const postFrom = site => ({ method: "POST", headers: { origin: site }, redirect: "manual" })
const settingsReq = (v, site = origin) => ({ method: "POST", headers: { origin: site, "content-type": "application/json" }, body: typeof v === "string" ? v : JSON.stringify(v) })
const dashboard = async visit => (await visit(P.dash)).json()
const limits = () => ({
  ok: true, canStart: true, activeSandboxes: 0, maxActiveSandboxes: 1, nextStartDollars: 0,
  planIncluded: { vmHoursRemaining: 1, periodEnd: new Date(Date.now() + 3600000).toISOString() },
  keepGoing: { enabled: false, mode: "wallet" }, wallet: { balanceDollars: 9 }, subscriptionRemainingSeconds: 3600,
  starts: { hour: { remaining: 3 }, minute: { remaining: 3 }, day: { remaining: 3 } },
})
const gate = () => { const s = Promise.withResolvers(), r = Promise.withResolvers(); return { started: s.promise, hit: s.resolve, wait: () => r.promise, release: r.resolve } }
const noCalls = async (lab, fn) => { const n = lab.calls.length; await fn(); eq(lab.calls.length, n) }
const withLab = async (t, opts, fn) => { const lab = await fixture(t, opts); try { return await fn(lab) } finally { await lab.close() } }
async function hold(lab, hook, start, during) {
  const g = gate(); lab[hook] = async () => { lab[hook] = null; g.hit(); await g.wait() }; const p = start()
  try { await Promise.race([g.started, p.then(r => { throw new Error(`returned before ${hook}: ${r?.status ?? typeof r}`) })]); await during(p) } finally { g.release() }
  return p
}
async function expectStatus(p, code, msg) { const r = await p; eq(r.status, code, msg); if (!r.bodyUsed) await r.text(); return r }
async function expectAll(items, fn, code = 403) { for (const x of items) await expectStatus(fn(x), code, String(x)) }
async function expectJson(p, expected, code = 200, msg) { const r = await p; eq(r.status, code, msg); deq(await r.json(), expected, msg); return r }
async function expectAsleep(p, msg) { const r = await p; eq(r.status, 503, msg); eq(hdr(r, "x-omb-cloud-power"), "asleep", msg); deq(await r.json(), { error: "asleep" }, msg) }
async function expectUnconfirmed(p, drain = false, msg) { const r = await p; eq(r.status, 503, msg); eq(hdr(r, "x-omb-cloud-power"), "unconfirmed", msg); if (drain) await r.text(); return r }
function wokeReq({
  wokeAt = Date.now(), signedAt = Math.floor(Date.now() / 1000), machineId = bindings.OMB_CLOUD_MACHINE_ID,
  body = JSON.stringify({ v: 1, wokeAt }), nonce = b64(randomBytes(18)), secret = bindings.OMB_CLOUD_BOOTSTRAP_SECRET,
} = {}) {
  const sig = createHmac("sha256", secret).update(["omb-power-woke-v1", machineId, signedAt, nonce, sha(body).toString("hex")].join("\n")).digest("base64url")
  return { method: "POST", body, headers: { "content-type": "application/json", "x-omb-cloud-machine": machineId, "x-omb-cloud-timestamp": String(signedAt), "x-omb-cloud-nonce": nonce, "x-omb-cloud-signature": "v1=" + sig } }
}
function extWakeReq({ signedAt = Math.floor(Date.now() / 1000), machineId = bindings.OMB_CLOUD_MACHINE_ID, body = JSON.stringify({ machineId }), secret = externalWakeSecret } = {}) {
  const tag = createHmac("sha256", secret).update(["omb-cloud-wake:v1", signedAt, machineId].join("\n")).digest("base64url")
  return { method: "POST", body, headers: { "content-type": "application/json; charset=utf-8", "x-omb-wake-timestamp": String(signedAt), "x-omb-wake-signature": "v1=" + tag } }
}
const chunkStream = (data, step, n = 0) => new ReadableStream({ pull(c) { if (n >= data.length) return c.close(); c.enqueue(data.subarray(n, n = Math.min(n + step, data.length))) } })
const fileChunks = (rem, buf = new Uint8Array(1024 * 1024).fill(41)) => new ReadableStream({ pull(c) { const n = Math.min(rem, buf.length); if (!n) return c.close(); c.enqueue(buf.subarray(0, n)); rem -= n } })
async function exported(lab, gen, expected) {
  const r = await lab.admin("export/" + gen); eq(r.status, 200); eq(hdr(r, "content-length"), String(expected.length))
  const h = createHash("sha256"); for await (const c of r.body) h.update(c); eq(h.digest("hex"), sha(expected).toString("hex"))
}
function assertPrivate(body) {
  for (const s of [key, bindings.EXPORT_KEY, boat, bindings.BOAT_API_KEY, bindings.BOAT_PORT_AUTH, bindings.OWNER_EMAIL,
    bindings.OMB_CLOUD_BOOTSTRAP_SECRET, bindings.RUNTIME_TOKEN, desktopId, phoneToken, desktopCookie, "private-key", "private-report"]) ok(!body.includes(s))
  noMatch(body, /omb_sess_|omb_pair_|__Host-omb-edge|pauseId|lastActivation|sha256|signatureHash/i)
}
async function ownerDocument(r, status) {
  eq(r.status, status); eq(hdr(r, "x-robots-tag"), "noindex, nofollow"); match(hdr(r, "cache-control"), /no-store/)
  const csp = hdr(r, "content-security-policy"), text = await r.text()
  for (const d of ["default-src 'none'", "frame-ancestors 'none'", "base-uri 'none'", "form-action 'self'"]) ok(csp.includes(d))
  noMatch(csp, /unsafe-|https?:/)
  for (const tag of ["style", "script"]) ok(csp.includes(`${tag}-src 'sha256-${sha(text.split(`<${tag}>`)[1].split(`</${tag}>`)[0]).toString("base64")}'`))
  match(text, /prefers-color-scheme:dark/); assertPrivate(text); return text
}
function reports(path) {
  const now = Date.now()
  return path === "/api/cloud/health"
    ? J({ v: 1, version: "private-report", at: now, bootedAt: now - 600000, system: { disk: { totalBytes: 9000, freeBytes: 1500 } }, clock: { v: 1, errorMs: -5, measuredAt: now } })
    : J({ v: 1, at: now, box: "bwrap", checks: "5/7", failed: ["keyring-denied", "private-report"], hardening: { seccomp: "on", hidepid: true } })
}
async function browserPolls(lab) {
  await expectStatus(lab.owner("/", { redirect: "manual" }), 303)
  return { headers: { cookie: `${lab.owner.cookie}; ${lab.session}`, "sec-fetch-site": "same-origin", "sec-fetch-dest": "empty", "content-type": "application/json", "x-omb-background": "1" } }
}
async function stockRefusalPoll(lab, cookie, path = "/api/inbox") {
  const headers = { cookie, "sec-fetch-site": "same-origin", "sec-fetch-dest": "empty" }
  const r = await lab.mobile(path, { headers: { ...headers, "content-type": "application/json", "x-omb-background": "1" } }); await r.text()
  if ([401, 403].includes(r.status)) await (await lab.mobile(P.session, { headers })).text()
  return [r.status, hdr(r, "x-omb-cloud-power")]
}
const authData = (site, flags, count) => { const d = Buffer.alloc(37); sha(new URL(site).hostname).copy(d); d[32] = flags; d.writeUInt32BE(count, 33); return d }

async function fixture(t, {
  metrics = false, probeAlarm = false, bookmarkOrigin, grantSecret, files = false,
  maintenance = false, phone = false, lending = false, ownerProfile = false, preview = false, link = false, passkeys = false,
} = {}) {
  if (preview) { lending = true; ownerProfile = true }
  if (lending) phone = true
  if (phone || passkeys || link) bookmarkOrigin ??= bookmark
  if (ownerProfile || link) metrics = true
  const calls = [], nonces = new Set(), pair = "omb_pair_" + "A".repeat(43)
  const machine = {
    id: bindings.BOAT_MACHINE_ID, team: null, subdomain: "fixture", type: "default", billingMultiplier: 1,
    state: "archived", snapshotAvailable: true, stoppedAt: new Date().toISOString(), archiveAfter: new Date(Date.now() + 900000).toISOString(),
  }
  const session = { id: "test", owner: bindings.OWNER_EMAIL, scopes: ["admin", "client"], expiresAt: Date.now() + 3600000 }
  const lab = {
    machine, calls, bookmarkOrigin, grantSecret, capacity: limits(), health: { app: "openmausbot" },
    data: Buffer.alloc(131073, 3), session: "omb_session_8799_test=omb_sess_" + b64(Buffer.alloc(32, 9)), offset: 0,
  }
  const persist = await mkdtemp(tmpdir() + "/edge-")
  const launch = (offset = 0) => {
    lab.offset = offset
    return new Miniflare(convertV4MiniflareOptions({
      handleStructuredLogs: lab.captureLog, compatibilityDate: "2026-07-01", compatibilityFlags: ["enable_request_signal"],
      bindings: {
        ...bindings, BOAT_MACHINE_ID: machine.id,
        ...(lab.grantSecret === undefined ? {} : { CLOUD_GRANT_SECRET: lab.grantSecret }),
        ...(lab.bookmarkOrigin === undefined ? {} : { BOOKMARK_ORIGIN: lab.bookmarkOrigin }),
      },
      r2Buckets: files ? ["FILES_BUCKET"] : [],
      modules: [
        {
          type: "ESModule", path: "test-clock.mjs", contents: `
          import worker, {Home as Base} from "./worker.mjs"
          import {initSync} from "./pkg/omb_edge.js"
          const fixedNow=${lab.workerNow ?? "null"}
          if (fixedNow!==null) Date.now=()=>fixedNow
          export default {...worker,fetch(req,env,ctx) {
            const h=req.headers.get("x-test-wake-header")
            if (h) { req=new Request(req.url,req); req.headers.set(h,h==="upgrade"?"websocket":"") }
            return worker.fetch(req,env,ctx)
          }}
          export class Home extends Base {
            wakeRequests=0; wakeWrites=0; externalWakeRequests=0
            constructor(ctx,env) {
              super(ctx,env)
              if (${!!lab.stallFiles}) this.env={...env,FILES_BUCKET:{list:()=>new Promise(()=>{})}}
              else if (${!!lab.filePages}) this.env={...env,FILES_BUCKET:{async list({cursor,limit}) {
                const i=Number(cursor??0); if (limit!==1000||i>=5) throw Error("list limit exceeded")
                return {objects:Array.from({length:limit},()=>({key:"private-key",size:i+1})),cursor:String(i+1),truncated:true}
              }}}
              const ow=${JSON.stringify(lab.oldWake)}; if (ow) super.write("lastHomeWake",JSON.stringify(ow))
              if (${!!lab.legacyPause}) this.write("paused",${JSON.stringify(lab.legacyPause)})
              const oa=${JSON.stringify(lab.oldActivation)}; if (oa) this.write("activation",JSON.stringify(oa))
              const lg=${JSON.stringify(lab.legacy)}
              if (lg && !this.read("head")) {
                this.write("head",JSON.stringify(lg)); this.write("pin/1",JSON.stringify(lg))
                this.storage.kv.put("archive/"+lg.lease+"/0",new Uint8Array(lg.bytes).fill(41))
              }
              if (${!!lab.rolledBackRegistry}) { const p=JSON.parse(this.read("phone/v1")); delete p.browsers; delete p.browser_revision; super.write("phone/v1",JSON.stringify(p)) }
            }
            async fetch(req) {
              const u=new URL(req.url), o=u.origin
              if (o==="https://test-time.invalid") { this.elapsed=Number(u.pathname.slice(1)); return Response.json(this.browserStreams.size) }
              if (o==="https://test-abort.invalid") {
                if (req.method==="DELETE") { this.pollAbort.abort(); return new Response(null,{status:204}) }
                this.pollAbort=new AbortController(); const lnk=u.pathname==="/bot-link"
                const h=lnk?{authorization:req.headers.get("x-test-link-auth"),origin:${JSON.stringify(origin)},"content-type":"application/json","x-omb-background":"1"}:req.headers
                return super.fetch(new Request(lnk?${JSON.stringify(origin + P.linkSync)}:${JSON.stringify(bookmark + "/api/inbox")},{method:req.method,body:req.body,headers:h,signal:this.pollAbort.signal}))
              }
              if (${probeAlarm} && o==="https://test-alarm.invalid") {
                if (req.method==="POST") { this.reportAlarm=true; await this.storage.setAlarm(Date.now()+100) }
                return Response.json(await this.storage.getAlarm())
              }
              if (o==="https://test-link.invalid") {
                if (u.pathname==="/oversized") return super.fetch(new Request(${JSON.stringify(origin + "/api/bot-link/file")},
                  {method:"PUT",headers:{authorization:req.headers.get("x-test-link-auth"),origin:${JSON.stringify(origin)},"content-type":"application/octet-stream","content-length":String(${fileLimit}+1)}}))
                return Response.json(JSON.parse(this.read("bot-link/v1")??"null"))
              }
              if (o==="https://test-wake.invalid") return Response.json({requests:this.wakeRequests,writes:this.wakeWrites})
              if (o==="https://test-external-wake.invalid") return Response.json(this.externalWakeRequests)
              if (u.pathname===${JSON.stringify(P.extWake)}) this.externalWakeRequests++
              const wake=u.pathname===${JSON.stringify(P.woke)}
              if (wake) { this.wakeRequests++; if (${!!lab.failWakeForward}) throw Error("invalid receipt reached the controller") }
              const res=await super.fetch(req)
              if ((wake && this.wakeRequests<=${lab.loseWakeReplies ?? 0} || o==="https://activate.invalid" && ${!!lab.loseReply}) && res.ok) return new Response(null,{status:503})
              if (!${metrics} || o!=="https://status.invalid") return res
              return Response.json({...await res.json(),wasmBytes:initSync().memory.buffer.byteLength,
                dbBytes:super.storage_bytes(),visits:Number(this.read("visits")??0),committed:this.read("committed"),budget:this.read("archiveBudget")})
            }
            async alarm() {
              if (!this.reportAlarm) return super.alarm()
              this.reportAlarm=false; let ok=false
              try { await super.alarm(); ok=true } finally { await fetch("https://alarm-result.invalid/"+ok) }
            }
            async check_passkey(...args) { const v=await super.check_passkey(...args); if (${!!lab.delayPasskey} && args[2]) await fetch("https://gate.invalid/"); return v }
            async arm(at) {
              if (${!!lab.noWrites}) throw Error("unexpected alarm change")
              if (${!!lab.armGate}) await fetch("https://gate.invalid/")
              if (${!!lab.changeHead}) { const h=JSON.parse(this.read("head")); this.write("head",JSON.stringify({...h,generation:h.generation+1})) }
              return super.arm(at)
            }
            write(k,v) {
              if (${!!lab.failQuickCount} && k==="resumeAccepted") throw Error("interrupted resume count")
              if (k==="lastHomeWake" && ++this.wakeWrites<=${lab.failWakeWrites ?? 0}) throw Error("synthetic private storage error")
              if (${!!lab.noWrites} || (${!!lab.failCommit} && k==="paused" && v==="no")) throw Error("blocked write")
              super.write(k,v)
            }
            storage_bytes() { return ${lab.usedBytes ?? "super.storage_bytes()"} }
            read(k) {
              if (k==="archiveBudget" && ${!!lab.exhausted}) return JSON.stringify([Math.floor(this.now()/86400000),16384])
              if (k==="paused" && ${!!lab.failPauseRead}) throw Error("blocked pause read")
              return super.read(k)
            }
            now() { return Date.now()+${offset}+(this.elapsed??0) }
            async alarm_time() { if (${!!lab.failAlarmRead}) throw Error("alarm read failed"); return ${lab.badAlarm ? "null" : "super.alarm_time()"} }
            chunk(k) { if (k===${JSON.stringify(lab.missing)}) return undefined; const b=super.chunk(k); if (b && ${!!lab.badRead}) b[0]^=1; return b }
          }`,
        },
        { type: "ESModule", path: "worker.mjs" }, { type: "ESModule", path: "pkg/omb_edge.js" }, { type: "CompiledWasm", path: "pkg/omb_edge_bg.wasm" },
      ],
      durableObjects: { HOME: { className: "Home", useSQLite: true } }, resourcePersistencePath: persist,
      outboundService: async req => {
        const url = new URL(req.url)
        if (url.origin === "https://alarm-result.invalid" && lab.onAlarm) { lab.onAlarm(url.pathname === "/true"); return new Response(null, { status: 204 }) }
        if (url.origin === "https://gate.invalid" && lab.armGate) { await lab.armGate(); return new Response(null, { status: 204 }) }
        if (url.pathname === "/api/bot-link/file" && lab.onLinkFile) { calls.push({ path: url.pathname, search: url.search, method: req.method, headers: req.headers }); return lab.onLinkFile(req, url) }
        const body = await req.text()
        calls.push({ path: url.pathname, search: url.search, method: req.method, headers: req.headers, body })
        if (url.origin === "https://boat.dev") {
          eq(hdr(req, "authorization"), "Bearer synthetic-boat")
          if (url.pathname === "/api/v1/limits") { if (lab.onLimits) await lab.onLimits(); return J(lab.capacity) }
          const base = "/api/v1/sandboxes/" + machine.id
          if (url.pathname === base && req.method === "GET") { if (lab.afterStop && machine.state === "archived") lab.afterStop(); return J({ ok: true, sandbox: machine }) }
          if (url.pathname === base + "/resume") { deq(JSON.parse(body), { ttlSeconds: 900 }); if (lab.onResume) await lab.onResume(); return new Response(lab.resumeBody ?? null, { status: lab.resumeStatus || 202 }) }
          if (url.pathname === base + "/stop") { if (lab.onStop) await lab.onStop(); Object.assign(machine, { state: "archived", stoppedAt: new Date().toISOString() }); return new Response(null, { status: lab.stopStatus || 202 }) }
          if (url.pathname === base + "/commands") return J({ ok: !lab.commandStatus }, { status: lab.commandStatus || 200 })
          if (url.pathname === base && req.method === "PATCH") { machine.archiveAfter = new Date(Date.now() + 900000).toISOString(); return new Response(null, { status: 502 }) }
          throw new Error("unexpected Boat request")
        }
        eq(url.origin, boat)
        if (url.pathname.startsWith("/_omb/")) {
          eq(hdr(req, "authorization"), "Bearer " + bindings.RUNTIME_TOKEN); eq(hdr(req, "cookie"), "_port_auth=synthetic-port")
          if (url.pathname === "/_omb/prepare") {
            const { lease, generation, expiresAt, parentSha256 } = JSON.parse(body)
            lab.lease = lease; lab.parent = parentSha256; lab.sha = sha(lab.data).toString("hex")
            return J({ lease, generation, expiresAt, bytes: lab.data.length, sha256: lab.sha, ...lab.receipt })
          }
          if (url.pathname === "/_omb/thaw") { eq(JSON.parse(body).lease, lab.lease); lab.lease = null; return J({ ok: true }) }
          eq(hdr(req, "x-omb-lease"), lab.lease)
          const headers = { "content-type": "application/octet-stream", "cache-control": "no-store" }
          if (req.method === "HEAD") return new Response(null, { status: lab.frozen || 200, headers: { ...headers, "content-length": String(lab.data.length) } })
          if (lab.onArchive) await lab.onArchive()
          return new Response(lab.stream ? lab.stream() : lab.corrupt ? Buffer.alloc(lab.data.length) : lab.data, { headers })
        }
        eq(hdr(req, "x-omb-runtime"), bindings.RUNTIME_TOKEN); match(hdr(req, "cookie"), /_port_auth=synthetic-port/)
        for (const fn of [lab.onHome, lab.phone]) { const r = await fn?.(req, url, body); if (r) return r }
        const now = Date.now() + offset + (lab.elapsed ?? 0)
        if (url.pathname.startsWith("/api/cloud/")) {
          const stamp = hdr(req, "x-omb-cloud-timestamp"), nonce = hdr(req, "x-omb-cloud-nonce")
          ok(!nonces.has(nonce)); nonces.add(nonce)
          const mac = createHmac("sha256", bindings.OMB_CLOUD_BOOTSTRAP_SECRET)
            .update(["v1", stamp, nonce, req.method, url.pathname + url.search, sha(body).toString("base64url")].join("\n")).digest("base64url")
          eq(hdr(req, "x-omb-cloud-signature"), "v1=" + mac); eq(hdr(req, "cookie"), "_port_auth=synthetic-port")
          if (lab.report && ["/api/cloud/health", "/api/cloud/box"].includes(url.pathname)) { eq(req.method, "GET"); return lab.report(url.pathname) }
          if (url.pathname === "/api/cloud/pairing") { deq(JSON.parse(body), { owner: session.owner, purpose: "browser" }); return J({ purpose: "browser", credential: pair, expiresAt: now + 120000 }) }
          if (url.pathname === "/api/cloud/power/sleep") return lab.onSleep?.() || (lab.refuse ? J({ ok: false, busy: ["work"] }, { status: 409 }) : J({ ok: true, nextDueAt: lab.due ?? null }))
          await lab.onPower?.()
          return J({ v: 1, at: now, bootedAt: now - 600000, wokeAt: now - 600000, idle: false, busy: ["work"], lastActivityAt: null, lastWorkAt: null, nextDueAt: null, sleeping: false, wokeBy: null, ...lab.power })
        }
        if (url.pathname === "/api/auth/pair") {
          deq(JSON.parse(body), { code: pair, browser: true, cookie: true })
          return J({ session: { ...session, expiresAt: now + 3600000 } }, { headers: { "set-cookie": lab.session + "; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=3600" } })
        }
        if (url.pathname === P.session) { ok(hdr(req, "cookie").includes(lab.session)); return J({ ...session, expiresAt: now + 3600000, kind: "session", via: "cookie", cloudHome: true, ...lab.readback }) }
        if (url.pathname === "/api/health") { if (lab.delay) await new Promise(r => setTimeout(r, lab.delay)); return J(lab.health) }
        if (url.pathname === "/events") {
          return new Response(new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode("first")); lab.finish = () => c.close() } }),
            { headers: { "content-type": "text/event-stream", "cache-control": "no-transform" } })
        }
        if (url.pathname === "/ws") { const [c, s] = Object.values(new WebSocketPair()); s.accept(); s.addEventListener("message", e => s.send(e.data)); return new Response(null, { status: 101, webSocket: c }) }
        if (url.pathname === "/redirect") return new Response(null, { status: 302, headers: { location: lab.location ?? "https://elsewhere.invalid/" } })
        return new Response("app:" + url.pathname + url.search + body, { headers: [["set-cookie", "_port_auth=private"], ["set-cookie", "app=kept; Secure"]] })
      },
    }))
  }
  let mf = launch(), closed = false
  lab.close = async () => { if (closed) return; closed = true; await mf.dispose(); await rm(persist, { recursive: true, force: true }) }
  t.after(() => lab.close())
  if (files) lab.files = await mf.getR2Bucket("FILES_BUCKET")
  lab.restart = async (offset = 0) => { await mf.dispose(); mf = launch(offset); if (files) lab.files = await mf.getR2Bucket("FILES_BUCKET") }
  lab.send = (path = "/", opts = {}, site = origin) => mf.dispatchFetch(site + path, opts)
  lab.mobile = (path, opts = {}) => lab.send(path, opts, bookmark)
  lab.tick = async () => (await mf.getWorker()).scheduled({ cron: "*/5 * * * *" })
  lab.sleep = async (reconcile = false) => { lab.power = { idle: true, busy: [] }; await lab.tick(); if (reconcile) await lab.tick() }
  lab.controller = async (url, opts) => (await mf.getDurableObjectNamespace("HOME")).getByName("home").fetch(url, opts)
  lab.alarm = async (method = "GET") => (await lab.controller("https://test-alarm.invalid/", { method })).json()
  lab.signalPoll = opts => lab.controller("https://test-abort.invalid/", opts)
  lab.wakeStats = async () => (await lab.controller("https://test-wake.invalid/")).json()
  lab.count = s => lab.calls.filter(c => c.path.endsWith(s)).length
  lab.admin = (path, body) => lab.send("/_omb/" + path, { method: body ? "POST" : "GET", body: body && JSON.stringify(body), headers: exportAuth })
  lab.status = async () => (await lab.admin("status")).json()
  lab.head = async () => (await lab.admin("export/head")).json()
  lab.idle = async () => {
    lab.machine.state = "idle"; await lab.login(); await expectStatus(lab.visit("/app"), 200)
    lab.power = { idle: true, busy: [], nextDueAt: Date.now() + 900000 }; lab.due = Date.now() + 780000
  }
  lab.login = async (site = origin) => {
    const r = await lab.send("/_omb/login", { method: "POST", body: "key=" + key, headers: { origin: site, "content-type": "application/x-www-form-urlencoded" }, redirect: "manual" }, site)
    eq(r.status, 303); eq(hdr(r, "location"), "/"); eq(hdr(r, "cache-control"), "no-store")
    const cookie = hdr(r, "set-cookie"); match(cookie, /HttpOnly; Secure; SameSite=Strict/)
    const visit = (path = "/", opts = {}, target = site) => lab.send(path, {
      ...opts, headers: { cookie: `${cookie.split(";")[0]}; app=active; _port_auth=untrusted`, accept: "text/html", ...opts.headers },
    }, target)
    visit.cookie = cookie.split(";")[0]; if (site === origin) lab.visit = visit; return visit
  }
  lab.pairDesktop = async () => { await lab.open(); lab.expectedPair = windows; await expectStatus(lab.mobile("/api/auth/pair", desktopPost(windows)), 200) }
  lab.pairPhone = async (payload = byQr, path = "/api/pair") => { await lab.open(); lab.expectedPair = payload; await expectStatus(lab.mobile(path, jsonPost(payload)), 200) }
  lab.enableBotLink = () => {
    lab.linkCalls = () => lab.calls.filter(c => c.path.startsWith("/api/bot-link/"))
    lab.registry = async () => (await lab.controller("https://test-link.invalid/")).json()
    const prev = lab.onHome
    lab.onHome = async (req, url) => {
      const call = lab.calls.at(-1)
      if (url.pathname === P.discovery && hdr(call, "x-omb-background") === "1") {
        eq(req.method, "GET"); eq(hdr(req, "cookie"), "_port_auth=synthetic-port"); eq(req.headers.has("authorization"), false)
        return J({ environmentId: linkPlace.id, label: "private label", platform: "linux", version: "0.1.227", capabilities: { cloudHome: true, botLink: 3, botLinkInvite: 1, ...lab.linkCapabilities } })
      }
      if (!url.pathname.startsWith("/api/bot-link/")) return prev?.(req, url)
      const ov = await lab.onLink?.(call); if (ov) return ov
      if (url.pathname === P.linkPair) {
        if (req.method === "DELETE") return J({ ok: true })
        eq(req.method, "POST"); const p = JSON.parse(call.body)
        ok(typeof p.computer?.id === "string" && p.computer.id.length > 0 && typeof p.computer?.name === "string" && typeof p.name === "string")
        if (p.invite) eq(p.kind, "server")
        const token = "omb_sess_" + b64(randomBytes(32))
        return J(p.invite ? { invite: token, place: linkPlace, expiresInMs: 600000 } : { token, place: linkPlace })
      }
      return url.pathname === P.linkSync ? J({ session: "one", frames: [] }, { headers: linkLevel }) : J({ ok: true })
    }
  }
  lab.enableOwnerPage = site => {
    const stock = lab.phone, page = { live: true, signedIn: true, folder: false, cookie: false, code: false, exchanges: 0 }
    lab.phone = async (req, url, body) => {
      const path = url.pathname
      if (!path.startsWith("/api/published-pages/") && !path.startsWith("/api/owner-page-files/")) return stock?.(req, url, body)
      const marker = hdr(req, "x-omb-page-origin"); if (marker && marker !== site) return new Response(null, { status: 403 })
      const cookies = cookiesOf(req), admitted = cookies.includes(lab.session) || cookies.includes(desktopCookie) || hdr(req, "authorization") === phoneHeaders.authorization
      const headers = marker && !page.oldRuntime ? { "x-omb-page-origin": marker } : {}
      const ans = (status, payload = null, extra = {}) => new Response(req.method === "HEAD" ? null : payload, { status, headers: { ...headers, ...extra } })
      if (req.method === "POST" && path === P.page + "open") {
        if (!admitted || !page.signedIn) return ans(401)
        page.code = true; return J({ url: site + P.page + "?omb_page_code=" + openCode })
      }
      if (marker) {
        deq(cookies.sort(), ["_port_auth=synthetic-port", ...(cookies.includes(pageCookie) ? [pageCookie] : [])].sort())
        for (const h of ["authorization", "x-openmausbot-companion", "x-omb-computer-secret", "if-none-match"]) eq(hdr(req, h), null, h)
      }
      await page.beforeReply?.(req)
      if (path.startsWith("/api/owner-page-files/")) {
        deq(cookies, ["_port_auth=synthetic-port"])
        if (!page.folder || page.folderExpired || !page.live || !page.signedIn || !path.startsWith(P.assetDir)) return ans(404)
        if (hdr(req, "sec-fetch-mode") === "navigate" && hdr(req, "sec-fetch-dest") === "document") return ans(303, null, { location: P.page + path.slice(P.assetDir.length) + url.search })
        return ans(200, page.fileBody?.() ?? "h1{color:navy}", {
          "content-type": "text/css", "content-security-policy": page.csp ?? pageCsp(site), vary: "origin",
          ...(hdr(req, "origin") === "null" ? { "access-control-allow-origin": "null" } : {}),
        })
      }
      const code = url.searchParams.get("omb_page_code"), live = page.live && page.signedIn && path.startsWith(P.page)
      if (code && page.code) {
        page.code = false
        if (live && code === openCode && !page.codeExpired) {
          page.cookie = true; page.exchanges++
          return ans(303, null, { location: path, "set-cookie": `${pageCookie}; Path=${P.page}; HttpOnly; SameSite=Lax; Max-Age=86400; Secure` })
        }
      }
      if (!live || (!admitted && !(page.cookie && !page.cookieExpired && cookies.includes(pageCookie)))) return ans(401)
      page.folder = true
      return ans(200, `<!doctype html><base href="${P.assetDir}"><h1>Private page</h1>`, { "content-type": "text/html", "content-security-policy": page.csp ?? pageCsp(site) })
    }
    return page
  }
  if (maintenance) {
    await lab.idle(); lab.badAlarm = true; await lab.restart(); await lab.tick()
    const { generation, sha256 } = await lab.head()
    lab.activationReceipt = (pauseId = lab.pauseId) => ({ generation, sha256, boatMachineId: lab.machine.id, pauseId })
    lab.pause = () => lab.send("/_omb/pause", { method: "POST", headers: exportAuth })
    lab.beginPause = async () => {
      const r = await lab.pause(); eq(r.status, 200); eq(hdr(r, "cache-control"), "no-store")
      const b = await r.json(); deq(b, { paused: true, pauseId: b.pauseId }); match(b.pauseId, /^[0-9a-f]{32}$/); neq(b.pauseId, lab.pauseId)
      return (lab.pauseId = b.pauseId)
    }
    lab.activate = (ch = {}) => lab.admin("activate", { generation, sha256, boatMachineId: lab.machine.id, pauseId: lab.pauseId, ...ch })
    lab.replace = async (id = replacement) => { await lab.beginPause(); lab.machine.id = id; await lab.restart() }
  }
  if (phone) {
    lab.machine.state = "idle"; lab.owner = await lab.login(bookmark)
    lab.open = async () => { const r = await lab.owner("/api/auth/pairing", jsonPost({ scopes: ["admin", "client"] }, { origin: bookmark })); eq(r.status, 200); eq((await r.json()).credential, invitation.credential) }
    lab.phone = async (req, url, body) => {
      const path = url.pathname, now = Date.now() + lab.offset
      if (path === P.discovery && hdr(req, "cookie") === "_port_auth=synthetic-port" && !req.headers.has("authorization")) {
        return J(lab.descriptor ?? { environmentId: "fixture", label: "private", platform: "linux", version: "1.2.3", capabilities: { remoteSessions: true, jobs: true, cloudHome: true, selfUpdate: "operator", ignored: "private" } })
      }
      if (path === "/api/auth/pairing" && req.method === "POST") {
        match(hdr(req, "cookie"), /app=active/); lab.inviteRequest = JSON.parse(body)
        if (lab.refuseOffer) return J({ error: "private denial" }, { status: 403 })
        const inviteUrl = lab.inviteUrl ?? `openmausbot://pair?address=${encodeURIComponent(bookmark)}&token=${invitation.credential}&name=Fixture`
        return J({ ...invitation, url: `${bookmark}/pair#code=${invitation.code}`, inviteUrl, expiresAt: now + 600000 })
      }
      if (req.method === "DELETE" && path.startsWith("/api/auth/")) return J({ ok: true })
      if (path === "/api/pair" || path === "/api/auth/pair") {
        if (JSON.parse(body).browser === true) return
        eq(hdr(req, "cookie"), "_port_auth=synthetic-port"); eq(hdr(req, "authorization"), null)
        deq(JSON.parse(body), lab.expectedPair ?? (path === "/api/pair" ? byQr : byCode))
        lab.pairAgent = hdr(req, "user-agent"); if (lab.onPair) await lab.onPair()
        if (lab.pairStatus) return J({ code: "pairing_code_wrong" }, { status: lab.pairStatus })
        if (lab.expectedPair?.cookie) { eq(hdr(req, "origin"), boat); return J({ session: lab.desktopIdentity ?? { id: "computer", expiresAt: now + 3600000 } }, { headers: { "set-cookie": lab.desktopCookie ?? desktopSet } }) }
        const extra = path === "/api/pair" ? { device: { id: "phone" }, serverName: "Fixture" } : { session: { id: "phone", expiresAt: now + 3600000 }, environment: { environmentId: "fixture" } }
        return J({ token: phoneToken, ...extra }, { headers: { "set-cookie": "app=must-not-be-sent" } })
      }
      const cookies = cookiesOf(req)
      if (cookies.findLast(v => v.startsWith(desktopCookie.split("=")[0] + "=")) === desktopCookie) {
        deq(cookies.sort(), [desktopCookie, "_port_auth=synthetic-port", ...["app=active", "unrelated=hidden"].filter(v => ownerProfile && cookies.includes(v))].sort())
        if (ownerProfile && [P.session, P.inbox].includes(path) && hdr(req, "x-omb-background") !== "1") lab.power = { ...lab.power, lastActivityAt: Date.now() }
        const reply = await lab.desktopReply?.(req, path, body); if (reply) return reply
        if (path === P.session) return J({ kind: "session", id: "computer" }, { status: lab.expired ? 401 : 200 })
        if (path === "/api/auth/logout") return J({ ok: true })
        if (path === "/") return new Response("<!doctype html><html><head><title>Home</title></head><body>Home</body></html>", { headers: { "content-type": "text/html; charset=utf-8" } })
        return J({ path })
      }
      if (hdr(req, "authorization") === phoneHeaders.authorization) {
        eq(hdr(req, "cookie"), "_port_auth=synthetic-port"); eq(hdr(req, "x-openmausbot-companion"), null)
        if (path === "/api/auth/stream-ticket") return J({ ticket: streamTicket, expiresAt: now + 300000 })
        if (path === P.session && lab.expired) return J({ code: "session_expired" }, { status: 401 })
        return J({ path, body }, { headers: { "set-cookie": "app=hidden" } })
      }
      if (path === "/api/events") return new Response("data: live\n\n", { headers: { "content-type": "text/event-stream" } })
    }
  }
  if (lending) {
    lab.descriptor = {
      environmentId, version: "0.1.227", label: "Home", platform: "linux",
      capabilities: { remoteSessions: true, jobs: true, cloudHome: true, botMove: 1, selfUpdate: "operator", sharedComputers: true, lendingDetails: true, deviceLink: true, myChromeLink: true },
    }
    lab.desktopIdentity = {
      kind: "session", via: "cookie", id: desktopId, environmentId, label: "OpenMausBot desktop",
      scopes: ["admin", "client"], expiresAt: Date.now() + 3600000, cloudHome: true, speechApproval: "mac",
    }
    lab.desktopReply = async (req, path, body) => {
      const stock = v => !lab.encoding ? J(v) : new Response(lab.encoding === "gzip" ? gzipSync(JSON.stringify(v)) : JSON.stringify(v), { headers: { "content-type": "application/json", "content-encoding": "gzip", etag: '"stock-json"' } })
      if (path === P.session) { await lab.onSession?.(); return lab.expired ? J({ code: "session_expired" }, { status: 401 }) : stock({ ...lab.desktopIdentity, ...lab.sessionOverride }) }
      if (path === P.discovery) return stock(lab.liveDescriptor ?? lab.descriptor)
      if (path === P.inbox) return stock({ count: 2 })
      if (path.startsWith(P.sharing + "/")) { await lab.onSharing?.(path); return J({ path, body: JSON.parse(body), secret: hdr(req, "x-omb-computer-secret"), background: hdr(req, "x-omb-background"), forged: hdr(req, "x-omb-lease") }) }
    }
    if (ownerProfile) {
      lab.session = desktopCookie.split("=")[0] + "=" + phoneToken
      const first = await expectStatus(lab.owner("/", { redirect: "manual" }), 303); ok(hdr(first, "set-cookie").startsWith(lab.session + ";"))
      eq((await (await lab.owner(P.session, { headers: { cookie: `${lab.owner.cookie}; ${lab.session}` } })).json()).owner, bindings.OWNER_EMAIL)
    }
    await lab.open(); lab.expectedPair = windows
    if (ownerProfile) {
      eq((await (await lab.mobile(P.discovery)).json()).environmentId, environmentId)
      await expectStatus(lab.mobile("/pair", { headers: { cookie: `${lab.owner.cookie}; ${lab.session}` } }), 200)
    }
    const ex = desktopPost(windows); if (ownerProfile) ex.headers.cookie = `${lab.owner.cookie}; ${lab.session}`
    eq(hdr(await expectStatus(lab.mobile("/api/auth/pair", ex), 200), "set-cookie"), desktopSet)
  }
  if (preview) {
    lab.save = v => lab.owner(P.settings, settingsReq(v, bookmark)); await expectStatus(lab.save({ idleMinutes: 5 }), 204)
    lab.power = { idle: false, busy: ["maintenance", "recent-activity"] }
    lab.advance = async (ms = 0) => {
      lab.elapsed = (lab.elapsed ?? 0) + ms; lab.machine.archiveAfter = new Date(Date.now() + lab.elapsed + 900000).toISOString()
      return (await lab.controller("https://test-time.invalid/" + lab.elapsed)).json()
    }
    lab.onHome = (_r, u) => u.pathname === P.preview ? new Response(new ReadableStream({ start(c) { c.enqueue(Buffer.of(42)) } }), { headers: { "content-type": "text/event-stream" } }) : undefined
    lab.preview = async (desk = false) => {
      const r = await (desk ? lab.mobile(P.preview, desktopRead) : lab.owner(P.preview))
      eq(r.status, 200); const rd = r.body.getReader(); deq(Array.from((await rd.read()).value), [42]); return rd
    }
  }
  if (link) {
    lab.enableBotLink(); lab.machine.state = "idle"; lab.owner = await lab.login(); await expectStatus(lab.owner("/app"), 200)
    lab.pair = async (input = linkBody, headers = linkBg) => {
      const r = await lab.owner(P.linkPair, jsonPost(input, { cookie: `${lab.owner.cookie}; ${lab.session}`, origin, ...headers }))
      eq(r.status, 200, await r.clone().text()); return r.json()
    }
    lab.unlink = (peer = linkPeer.id) => lab.owner(P.linkPair + "?" + new URLSearchParams({ computer: peer }),
      { method: "DELETE", headers: { cookie: `${lab.owner.cookie}; ${lab.session}`, origin, ...linkBg } })
  }
  if (passkeys) {
    lab.owner = await lab.login(bookmark)
    const id = randomBytes(32), keys = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, false, ["sign", "verify"])
    const { x, y } = await crypto.subtle.exportKey("jwk", keys.publicKey)
    const post = (p, body, visit = lab.mobile) => visit(P.pk + p, jsonPost(body, { origin: bookmark }))
    const options = async (act = "login") => {
      const r = await post(act + "/options", undefined, act === "login" ? lab.mobile : lab.owner)
      eq(r.status, 200); match(hdr(r, "cache-control"), /no-store/); return r.json()
    }
    const register = async ({ flags = 0x45, label = "  My laptop  ", credential = id, point = x } = {}) => {
      const c = await options("register"); eq(c.rp.id, new URL(bookmark).hostname); deq(c.pubKeyCredParams, [{ type: "public-key", alg: -7 }])
      eq(c.authenticatorSelection.userVerification, "required"); eq(c.authenticatorSelection.residentKey, "preferred")
      const data = Buffer.concat([
        authData(bookmark, flags, 0), Buffer.alloc(16), Buffer.from([0, credential.length]), credential,
        Buffer.from([0xa5, 1, 2, 3, 0x26, 0x20, 1, 0x21, 0x58, 32]), Buffer.from(point, "base64url"), Buffer.from([0x22, 0x58, 32]), Buffer.from(y, "base64url"),
      ])
      const att = Buffer.concat([Buffer.from("a363666d74646e6f6e656761747453746d74a068617574684461746158", "hex"), Buffer.from([data.length]), data])
      return post("register/verify", { id: b64(credential), label, attestationObject: b64(att), clientDataJSON: b64(JSON.stringify({ type: "webauthn.create", challenge: c.challenge, origin: bookmark, crossOrigin: false })) }, lab.owner)
    }
    const assertion = async ({ count = 0, flags = 5, rp = bookmark, client = {}, next = "/inbox?q=hello", challenge } = {}) => {
      const data = authData(rp, flags, count), raw = JSON.stringify({ type: "webauthn.get", challenge: challenge ?? (await options()).challenge, origin: bookmark, crossOrigin: false, ...client })
      const sig = Buffer.from(await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, keys.privateKey, Buffer.concat([data, sha(raw)])))
      const der = p => { while (p.length > 1 && !p[0]) p = p.subarray(1); return Buffer.concat([Buffer.of(2, p.length + (p[0] >= 128 ? 1 : 0)), ...(p[0] >= 128 ? [Buffer.of(0)] : []), p]) }
      const pb = Buffer.concat([der(sig.subarray(0, 32)), der(sig.subarray(32))])
      return { id: b64(id), clientDataJSON: b64(raw), authenticatorData: b64(data), next, signature: b64(Buffer.concat([Buffer.of(0x30, pb.length), pb])) }
    }
    lab.pk = { options, register, assertion, verify: body => post("login/verify", body), id: b64(id) }
  }
  return lab
}

// 1. External wake
test("external wake secret fail-closed and malformed ingress rejection", async t => {
  const lab = await fixture(t, { bookmarkOrigin: bookmark }), w = (o, s) => lab.send(P.extWake, o, s)
  for (const s of [undefined, "", "short"]) {
    lab.grantSecret = s; await lab.restart()
    for (const r of [extWakeReq(), extWakeReq({ body: "bad JSON" })]) { const res = await w(r); eq(res.status, 403); eq(await res.text(), "") }
  }
  lab.grantSecret = externalWakeSecret; await lab.restart()
  const req = extWakeReq(), now = Math.floor(Date.now() / 1000), withH = (k, v) => ({ ...req, headers: { ...req.headers, [k]: v } })
  const bad403 = [
    withH("origin", origin), withH("cookie", "session=123"), withH("authorization", exportAuth.authorization),
    ...["upgrade", "origin", "cookie", "authorization"].map(h => withH("x-test-wake-header", h)),
    withH("content-encoding", "identity"), withH("sec-fetch-site", "cross-site"), withH("content-type", "text/plain"),
    withH("x-omb-wake-signature", req.headers["x-omb-wake-signature"] + "="), withH("x-omb-wake-signature", "v1=" + "a".repeat(43)),
    extWakeReq({ secret: bindings.OMB_CLOUD_BOOTSTRAP_SECRET }), extWakeReq({ machineId: "another-home" }),
    extWakeReq({ machineId: bindings.BOAT_MACHINE_ID }), extWakeReq({ signedAt: now - 302 }), extWakeReq({ signedAt: now + 302 }),
    extWakeReq({ signedAt: "0" + now }), extWakeReq({ signedAt: "+ " + now }), extWakeReq({ body: "bad JSON", secret: key }),
  ]
  await expectAll(bad403, w, 403)
  await expectAll(["", "invalid", "{}", '["fixture-home"]', '{"machineId":"fixture-home","unknown":true}',
    '{"machineId":"fixture-home","machineId":"fixture-home"}', req.body.padEnd(4097, " "), Buffer.from([0xff])], body => w({ ...req, body }), 400)
  await expectAll([P.extWake + "?", P.extWake + "?x=1", P.extWake + "/", P.extWake.toUpperCase(), P.extWake.replace("/wake", "/%77ake"), P.extWake.replace("/wake", "/wake-up")], p => lab.send(p, req))
  await expectAll(["GET", "HEAD", "OPTIONS", "PUT"], method => w({ method, headers: req.headers }))
  await expectAll([bookmark, "https://other.example.com"], site => w(req, site))
  eq(await (await lab.controller("https://test-external-wake.invalid/")).json(), 0)
  await expectStatus(lab.controller(origin + P.extWake, bad403.at(-2)), 403); deq(lab.calls, [])
})

test("external wake coalescing, durable cooldown, replay suppression, refusals, billing guard and pause fence", async t => {
  await withLab(t, { metrics: true, grantSecret: externalWakeSecret }, async lab => {
    await lab.idle(); lab.calls.length = 0; const awake0 = await lab.status(), t0 = Date.now(), s0 = Math.floor(t0 / 1000)
    await expectJson(lab.send(P.extWake, extWakeReq({ signedAt: s0 })), { ok: true, woke: false })
    ok(lab.calls.length && lab.calls.every(c => c.method === "GET")); await lab.restart()
    await noCalls(lab, () => expectJson(lab.send(P.extWake, extWakeReq({ signedAt: s0 + 1 })), { ok: true, woke: false }))
    eq((await lab.status()).visits, awake0.visits); eq((await lab.status()).stopRequests, awake0.stopRequests)

    await lab.tick(); await lab.tick(); const before = await lab.status(); eq(lab.machine.state, "archived"); ok(before.wakeAt > Date.now())
    const now = t0 + 62_000, req = extWakeReq({ signedAt: Math.floor(now / 1000) }); lab.workerNow = now; await lab.restart(); lab.calls.length = 0
    let concurrent
    const first = await hold(lab, "onResume", () => lab.send(P.extWake, req), async () => {
      concurrent = lab.send(P.extWake, req)
      while (await (await lab.controller("https://test-external-wake.invalid/")).json() < 2) await new Promise(r => setTimeout(r, 10))
    })
    for (const [r, woke] of [[await first, true], [await concurrent, false]]) {
      ok(r.ok); deq(await r.json(), { ok: true, woke }); eq(hdr(r, "set-cookie"), null); eq(hdr(r, "cache-control"), "no-store")
    }
    const after = await lab.status(); eq(after.visits, before.visits); ok(after.lastExternalWake >= now); eq(after.resumeRequests, before.resumeRequests + 1)
    deq(lab.calls.map(c => `${c.method}:${c.path}`), ["GET:/api/v1/sandboxes/" + bindings.BOAT_MACHINE_ID, "GET:/api/v1/limits", "POST:/api/v1/sandboxes/" + bindings.BOAT_MACHINE_ID + "/resume"])
    lab.workerNow = now + 61_000; await lab.restart()
    await noCalls(lab, () => expectJson(lab.send(P.extWake, req), { ok: true, woke: false })); eq((await lab.status()).lastExternalWake, after.lastExternalWake)
  })
  await withLab(t, { metrics: true, grantSecret: externalWakeSecret }, async lab => {
    await noCalls(lab, () => expectStatus(lab.send(P.extWake, extWakeReq()), 409)); eq((await lab.status()).visits, 0)
    await lab.idle(); const logs = []; lab.captureLog = e => logs.push(e.message)
    Object.assign(lab.machine, { state: "archived", id: "bx_abcdefgh" }); await lab.restart()
    await noCalls(lab, () => expectStatus(lab.send(P.extWake, extWakeReq()), 409))
    Object.assign(lab.machine, { id: bindings.BOAT_MACHINE_ID, billingMultiplier: 2 }); lab.workerNow = Date.now(); await lab.restart(); lab.calls.length = 0
    const send = () => lab.send(P.extWake, extWakeReq({ signedAt: Math.floor(lab.workerNow / 1000) }))
    await expectStatus(send(), 503); deq(lab.calls.map(c => c.path), ["/api/v1/sandboxes/" + bindings.BOAT_MACHINE_ID])
    await lab.restart(); await noCalls(lab, () => expectStatus(send(), 503))
    deq(logs.map(JSON.parse), [{ event: "external_app_wake", status: 503 }])
    lab.machine.billingMultiplier = 1; lab.workerNow += 61_000; lab.resumeStatus = 502; await lab.restart(); lab.calls.length = 0
    await expectStatus(send(), 503); await expectStatus(send(), 503); eq(lab.count("/resume"), 1)
    deq(logs.map(JSON.parse), Array(2).fill({ event: "external_app_wake", status: 503 }))
    Object.assign(lab, { workerNow: lab.workerNow + 61_000, resumeStatus: undefined, health: { app: "openmausbot", ok: false }, commandStatus: 502 })
    lab.machine.state = "idle"; await lab.restart(); await expectStatus(lab.visit("/app"), 503); eq(lab.count("/commands"), 1)
    lab.calls.length = 0; await expectStatus(send(), 503); eq(lab.count("/commands"), 0)
  })
  const lab = await fixture(t, { grantSecret: externalWakeSecret }); await lab.idle(); lab.machine.state = "archived"; lab.calls.length = 0
  const send = () => lab.send(P.extWake, extWakeReq())
  await expectStatus(await hold(lab, "onLimits", send, () => expectStatus(lab.admin("pause", {}), 409)), 409)
  ok((await lab.status()).paused); eq(lab.count("/resume"), 0); const pausedBefore = await lab.status()
  await noCalls(lab, () => expectStatus(send(), 409)); deq(await lab.status(), pausedBefore)
})

// 2. Wake receipts
test("wake receipts privacy, zero-wake on both origins, ingress checks and controller re-verification", async t => {
  const lab = await fixture(t, { metrics: true, probeAlarm: true, bookmarkOrigin: bookmark }), w = (r, s) => lab.send(P.woke, r, s)
  lab.noWrites = true; await lab.restart(); await noCalls(lab, () => expectStatus(w(wokeReq()), 409))
  deq(await lab.wakeStats(), { requests: 1, writes: 0 }); eq(await lab.alarm(), null); eq((await lab.status()).lastHomeWake, undefined)
  lab.noWrites = false; await lab.restart(); await lab.idle(); await lab.tick()
  const before = await lab.status(), alarm = await lab.alarm(); ok(alarm > 0 && before.stopRequests === 1 && lab.machine.state === "archived"); lab.calls.length = 0

  lab.failWakeForward = true; await lab.restart(); const req = wokeReq(), ts = Number(req.headers["x-omb-cloud-timestamp"])
  for (const [bad, code] of [
    [wokeReq({ machineId: "another-home" }), 401], [wokeReq({ machineId: bindings.BOAT_MACHINE_ID }), 401], [wokeReq({ secret: key }), 401],
    [wokeReq({ nonce: "a".repeat(23) }), 401], [wokeReq({ signedAt: ts - 302 }), 401], [wokeReq({ signedAt: ts + 315 }), 401], [wokeReq({ signedAt: "0" + ts }), 401],
    [{ ...req, headers: { "content-type": "application/json" } }, 401], [{ ...req, body: req.body + " " }, 401], [{ ...req, body: req.body.slice(0, -1) }, 401],
    [wokeReq({ body: "[1,1700000000000]" }), 400], [wokeReq({ body: '{"v":2,"wokeAt":1}' }), 400], [wokeReq({ body: '{"v":1,"wokeAt":1,"machineId":"other"}' }), 400],
    [wokeReq({ body: '{"v":1,"wokeAt":1,"wokeAt":2}' }), 400], [wokeReq({ body: Buffer.from([0xff]) }), 400], [wokeReq({ wokeAt: 0 }), 400],
    [wokeReq({ wokeAt: 1.5 }), 400], [wokeReq({ wokeAt: 9007199254740992 }), 400], [wokeReq({ body: req.body.padEnd(257, " ") }), 400],
    ...["origin", "cookie", "authorization", "content-encoding"].map(h => [{ ...req, headers: { ...req.headers, [h]: "invalid" } }, 403]),
  ]) await expectStatus(w(bad), code)
  await expectAll([P.woke + "?", P.woke + "?x=1", P.woke + "/", P.woke.toUpperCase(), P.woke.replace("/woke", "/%77oke"), "/api/cloud/desktop/wake", "/_omb/pause", "/_omb/activate"], p => lab.send(p, req))
  await expectStatus(w({ headers: req.headers }), 403); await expectStatus(w(req, "https://other.example.com"), 403); deq(await lab.wakeStats(), { requests: 0, writes: 0 })

  lab.failWakeForward = false; await lab.restart(); const at = Date.now()
  for (const [r, code] of [[wokeReq({ body: JSON.stringify({ v: 1, wokeAt: at }).padEnd(257, " ") }), 400], [wokeReq({ secret: key }), 401]]) {
    r.headers["x-omb-edge-received-at"] = String(at); await expectStatus(lab.controller(origin + P.woke, r), code)
  }
  deq(await lab.wakeStats(), { requests: 2, writes: 0 }); eq((await lab.status()).lastHomeWake, undefined)

  const now = Date.now(), wokeAt = now - 6 * 3600000, signedAt = Math.floor(now / 1000) - 2
  for (const [site, wake, s] of [[origin, wokeAt, signedAt], [bookmark, wokeAt + 1, signedAt + 1]]) {
    const r = await w(wokeReq({ wokeAt: wake, signedAt: s }), site); eq(r.status, 204); eq(hdr(r, "cache-control"), "no-store"); eq(await r.text(), "")
  }
  const { lastHomeWake, dbBytes: _d, wasmBytes: _w, ...after } = await lab.status(), { dbBytes: _d0, wasmBytes: _w0, ...exp } = before
  deq(after, exp); eq(lastHomeWake.wokeAt, wokeAt + 1); ok(lastHomeWake.receivedAt >= now); eq(await lab.alarm(), alarm); deq(lab.calls, [])
  await expectStatus(lab.send("/_omb/status", { headers: wokeReq().headers }), 403)
})

test("wake receipt clock, ordering, replay eviction, storage/lost-reply retries and replacement boundaries", async t => {
  await withLab(t, { bookmarkOrigin: bookmark, probeAlarm: true }, async lab => {
    await lab.idle(); lab.calls.length = 0; const w = (r, s) => lab.send(P.woke, r, s), alarm = await lab.alarm(), admitted = Date.now(), sec = Math.floor(admitted / 1000), logs = []
    lab.captureLog = e => logs.push(e.message); lab.workerNow = admitted; await lab.restart(3000)
    for (const d of [-301, 301, -300, 300]) {
      const r = wokeReq({ wokeAt: admitted + d, signedAt: sec + d }); r.headers["x-omb-edge-received-at"] = String(admitted + d * 1000)
      await expectStatus(w(r, bookmark), Math.abs(d) > 300 ? 401 : 204)
      deq((await lab.status()).lastHomeWake, Math.abs(d) > 300 ? undefined : { wokeAt: admitted + d, receivedAt: admitted })
    }
    deq(await lab.wakeStats(), { requests: 2, writes: 2 }); eq(await lab.alarm(), alarm)

    const t1 = admitted + 700_000, s1 = Math.floor(t1 / 1000) - 1; lab.workerNow = t1; await lab.restart()
    const newer = wokeReq({ wokeAt: t1 - 6000, signedAt: s1 }), older = wokeReq({ wokeAt: t1 - 2000, signedAt: s1 - 5, nonce: "a".repeat(24) }), tie = wokeReq({ wokeAt: t1, signedAt: s1, nonce: "b".repeat(24) })
    await expectStatus(w(newer), 204); const afterOrder = await lab.status(); eq(afterOrder.lastHomeWake.wokeAt, t1 - 6000)
    await lab.restart(); ok((await Promise.all([newer, older, tie, newer].map(r => w(r)))).every(r => r.status === 204)); deq(await lab.status(), afterOrder)
    lab.workerNow = t1 + 320_000; await lab.restart(); await expectStatus(w(newer), 401); deq(await lab.status(), afterOrder)

    lab.workerNow = t1 + 1_000_000; await lab.restart(); const first = Math.floor(lab.workerNow / 1000) - 300
    for (let i = 0; i < 64; i++) await expectStatus(w(wokeReq({ signedAt: first + i, wokeAt: lab.workerNow + i })), 204)
    const full = await lab.status(), next = wokeReq({ signedAt: first + 64, wokeAt: lab.workerNow + 64 })
    await expectStatus(w(next), 409); deq(await lab.wakeStats(), { requests: 65, writes: 64 }); deq(await lab.status(), full)
    lab.workerNow += 1000; await lab.restart(); await expectStatus(w(next), 204); eq((await lab.status()).lastHomeWake.wokeAt, JSON.parse(next.body).wokeAt)

    const t2 = lab.workerNow + 700_000, retryReq = wokeReq({ wokeAt: t2, signedAt: Math.floor(t2 / 1000) })
    Object.assign(lab, { workerNow: t2, failWakeWrites: 2 }); await lab.restart(); const beforeFail = await lab.status()
    await expectStatus(w(retryReq), 503); deq(await lab.wakeStats(), { requests: 2, writes: 2 }); deq(await lab.status(), beforeFail)
    lab.failWakeWrites = 1; await lab.restart(); deq(logs, ["Home wake receipt storage unavailable"])
    await expectStatus(w(retryReq), 204); deq(await lab.wakeStats(), { requests: 2, writes: 2 }); deq(logs, ["Home wake receipt storage unavailable"])

    const t3 = t2 + 700_000, lost = wokeReq({ signedAt: Math.floor(t3 / 1000) - 300, wokeAt: t3 - 1000 })
    Object.assign(lab, { failWakeWrites: 0, workerNow: t3, loseWakeReplies: 1 }); await lab.restart(3000)
    await expectStatus(w(lost), 204); deq(await lab.wakeStats(), { requests: 2, writes: 1 })
    const afterLost = await lab.status(); deq(afterLost.lastHomeWake, { wokeAt: t3 - 1000, receivedAt: t3 })
    lab.loseWakeReplies = 0; await lab.restart(3000); await expectStatus(w(lost), 204)
    deq(await lab.wakeStats(), { requests: 1, writes: 0 }); deq(await lab.status(), afterLost); eq(await lab.alarm(), alarm); deq(lab.calls, [])
  })
  const lab = await fixture(t, { maintenance: true, probeAlarm: true }), w = r => lab.send(P.woke, r), alarm = await lab.alarm(), req = wokeReq(); lab.calls.length = 0
  const refuse = async requests => { const r = await expectStatus(w(req), 409); eq(hdr(r, "cache-control"), "no-store"); deq(await lab.wakeStats(), { requests, writes: 0 }); eq(await lab.alarm(), alarm) }
  lab.machine.id = replacement; await lab.restart(); await refuse(1)
  lab.machine.id = bindings.BOAT_MACHINE_ID; lab.legacyPause = "draining"; await lab.restart()
  const draining = await lab.status(); eq(draining.paused, true); await refuse(1); deq(await lab.status(), draining)
  lab.legacyPause = undefined; await lab.beginPause(); const paused0 = await lab.status(); await refuse(2); deq(await lab.status(), paused0); await expectStatus(lab.activate(), 200)

  const now = Date.now(), stamp = Math.floor(now / 1000) - 3, prior = wokeReq({ wokeAt: now, signedAt: stamp }), earlier = wokeReq({ wokeAt: now - 1000, signedAt: stamp - 1 })
  for (const r of [earlier, prior]) await expectStatus(w(r), 204)
  const prevObs = (await lab.status()).lastHomeWake; await lab.replace(replacement)
  const paused = await lab.status(); eq(paused.paused, true); deq(paused.lastHomeWake, prevObs)
  await expectStatus(w(wokeReq({ signedAt: stamp + 1, nonce: "a".repeat(24) })), 409); deq(await lab.wakeStats(), { requests: 1, writes: 0 }); deq(await lab.status(), paused)
  await expectStatus(lab.activate(), 200); const active = await lab.status(); eq(active.lastHomeWake, undefined); await expectStatus(w(prior), 204); deq(await lab.status(), active)

  for (const [delta, nextId] of [[0, "bx_87654323"], [-5, "bx_87654324"]]) {
    const distinct = wokeReq({ wokeAt: now, signedAt: stamp + delta }); await expectStatus(w(distinct), 204)
    const rec = (await lab.status()).lastHomeWake; eq(rec.wokeAt, now)
    for (const r of [prior, earlier, distinct]) { await expectStatus(w(r), 204); deq((await lab.status()).lastHomeWake, rec) }
    await lab.replace(nextId); await expectStatus(lab.activate(), 200)
  }
  lab.oldWake = { home_id: bindings.OMB_CLOUD_MACHINE_ID, boat_id: "bx_87654324", signed_at: stamp, woke_at: now - 10, received_at: now }
  await lab.replace("bx_87654325"); lab.oldWake = undefined
  deq((await lab.status()).lastHomeWake, { wokeAt: now - 10, receivedAt: now }); await expectStatus(lab.activate(), 200)
  const replay = wokeReq({ signedAt: stamp, wokeAt: now - 10 }), fresh = wokeReq({ signedAt: stamp - 1, wokeAt: now })
  await expectStatus(w(replay), 204); eq((await lab.status()).lastHomeWake, undefined); await expectStatus(w(fresh), 204); await expectStatus(w(replay), 204)
  eq((await lab.status()).lastHomeWake.wokeAt, now); deq(await lab.wakeStats(), { requests: 3, writes: 1 }); deq(lab.calls, [])
})

// 3. Core proxy, bookmarks, redirects, WebSocket, streaming, resume confirmation
test("personal sandbox/limits guards, no-mutation identity checks and completed stopped snapshot", async t => {
  const org = { id: "synthetic-team", name: "Example" }
  const badSandbox = [{ team: org }, { team: undefined }, { team: {} }, { team: "personal" }, { team: null, teamId: org.id }, { team: null, visibility: "shared" }, { team: null, access: "use" }, { team: null, teamRole: "member" }]
  const badLimits = [
    { teamId: org.id }, { team: org }, { teamRole: "owner" }, { teamRole: "" }, { teamRole: 42 }, { keepGoing: undefined }, { keepGoing: null },
    { keepGoing: { enabled: true } }, { subscriptionRemainingSeconds: 1199 }, { linearSeats: 1 }, { nextSeat: {} },
    { planIncluded: { vmHoursRemaining: 0.31, periodEnd: new Date(Date.now() + 3600000).toISOString() } },
  ]
  for (const [state, method] of [["archived", "POST"], ["running", "PATCH"]]) {
    await withLab(t, {}, async lab => {
      await lab.login(); const sb = lab.machine; Object.assign(sb, { state, archiveAfter: new Date(Date.now() + 60000).toISOString() })
      const extra = state === "archived" ? [{ nextStartDollars: 1 }, ...["minute", "hour", "day"].map(w => ({ starts: { ...limits().starts, [w]: { remaining: 2 } } }))] : []
      for (const [own, wal] of [...badSandbox.map(o => [o, {}]), ...[...badLimits, ...extra].map(w => [{ team: null }, w])]) {
        Object.assign(sb, { teamId: undefined, teamRole: undefined, visibility: null, access: "owner" }, own); lab.capacity = { ...limits(), ...wal }; const n = lab.calls.length
        await expectStatus(lab.visit("/app"), 503); const got = lab.calls.slice(n)
        deq(got.filter(c => c.method !== "GET"), []); eq(got[0].path, "/api/v1/sandboxes/" + bindings.BOAT_MACHINE_ID); ok(got.every(c => c.path.startsWith("/api/v1/")))
      }
      delete sb.teamRole; sb.id = "other"; lab.capacity = limits(); await expectStatus(lab.visit("/app"), 503); ok(lab.calls.every(c => c.method === "GET"))
      sb.id = bindings.BOAT_MACHINE_ID; lab.capacity = { ...limits(), hasSeatPlan: true, linearSeats: 0, nextSeat: null }
      const res = await lab.visit("/app"), mut = lab.calls.filter(c => c.method !== "GET")
      eq(mut.length, 1); eq(mut[0].method, method); eq(res.status, state === "archived" ? 503 : 200)
    })
  }
  await withLab(t, {}, async lab => {
    await lab.login(); Object.assign(lab.machine, { state: "stopped", stop: { status: "completed" }, archiveAfter: null, access: "owner" })
    lab.capacity.hasSeatPlan = true; await lab.visit("/app"); await lab.visit("/app"); eq(lab.count("/resume"), 1)
  })
})

test("pre-auth form POST, bookmarks, isolation, pairing, streaming, WS and redirects", { timeout: 10000 }, async t => {
  const lab = await fixture(t), prompt = await lab.send("/")
  eq(prompt.status, 401); eq(hdr(prompt, "referrer-policy"), "same-origin"); match(await prompt.text(), /<form method="post" action="\/_omb\/login">/)
  await expectStatus(lab.send("/?key=" + key), 403); await expectStatus(lab.send("/", {}, bookmark), 403)
  for (const s of [null, "null", "https://elsewhere.test"]) {
    const h = { "content-type": "application/x-www-form-urlencoded", ...(s === null ? {} : { origin: s }) }
    eq(hdr(await expectStatus(lab.send("/_omb/login", { method: "POST", body: "key=" + key, headers: h, redirect: "manual" }), 403), "set-cookie"), null)
  }
  const primary = await lab.login()
  await expectAll(["/_omb/prepare", "/%5fomb/archive", "/api/cloud/power", "/?_token=bad"], p => lab.visit(p))
  await expectStatus(lab.visit("/", { headers: { origin: "https://other.invalid" } }), 403); await expectStatus(lab.visit("/", { method: "POST" }), 403)
  for (const inv of ["https://status.invalid", "https://pause.invalid", "https://clock.invalid", "https://export.invalid", "https://activate.invalid", boat, "https://other.workers.dev"]) {
    lab.bookmarkOrigin = inv; await lab.restart(); await expectStatus(lab.send("/", {}, inv), 403, inv); await expectStatus(lab.admin("status"), 200)
  }
  lab.bookmarkOrigin = bookmark; await lab.restart()
  const bp = await lab.send("/", {}, bookmark); eq(bp.status, 401); eq(hdr(bp, "referrer-policy"), "same-origin"); match(await bp.text(), /action="\/_omb\/login"/)
  await expectAll([["/", bookmark + ":8443"], ["/", "https://sub.bookmark.example.com"], ["/", "http://bookmark.example.com"], ["/app", bookmark]], ([p, s]) => lab.send(p, {}, s))
  await expectStatus(primary("/app", {}, bookmark), 403)
  for (const s of [origin, "null", bookmark + ":443", "https://BOOKMARK.example.com", bookmark + "/"]) {
    const r = await expectStatus(lab.send("/_omb/login", { method: "POST", body: "key=" + key, redirect: "manual", headers: { origin: s, "content-type": "application/x-www-form-urlencoded" } }, bookmark), 403)
    eq(hdr(r, "access-control-allow-origin"), null)
  }
  const alias = await lab.login(bookmark); await expectStatus(alias("/app", {}, origin), 403)
  await expectAll([["status", "GET"], ["export/head", "GET"], ["pause", "POST"], ["activate", "POST"]], ([p, method]) => alias("/_omb/" + p, { method, headers: exportAuth }, bookmark))
  await expectAll(["/_OMB/PREPARE", "/%5fomb/archive", "/api/cloud/pairing", "/api/auth/pair", "/app?_token=fixture"], p => alias(p))
  await expectAll([{ origin }, { origin: bookmark, "sec-fetch-site": "cross-site" }, {}], headers => alias("/app", { method: "POST", body: "test", headers }))
  await expectAll([{ upgrade: "websocket", origin }, { upgrade: "websocket" }], headers => alias("/ws", { headers })); eq(lab.calls.length, 0)

  lab.resumeStatus = 502; deq((await Promise.all([alias("/app"), primary("/app")])).map(r => r.status), [503, 503])
  await lab.restart(); await expectStatus(alias("/app"), 503); eq(lab.count("/resume"), 1)
  Object.assign(lab.machine, { state: "running", archiveAfter: new Date(Date.now() + 60000).toISOString() })
  lab.readback = { owner: "wrong@example.invalid" }; eq(hdr(await expectStatus(primary("/", { redirect: "manual" }), 503), "set-cookie"), null)
  lab.readback = {}; const paired = await alias("/", { redirect: "manual" })
  eq(paired.status, 303); eq(hdr(paired, "location"), "/"); match(hdr(paired, "set-cookie"), /^omb_session_/)
  noMatch(hdr(paired, "set-cookie"), /\bDomain=/i); noMatch(await paired.text(), /omb_pair_/)
  eq(await (await primary("/", { headers: { cookie: `${primary.cookie}; ${lab.session}` } })).text(), "app:/"); eq(lab.count("/pairing"), 2)

  for (const [visit, site] of [[primary, origin], [alias, bookmark]]) {
    const r = await visit("/api/write?q=1", { method: "POST", body: "hi", headers: { origin: site, "x-omb-cloud-signature": "bad", "x-forwarded-host": "bad" } })
    eq(await r.text(), "app:/api/write?q=1hi"); eq(hdr(r, "set-cookie"), "app=kept; Secure")
    const h = lab.calls.at(-1).headers; eq(h.get("origin"), boat); eq(h.get("cookie").trim(), "app=active; _port_auth=synthetic-port")
    eq(h.get("x-omb-cloud-signature"), null); eq(h.get("x-forwarded-host"), null)
    const wsRes = await visit("/ws", { headers: { origin: site, upgrade: "websocket" } }); eq(wsRes.status, 101)
    const ws = wsRes.webSocket, got = new Promise(res => ws.addEventListener("message", e => res(e.data))); ws.accept(); ws.send("ping-" + site); eq(await got, "ping-" + site); ws.close()
  }
  eq(lab.calls.filter(c => c.method === "PATCH").length, 1)
  const rd = (await primary("/events")).body.getReader(); eq(new TextDecoder().decode((await rd.read()).value), "first"); lab.finish(); ok((await rd.read()).done)

  const redir = (v, from) => { lab.location = from; return v("/redirect", { redirect: "manual" }) }
  for (const [from, to] of [[origin + "/next", "/next"], [boat + "/next", "/next"], ["/next", "/next"], ["next?q=1#part", "/next?q=1#part"], ["?q=1#part", "/redirect?q=1#part"], ["//fixture.example.workers.dev/next", "/next"]]) {
    eq(hdr(await expectStatus(redir(primary, from), 302, from), "location"), origin + to)
  }
  await expectStatus(redir(primary, bookmark + "/next"), 403)
  for (const from of [origin + "/next", boat + "/next", bookmark + "/next", "/next", "next", "//bookmark.example.com/next"]) eq(hdr(await expectStatus(redir(alias, from), 302, from), "location"), bookmark + "/next")
  for (const from of [
    "https://user:password@fixture.example.workers.dev/next", "https://@fixture.example.workers.dev/next", "//user@fixture.example.workers.dev/next",
    "https://FIXTURE.example.workers.dev/next", origin + ":443/next", "https:/fixture.example.workers.dev/next", "https://%66ixture.example.workers.dev/next",
    "https://fixture.example.workers.dev\\next", "blob:" + origin + "/fixture", "https://elsewhere.invalid/next", "//elsewhere.invalid/next", "/next?%5ftoken=fixture",
  ]) eq(hdr(await expectStatus(redir(primary, from), 403, from), "location"), null)
  lab.bookmarkOrigin = undefined; await lab.restart(); await expectStatus(alias("/app"), 403); eq(await (await primary("/app")).text(), "app:/app"); eq(lab.count("/resume"), 1)
})

test("concurrent visits, bounded reconciliation, delayed health, oversized resume and quick 200 confirmation", { timeout: 15000 }, async t => {
  await withLab(t, {}, async lab => {
    eq((await lab.status()).resumeRequests, 0); eq(lab.calls.length, 0); await lab.login(); await expectStatus(lab.visit("/_omb/status"), 403)
    lab.resumeStatus = 502; for (const r of await Promise.all([lab.visit(), lab.visit()])) { eq(r.status, 503); eq(hdr(r, "refresh"), "5") }
    await noCalls(lab, async () => eq((await lab.status()).resumeRequests, 1))
    await lab.restart(91000); eq(hdr(await expectStatus(lab.visit(), 503), "refresh"), "5"); await lab.visit(); eq((await lab.status()).resumeRequests, 1)
    await lab.restart(97000); lab.resumeStatus = 202; await lab.visit(); eq((await lab.status()).resumeRequests, 2); eq((await lab.status()).resumeAccepted, 1); eq(lab.count("/resume"), 2)
    lab.machine.state = "ready"; lab.health = { app: "openmausbot", ok: false }; await expectStatus(lab.visit(), 503)
    deq(JSON.parse(lab.calls.find(c => c.path.endsWith("/commands")).body), { command: "/home/user/omb/bin/omb-runtime start", detached: true })
    lab.health = { app: "openmausbot" }; lab.delay = 3200; await expectStatus(lab.visit(), 503); ok(!lab.calls.some(c => c.path === "/"))
    lab.delay = 0; for (const r of [await lab.visit("/app"), await lab.visit("/app")]) eq(await r.text(), "app:/app")
  })
  const resumeCase = (status, fn) => withLab(t, {}, async lab => { await lab.login(); lab.resumeStatus = status; await fn(lab) })
  for (const status of [202, 503]) {
    await resumeCase(status, async lab => {
      lab.resumeBody = new Uint8Array(300_000); await lab.visit(); await lab.restart(); const st = await lab.status()
      eq(st.resumeRequests, 1); eq(st.lastResumeHttpStatus, status); eq(st.resumeAccepted, status === 202 ? 1 : 0)
    })
  }
  await resumeCase(200, async lab => {
    lab.onResume = () => Object.assign(lab.machine, { state: "idle", stoppedAt: null })
    await expectStatus(lab.visit(), 503); eq((await lab.status()).lastResumeHttpStatus, 200); eq((await lab.status()).resumeAccepted, 1)
    await lab.restart(); for (const r of await Promise.all([lab.visit("/app"), lab.visit("/app")])) eq(await r.text(), "app:/app")
    eq((await lab.status()).resumeAccepted, 1); eq(lab.count("/resume"), 1)
  })
  await resumeCase(200, async lab => {
    lab.onResume = () => Object.assign(lab.machine, { state: "running", stoppedAt: null })
    lab.failQuickCount = true; await lab.restart(); await expectStatus(lab.visit(), 503); eq((await lab.status()).resumeAccepted, 0)
    lab.failQuickCount = false; await lab.restart(); eq(await (await lab.visit("/app")).text(), "app:/app")
    await lab.restart(); eq((await lab.status()).resumeRequests, 1); eq((await lab.status()).resumeAccepted, 1); eq(lab.count("/resume"), 1)
  })
  await resumeCase(200, async lab => {
    await lab.visit(); eq((await lab.status()).resumeAccepted, 0); await lab.restart()
    for (const p of [
      () => Object.assign(lab.machine, { state: "running", stoppedAt: null, access: "guest" }),
      () => Object.assign(lab.machine, { state: "init", access: "owner" }),
      () => { Object.assign(lab.machine, { state: "ready", archiveAfter: new Date(Date.now() - 1000).toISOString() }); lab.capacity.keepGoing.enabled = true },
    ]) { p(); await lab.visit(); eq((await lab.status()).resumeAccepted, 0) }
    Object.assign(lab, { capacity: limits(), health: { app: "openmausbot", ok: false } }); lab.machine.archiveAfter = new Date(Date.now() + 900000).toISOString()
    await lab.visit(); await lab.restart(); await lab.visit(); eq((await lab.status()).resumeAccepted, 1); eq(lab.count("/resume"), 1)
  })
})

// 4. Backup, sleep, incremental chunks, alarms, maintenance pause & activation
test("multi-chunk backup, lost stop reply, missed wake, legacy lease pins and visit-during-transfer", async t => {
  const lab = await fixture(t), legacyData = Buffer.alloc(512, 41), legacySha = sha(legacyData).toString("hex")
  lab.legacy = { generation: 1, lease: "a".repeat(32), bytes: legacyData.length, sha256: legacySha, expiresAt: 1 }
  await lab.restart(); await lab.idle(); await exported(lab, 1, legacyData)
  lab.stopStatus = 502; await lab.tick(); const asleep = await lab.status()
  eq(asleep.generation, 2); eq(asleep.stopRequests, 1); eq(asleep.wakeAt, lab.due - 420000); eq(lab.parent, legacySha)
  await expectStatus(lab.visit("/_omb/export/2"), 403); deq(await lab.head(), { generation: 2, bytes: lab.data.length, sha256: lab.sha })
  await exported(lab, 1, legacyData); await exported(lab, 2, lab.data)
  await lab.restart(30000); await lab.tick(); eq((await lab.status()).resumeRequests, 0)
  await lab.restart(370000); await lab.tick(); await lab.tick(); eq((await lab.status()).resumeRequests, 1)
  lab.machine.state = "ready"; await lab.tick(); eq(lab.lease, null); eq((await lab.status()).stopRequests, 1)
  await exported(lab, 1, legacyData); await exported(lab, 2, lab.data)

  lab.stopStatus = undefined; lab.machine.archiveAfter = new Date(Date.now() + 1_300_000).toISOString(); lab.due = Date.now() + 1_200_000
  for (const corrupt of [true, false]) {
    lab.corrupt = corrupt; let visit
    await hold(lab, "onArchive", () => lab.tick(), async () => { visit = await lab.visit("/app") })
    eq(visit.status, 503); eq(lab.lease, null); eq((await lab.status()).stopRequests, 1); await expectStatus(lab.visit("/app"), 200)
  }
})

test("backup refusals, corrupt/stale/readback/size/clock/alarm/budget gates and sleep consent deadlines", async t => {
  const lab = await fixture(t); await lab.idle()
  lab.refuse = true; await lab.tick(); ok(!lab.calls.some(c => c.path === "/_omb/prepare")); lab.refuse = false
  for (const patch of [{ corrupt: true }, { corrupt: false, frozen: 409 }, { frozen: undefined, badRead: true }]) {
    Object.assign(lab, patch); await lab.restart(); await lab.tick(); eq(lab.lease, null); eq((await lab.status()).generation, 0)
  }
  lab.badRead = false
  for (const [bytes, usedBytes, exhausted] of [[maxBytes + 1, 0, false], [0, 0, false], [maxBytes, 790_000_000, false], [pilotBytes, 800_000_000, false], [pilotBytes, 0, true]]) {
    Object.assign(lab, { receipt: { bytes }, usedBytes, exhausted }); await lab.restart(); await lab.tick(); eq(lab.lease, null); eq((await lab.status()).generation, 0)
  }
  eq(lab.count("/_omb/thaw"), 6); ok(!lab.calls.some(c => c.path.endsWith("/stop")))

  Object.assign(lab, { receipt: {}, usedBytes: undefined, exhausted: false, badAlarm: true })
  await lab.restart(); await lab.tick(); eq((await lab.status()).generation, 1); eq(lab.lease, null)
  lab.power.at = Date.now() - 40000; await lab.tick().catch(() => {}); eq((await lab.status()).stopRequests, 0)
  lab.badAlarm = false; delete lab.power.at; await lab.restart(); const beforeSleep = lab.count("/sleep")
  for (const delay of [180000, 400000, 535000]) { lab.due = Date.now() + delay; await lab.tick(); eq((await lab.status()).stopRequests, 0) }
  lab.due = Date.now() + 540000; await lab.tick(); eq((await lab.status()).wakeAt, lab.due - 420000); eq((await lab.status()).stopRequests, 1); eq(lab.count("/sleep") - beforeSleep, 4)

  await withLab(t, {}, async pushed => { await pushed.idle(); pushed.due = pushed.power.nextDueAt + 3600000; await pushed.tick(); eq((await pushed.status()).wakeAt, pushed.due - 420000) })
})

test("stop-dispatch visit without deadline wakes once and workerd alarm reconciles committed stop", { timeout: 15000 }, async t => {
  await withLab(t, {}, async lab => {
    await lab.idle(); lab.due = null; let visit
    await hold(lab, "onStop", () => lab.tick(), async () => { eq((await lab.status()).wakeAt, null); visit = await lab.visit("/app") })
    eq(visit.status, 503); await lab.restart(); await lab.tick(); await lab.tick(); eq((await lab.status()).resumeRequests, 1); eq((await lab.status()).stopRequests, 1)
  })
  const auto = await fixture(t); await auto.idle(); const reconciled = new Promise(res => { auto.afterStop = res })
  await auto.tick(); await reconciled; eq((await auto.status()).resumeRequests, 0); eq((await auto.status()).wakeAt, auto.due - 420000)
})

test("pilot/cap boundary round-trips, interrupted 100 MiB incremental backup and uncommitted chunk reuse", { timeout: 90000 }, async t => {
  for (const bytes of [pilotBytes - 1, pilotBytes, pilotBytes + 1, previousMaxBytes, previousMaxBytes + 1, maxBytes - 1, maxBytes]) {
    await withLab(t, { metrics: true }, async lab => {
      lab.data = Buffer.alloc(bytes, 23); lab.data[bytes - 1] = 79
      if (bytes === pilotBytes || bytes > previousMaxBytes) lab.stream = () => chunkStream(lab.data, 17011)
      await lab.idle(); neq(lab.power.nextDueAt, lab.due); const n = lab.calls.length; await lab.tick()
      const reqs = lab.calls.slice(n), st = await lab.status(), chunks = Math.ceil(bytes / 65536)
      eq(st.stopRequests, 1); eq(st.wakeAt, lab.due - 420000); eq(reqs.filter(c => c.method === "GET" && c.path === "/_omb/archive").length, 1); ok(reqs.length < 50)
      eq(Number(st.committed), chunks); eq(JSON.parse(st.budget)[1], chunks); ok(st.wasmBytes < 4 * 1024 * 1024)
      await lab.restart(); await exported(lab, 1, lab.data); ok((await lab.status()).wasmBytes < 4 * 1024 * 1024)
    })
  }
  await withLab(t, { metrics: true }, async lab => {
    await lab.idle(); lab.badAlarm = true; await lab.restart(); const prev = lab.data; await lab.tick(); const pin = await lab.head()
    lab.data = Buffer.alloc(100 * 1024 * 1024, 61); lab.stream = () => chunkStream(lab.data.subarray(0, previousMaxBytes + 17), 17011); const n = lab.calls.length; await lab.tick()
    eq(lab.calls.slice(n).filter(c => c.method === "GET" && c.path === "/_omb/archive").length, 1); eq(lab.lease, null); deq(await lab.head(), pin)
    const mid = await lab.status(); eq(mid.stopRequests, 0); eq(Number(mid.committed), 3); eq(JSON.parse(mid.budget)[1], 3 + 1600)
    lab.badAlarm = false; lab.stream = () => chunkStream(lab.data, 17011); await lab.restart(); await lab.tick(); const st = await lab.status()
    eq(st.generation, 2); eq(st.stopRequests, 1); eq(Number(st.committed), 3 + 1600); eq(JSON.parse(st.budget)[1], 3 + 3200); eq(lab.parent, pin.sha256)
    await lab.restart(); await exported(lab, 1, prev); await exported(lab, 2, lab.data)
  })
  const lab = await fixture(t, { metrics: true }); await lab.idle(); lab.badAlarm = true; await lab.restart(); const prev = lab.data; await lab.tick(); const pin = await lab.head()
  lab.data = Buffer.alloc(pilotBytes, 57); let highWater
  for (const delta of [-1, 1, 0]) {
    const body = Buffer.alloc(pilotBytes + delta, 57); if (!delta) body[body.length - 1] ^= 1
    lab.stream = () => chunkStream(body, 17011); await lab.tick(); const st = await lab.status()
    eq(lab.lease, null); eq(st.generation, 1); eq(st.stopRequests, 0); deq(await lab.head(), pin); eq(Number(st.committed), 3)
    highWater ??= st.dbBytes; ok(st.dbBytes < highWater + 1024 * 1024); await lab.restart()
  }
  Object.assign(lab, { stream: null, badAlarm: false, missing: "chunk/207" }); await lab.restart(); await lab.tick(); eq((await lab.status()).generation, 1); eq(lab.lease, null)
  lab.missing = undefined; await lab.restart(); await lab.tick(); eq((await lab.status()).stopRequests, 1); eq(lab.parent, pin.sha256)
  await exported(lab, 1, prev); await exported(lab, 2, lab.data); lab.badRead = true; await lab.restart(); neq((await lab.admin("export/2")).status, 200)
})

test("cold recovery hold/retry/7m cutoff and unpaused provider/mismatch cron exceptions", async t => {
  for (const status of [200, 502]) {
    await withLab(t, {}, async lab => {
      lab.commandStatus = status === 200 ? undefined : status; await lab.login(); await lab.visit(); lab.machine.state = "idle"; lab.health = {}
      await lab.restart(60000); await lab.tick(); eq(lab.count("/commands"), 1)
      await lab.restart(174000); eq(hdr(await expectStatus(lab.visit("/app"), 503), "refresh"), "5")
      await lab.restart(350000); await lab.tick(); eq(lab.count("/commands"), 1); eq(lab.count("/api/health"), 3); eq(lab.count("/app"), 0); eq(lab.count("/api/cloud/power"), 0)
      await lab.restart(365000); await lab.tick(); eq(lab.count("/commands"), 2); lab.health = { app: "openmausbot" }
      await lab.restart(410000); await lab.tick(); eq(lab.count("/api/cloud/power"), 1); eq(await (await lab.visit("/app")).text(), "app:/app"); eq(lab.count("/resume"), 1)
    })
  }
  await withLab(t, {}, async lab => {
    await lab.login(); lab.machine.state = "ready"; lab.health = {}; lab.commandStatus = 409
    await lab.visit(); await lab.restart(61000); await lab.tick(); eq(lab.count("/commands"), 2)
    await lab.restart(421000); eq(hdr(await expectStatus(lab.visit(), 503), "refresh"), null); ok(!lab.calls.some(c => c.path === "/"))
  })
  const err = await fixture(t); await err.login(); err.resumeStatus = 403; await expectStatus(err.visit("/app"), 503); eq((await err.status()).lastResumeHttpStatus, 403)
  err.resumeStatus = 429; eq((await err.tick()).outcome, "exception"); eq((await err.status()).lastResumeHttpStatus, 429)
  err.machine.id = replacement; await err.restart(); await noCalls(err, async () => eq((await err.tick()).outcome, "exception"))
})

test("status pre-bind, pause ID scoping, two-generation retention, paused cron/alarm and rollback", { timeout: 10000 }, async t => {
  await withLab(t, { bookmarkOrigin: bookmark }, async lab => {
    lab.noWrites = true; await lab.restart()
    eq(hdr(await expectJson(lab.admin("status"), {
      boatMachineId: bindings.BOAT_MACHINE_ID, paused: false, generation: 0, wakeAt: null, lastActivation: null, lastResumeHttpStatus: null, resumeRequests: 0, resumeAccepted: 0, stopRequests: 0,
    }), "cache-control"), "no-store")
    lab.noWrites = false; lab.machine.id = replacement; await lab.restart(); eq((await lab.status()).boatMachineId, replacement)
    lab.machine.id = bindings.BOAT_MACHINE_ID; await lab.restart(); await lab.login(); await expectStatus(lab.visit("/_omb/status"), 403); eq(lab.calls.length, 0)

    await lab.idle(); lab.badAlarm = true; await lab.restart(); const alias = await lab.login(bookmark), prev = lab.data
    await lab.tick(); const first = await lab.head(); lab.data = Buffer.alloc(9000, 7); await lab.tick(); eq(lab.parent, first.sha256)
    const head = await lab.head(); eq(head.generation, 2); const before = await lab.status(), { pauseId } = await (await lab.admin("pause", {})).json(), calls = lab.calls.length
    lab.noWrites = true; await lab.restart(); eq(hdr(await expectJson(lab.admin("status"), { ...before, paused: true, pauseId }), "cache-control"), "no-store")
    for (const req of [
      lab.send("/_omb/status"), lab.visit("/_omb/status"), lab.send("/_omb/status", { headers: exportAuth }, bookmark), alias("/_omb/status"),
      lab.send("/_omb/status", { headers: { ...exportAuth, origin } }), lab.send("/_omb/status?probe=1", { headers: exportAuth }),
      lab.send("/_omb/status", { headers: exportAuth }, "https://other.invalid"), lab.send("/_omb/status", { headers: exportAuth }, "https://status.invalid"),
    ]) { const r = await req; eq(r.status, 403); ok(!(await r.text()).includes(pauseId)) }
    ok(!(await (await lab.send("/", {}, bookmark)).text()).includes(pauseId) && !(await (await lab.send()).text()).includes(pauseId))
    await expectStatus(lab.visit("/app"), 503); eq(lab.calls.length, calls); lab.noWrites = false; await lab.restart()
    neq((await lab.admin("activate", { ...head, boatMachineId: replacement, pauseId })).status, 200)
    lab.machine.id = replacement; await lab.restart(); neq((await lab.admin("activate", { ...first, boatMachineId: replacement, pauseId })).status, 200)
    await expectJson(lab.admin("activate", { ...head, boatMachineId: replacement, pauseId }), { paused: false, boatMachineId: replacement })
    deq(Buffer.from(await (await lab.admin("export/1")).arrayBuffer()), prev); eq((await lab.status()).generation, 2); eq(lab.calls.length, calls)
  })
  const lab = await fixture(t, { maintenance: true, probeAlarm: true }), badAct = b => lab.activate(b).then(r => neq(r.status, 200))
  const before = await lab.status(), alarm = await lab.alarm(), n = lab.calls.length; ok(alarm > Date.now())
  await lab.pause(); await lab.restart(); const intr = await lab.status()
  match(intr.pauseId, /^[0-9a-f]{32}$/); deq(intr, { ...before, paused: true, pauseId: intr.pauseId })
  await lab.beginPause(); neq(lab.pauseId, intr.pauseId); await badAct({ pauseId: undefined })
  lab.noWrites = true; const outcomes = []
  for (const id of [bindings.BOAT_MACHINE_ID, replacement]) {
    lab.machine.id = id; await lab.restart(id === replacement ? 300_000 : 0)
    outcomes.push((await lab.tick()).outcome, (await lab.tick()).outcome)
    eq(hdr(await expectStatus(lab.visit("/app"), 503), "refresh"), null); deq(await lab.status(), { ...before, paused: true, pauseId: lab.pauseId }); eq(await lab.alarm(), alarm); eq(lab.calls.length, n)
  }
  deq(outcomes, ["ok", "ok", "ok", "ok"])
  const completed = new Promise(res => { lab.onAlarm = res }); await lab.alarm("POST"); eq(await completed, true); eq(await lab.alarm(), null)
  lab.machine.id = "malformed"; await lab.restart(); eq((await lab.tick()).outcome, "exception")
  lab.machine.id = replacement; lab.failPauseRead = true; await lab.restart(); eq((await lab.tick()).outcome, "exception")
  Object.assign(lab, { failPauseRead: false, noWrites: false }); await lab.restart(); await expectStatus(lab.activate(), 200)
  const first = await (await lab.pause()).json(); eq(first.paused, true); await badAct()
  const second = await (await lab.pause()).json(); await badAct({ pauseId: first.pauseId })
  await expectStatus(lab.activate({ pauseId: second.pauseId }), 200); await badAct(); await expectStatus(lab.activate({ pauseId: second.pauseId }), 200)
  deq(await lab.status(), { ...before, boatMachineId: replacement, lastActivation: lab.activationReceipt(second.pauseId) })
})

test("activation idempotency, rejection, legacy receipts/markers, commit failure and arming races", { timeout: 10000 }, async t => {
  await withLab(t, { maintenance: true }, async lab => {
    const badAct = b => lab.activate(b).then(r => neq(r.status, 200)); await badAct({ pauseId: "e".repeat(32) })
    let arms = 0; lab.armGate = () => { arms++ }; await lab.replace(); const prior = lab.pauseId; await lab.beginPause(); await lab.restart()
    const paused = await lab.status(), calls = lab.calls.length
    const wrong = [{ pauseId: prior }, { pauseId: undefined }, { pauseId: null }, { pauseId: "e".repeat(32) }, { pauseId: "" },
      { boatMachineId: bindings.BOAT_MACHINE_ID }, { generation: 0 }, { generation: 2 }, { sha256: "0".repeat(64) }, { bytes: 1 }, { unexpected: "value" }]
    for (const b of wrong) { await badAct(b); deq(await lab.status(), paused); eq(arms, 0) }
    lab.loseReply = true; await lab.restart(); await expectStatus(lab.activate(), 503); eq(arms, 1)
    const committed = await lab.status(); eq(committed.boatMachineId, replacement); eq(Object.hasOwn(committed, "pauseId"), false); deq(committed.lastActivation, lab.activationReceipt())
    Object.assign(lab, { loseReply: false, noWrites: true }); await lab.restart()
    for (let i = 0; i < 2; i++) await expectJson(lab.activate(), { paused: false, boatMachineId: replacement })
    for (const b of wrong) await badAct(b); deq(await lab.status(), committed); eq(arms, 1); eq(lab.calls.length, calls); lab.noWrites = false
    for (const pauseId of [undefined, null]) {
      lab.oldActivation = { ...lab.activationReceipt(), bytes: null, pauseId }; await lab.restart()
      deq(await lab.status(), { ...committed, lastActivation: null }); await badAct({ pauseId }); await badAct(); await expectStatus(lab.admin("export/head"), 200)
    }
    lab.oldActivation = undefined; await lab.beginPause(); await expectStatus(lab.activate(), 200)
    await lab.tick(); eq((await lab.status()).generation, 2); deq((await lab.status()).lastActivation, lab.activationReceipt())
    const h2 = await lab.head(), p2 = { generation: h2.generation, sha256: h2.sha256 }; await badAct(); await badAct(p2)
    lab.machine.id = bindings.BOAT_MACHINE_ID; await lab.restart(); neq((await lab.admin("status")).status, 200); await badAct(p2)
    await lab.beginPause(); await badAct(p2); eq((await lab.status()).boatMachineId, replacement); lab.machine.id = replacement
    for (const m of ["yes", "draining", "a".repeat(31), "A".repeat(32), "g".repeat(32)]) {
      lab.legacyPause = m; await lab.restart(); eq((await lab.tick()).outcome, "exception"); await badAct(p2); await badAct({ ...p2, pauseId: m })
      const st = await lab.status(); eq(st.paused, true); eq(Object.hasOwn(st, "pauseId"), false)
    }
    lab.legacyPause = undefined; await lab.beginPause(); eq((await lab.status()).lastActivation, null); await expectStatus(lab.activate(p2), 200)
  })
  const lab = await fixture(t, { maintenance: true }), badAct = b => lab.activate(b).then(r => neq(r.status, 200))
  lab.failCommit = true; await lab.replace(); await badAct()
  lab.failCommit = false; await lab.restart(); eq((await lab.status()).paused, true); eq((await lab.status()).boatMachineId, bindings.BOAT_MACHINE_ID)
  lab.noWrites = true; await lab.restart(); await badAct(); eq((await lab.status()).paused, true); lab.noWrites = false
  const g = gate(); lab.armGate = () => { g.hit(); return g.wait() }; await lab.restart(); const pending = lab.activate(); await g.started
  try {
    eq((await lab.status()).boatMachineId, bindings.BOAT_MACHINE_ID); await badAct(); await expectStatus(lab.pause(), 409)
    eq(Object.hasOwn(await lab.status(), "pauseId"), false); eq((await lab.tick()).outcome, "exception")
  } finally { g.release() }
  neq((await pending).status, 200); eq((await lab.status()).paused, true); await badAct()
  const intr = lab.pauseId; lab.armGate = null; await lab.beginPause(); await badAct({ pauseId: intr })
  lab.changeHead = true; await lab.restart(); await badAct()
  const st = await lab.status(); eq(st.generation, 2); eq(st.paused, true); eq(st.boatMachineId, bindings.BOAT_MACHINE_ID)
})

// 5. Desktop pairing, quiet reads, limit-resets
test("desktop link page, scoped cookie pairing, invalid cookies, cancellation, wake, logout and expiry", async t => {
  const lab = await fixture(t, { phone: true }), m = (p, o) => lab.mobile(p, o), pair = (b, h) => m("/api/auth/pair", h ? jsonPost(b, h) : desktopPost(b))
  await noCalls(lab, async () => {
    const page = await m("/pair"); eq(page.status, 200); const text = await page.text()
    for (const tag of ["style", "script"]) ok(hdr(page, "content-security-policy").includes("sha256-" + sha(text.split(`<${tag}>`)[1].split(`</${tag}>`)[0]).toString("base64")))
    match(text, /history.replaceState/); noMatch(text, /omb_sess_|omb_pair_|__Host-omb-edge/)
    await expectStatus(lab.send("/pair"), 403); await expectStatus(m("/pair?code=anything"), 403)
    await expectStatus(pair(windows), 401); await expectStatus(m("/api/bots", desktopRead), 403)
    const exp = await m("/", { headers: { cookie: lab.session } }); eq(exp.status, 401); match(await exp.text(), /Owner key/)
  })
  await lab.open()
  await noCalls(lab, async () => {
    await expectAll([{ origin: "null" }, { origin }, { origin: bookmark, "sec-fetch-site": "cross-site" }, { origin: bookmark, ...phoneHeaders }, { origin: bookmark, "content-encoding": "gzip" }], h => pair(windows, h))
    await expectAll([{ ...windows, browser: true }, { ...windows, cookie: false }, { ...windows, code: "invalid" }], bad => pair(bad), 401)
  })
  lab.expectedPair = windows; const redeem = () => pair(windows)
  for (const inv of [desktopSet.replace("; Secure", ""), desktopSet + "; Domain=example.com", desktopSet.replace("omb_session_", "other_")]) {
    lab.desktopCookie = inv; const r = await redeem(); eq(r.ok, false); eq(hdr(r, "set-cookie"), null); await expectStatus(m("/api/bots", desktopRead), 403)
  }
  lab.desktopCookie = null; lab.onPair = () => lab.owner("/api/auth/pairing/test-offer", { method: "DELETE", headers: { origin: bookmark } })
  eq(hdr(await expectStatus(redeem(), 401), "set-cookie"), null); await expectStatus(m("/api/bots", desktopRead), 403); lab.onPair = null
  await lab.open()
  for (let n = 0; n < 2; n++) { const r = await redeem(); eq(r.status, 200); eq(hdr(r, "set-cookie"), desktopSet); eq((await r.json()).token, undefined) }
  await lab.restart(); eq((await (await m(P.session, desktopRead)).json()).id, "computer"); match(await (await m("/", { ...desktopRead, redirect: "manual" })).text(), /Create computer link/)
  await noCalls(lab, async () => {
    await expectStatus(pair({ ...windows, attemptId: "another-try" }), 401); await expectStatus(pair({ ...windows, cookie: false }, {}), 401)
    await expectAll(["/_omb/status", P.android, "/api/cloud/pairing", "/api/pair", "/api/auth/pair"], p => m(p, desktopRead))
    await expectAll([{ cookie: desktopCookie + "; " + desktopCookie }, { cookie: desktopCookie.replace("1584068f46a9", "a584068f46a9") },
      { cookie: desktopCookie, authorization: "Bearer bogus" }, { cookie: desktopCookie, origin: "https://other.example.com" }, { authorization: "Bearer " + desktopCookie.split("=")[1] }], headers => m("/api/bots", { headers }))
    await expectStatus(lab.send("/api/bots", desktopRead), 403)
  })
  await expectStatus(lab.owner("/api/auth/sessions/computer", { method: "DELETE", headers: { origin: bookmark } }), 200)
  await noCalls(lab, async () => { await expectStatus(m("/", desktopRead), 401); await expectStatus(redeem(), 401) })

  await lab.pairDesktop(); await lab.restart(); Object.assign(lab.machine, { state: "stopped", stop: { status: "completed" }, archiveAfter: null, access: "owner" })
  const read = () => m("/api/bots", desktopRead); await Promise.all([read(), read()]); eq(lab.count("/resume"), 1)
  Object.assign(lab.machine, { state: "idle", archiveAfter: new Date(Date.now() + 900000).toISOString() })
  await expectStatus(m("/api/auth/logout", { method: "POST", headers: { cookie: desktopCookie, origin: bookmark } }), 200); await expectStatus(read(), 403)
  await lab.pairDesktop(); await lab.restart(3601000); await expectStatus(read(), 403)
})

test("browser cookie deferral, second-tab logout, missing Home cookie and origin-bound quiet reads", async t => {
  for (const rollback of [false, true]) {
    await withLab(t, { phone: true, ownerProfile: true }, async lab => {
      const cookie = `${lab.owner.cookie}; ${lab.session}`
      if (rollback) await browserPolls(lab); else eq((await (await lab.mobile(P.session, { headers: { cookie } })).json()).owner, bindings.OWNER_EMAIL)
      await lab.sleep(); const st = await lab.status(); eq(st.stopRequests, 1); lab.rolledBackRegistry = rollback; await lab.restart()
      await noCalls(lab, async () => { for (const p of ["/api/inbox", P.session, "/api/inbox"]) deq(await stockRefusalPoll(lab, cookie, p), [503, "unconfirmed"]) })
      eq((await lab.status()).resumeRequests, 0); eq((await lab.status()).visits, st.visits)
      const fg = () => lab.mobile("/", { headers: { cookie }, redirect: "manual" })
      await expectStatus(fg(), 503); eq((await lab.status()).resumeRequests, 1); lab.machine.state = "idle"; await expectStatus(fg(), 200); deq(await stockRefusalPoll(lab, cookie), [200, null])
    })
  }
  await withLab(t, { phone: true, ownerProfile: true }, async lab => {
    const primary = await lab.login()
    await noCalls(lab, async () => {
      for (const [site, owner] of [[bookmark, lab.owner.cookie], [origin, primary.cookie]]) {
        const read = cookie => lab.send("/api/inbox", { headers: { cookie, "x-omb-background": "1" } }, site)
        for (const extra of ["", "; unrelated=abc"]) { const r = await expectUnconfirmed(read(owner + extra)); eq(r.headers.has("set-cookie"), false); eq(r.headers.has("location"), false); eq((await r.json()).action, "reload_home") }
        for (const c of ["unrelated=other", owner + "x", `${owner}; ${owner}`, site === bookmark ? primary.cookie : lab.owner.cookie, owner + "; omb_session_bad=", owner + "; omb_session_bad", `${owner}; ${lab.session}; ${lab.session}`]) {
          eq((await expectStatus(read(c), 403)).headers.has("x-omb-cloud-power"), false)
        }
      }
    })
    const browser = await browserPolls(lab)
    lab.onHome = (req, url) => url.pathname === "/api/auth/logout" && req.method === "POST" ? J({ ok: true }, { headers: { "set-cookie": lab.session.split("=")[0] + "=; Max-Age=0; Path=/" } }) : undefined
    match(hdr(await expectStatus(lab.mobile("/api/auth/logout", { method: "POST", headers: { origin: bookmark, cookie: browser.headers.cookie } }), 200), "set-cookie"), /Max-Age=0/)
    await lab.sleep(); const asleep = await lab.status(); await lab.restart(); const owner = lab.owner.cookie
    await noCalls(lab, async () => { for (const [p, c] of [["/api/inbox", owner], [P.session, owner + "; unrelated=hidden"], [P.inbox, owner]]) deq(await stockRefusalPoll(lab, c, p), [503, "unconfirmed"]) })
    eq((await lab.status()).resumeRequests, 0); eq((await lab.status()).visits, asleep.visits)
    const visit = () => lab.mobile("/", { headers: { cookie: owner }, redirect: "manual" })
    await expectStatus(visit(), 503); eq((await lab.status()).resumeRequests, 1); lab.machine.state = "idle"
    ok(hdr(await expectStatus(visit(), 303), "set-cookie").includes(lab.session)); deq(await stockRefusalPoll(lab, `${owner}; ${lab.session}`), [200, null])
  })

  const lab = await fixture(t, { lending: true, ownerProfile: true }), ren = await browserPolls(lab), m = (p, o) => lab.mobile(p, o)
  await lab.pairPhone(); const { ticket } = await (await m("/api/auth/stream-ticket", jsonPost({}, phoneHeaders))).json()
  const pollPaths = [
    "/api/inbox", P.session, "/api/threads/thread-1/messages?limit=80", "/api/threads/thread-1/messages?limit=1&around=message-1",
    "/api/threads/thread-1/messages?limit=8&before=message-1", "/api/threads/thread-1/job?since=1792354900000",
    "/api/threads/thread-1/job?since=1792354900000&wait=25000&version=abcde-fghij_klmn", "/api/bots/bot-1?messages=80",
    "/api/auth/sessions", "/api/phones", P.sharing, "/api/time-zone", "/api/settings/custom-domain", "/api/pending", "/api/bots/bot-1/pending",
  ]
  const extraQuiet = ["/api/limit-resets", "/api/diagnostics/storage", "/api/needs-you", "/api/me", "/api/computers/browsing", "/api/license", "/api/usb-phones", "/api/bots/bot_1/bot-api"]
  lab.power = { lastActivityAt: Date.now() - 600000 }; const at0 = lab.power.lastActivityAt
  lab.onHome = (req, u) => { if (pollPaths.includes(u.pathname + u.search) && hdr(req, "x-omb-background") !== "1") lab.power.lastActivityAt = Date.now() }
  lab.noWrites = true; await lab.restart(); const visits = (await lab.status()).visits
  for (const p of pollPaths) {
    const n = lab.calls.length; await expectStatus(m(p, ren), 200, p)
    deq(lab.calls.slice(n).map(c => c.path + c.search), ["/api/v1/sandboxes/" + bindings.BOAT_MACHINE_ID, "/api/cloud/power?idleMinutes=10", p])
    eq(hdr(lab.calls.at(-1), "x-omb-background"), "1"); eq(hdr(lab.calls.at(-1), "cookie"), lab.session + "; _port_auth=synthetic-port")
  }
  lab.noWrites = false; await lab.restart()
  for (const p of extraQuiet) { await expectStatus(m(p, ren), 200, p); eq(lab.calls.at(-1).path + lab.calls.at(-1).search, p === "/api/limit-resets" ? "/api/limit-resets?refresh=1" : p); eq(hdr(lab.calls.at(-1), "x-omb-background"), "1") }
  eq((await lab.status()).visits, visits); eq(lab.power.lastActivityAt, at0)

  const bh = { cookie: `${lab.owner.cookie}; ${lab.session}`, "sec-fetch-site": "same-origin" }, ah = { cookie: desktopCookie + "; unrelated=hidden", "sec-fetch-site": "none" }
  const forged = { "x-omb-background": "1", "x-omb-probe": "address", "x-omb-cloud-power": "asleep", "x-omb-runtime": "forged", "x-omb-edge-received-at": "1", "x-omb-cloud-signature": "forged", "x-openmausbot-companion": "forged" }
  for (const [p, headers, cookie, bearer] of [["/api/inbox", bh, lab.session, null], ["/api/bots?messages=3", ah, desktopCookie, null], ["/api/instances", ah, desktopCookie, null],
    ["/api/live/call", ah, desktopCookie, null], [P.session, { cookie: desktopCookie, "sec-fetch-site": "same-origin" }, desktopCookie, null], [P.inbox, phoneHeaders, null, phoneHeaders.authorization]]) {
    const r = await expectStatus(m(p, { headers: { ...headers, ...forged } }), 200), sent = lab.calls.at(-1).headers
    eq(r.headers.has("set-cookie"), false); eq(sent.get("x-omb-background"), "1"); eq(sent.get("authorization"), bearer)
    eq(sent.get("cookie"), [cookie, "_port_auth=synthetic-port"].filter(Boolean).join("; "))
    for (const f of ["x-omb-probe", "x-omb-cloud-power", "x-omb-edge-received-at", "x-omb-cloud-signature", "x-openmausbot-companion"]) eq(sent.has(f), false)
  }
  const op = await lab.login()
  await noCalls(lab, () => expectAll([
    [bookmark, { cookie: lab.session }], [bookmark, { cookie: `${bh.cookie}; ${desktopCookie}` }], [bookmark, { cookie: bh.cookie + "x" }],
    [bookmark, { cookie: bh.cookie.replace("8799_", "bad_") }], [bookmark, { cookie: `${op.cookie}; ${lab.session}` }], [bookmark, { cookie: bh.cookie, ...phoneHeaders }],
    [bookmark, { cookie: bh.cookie, origin: "https://other.example.com" }], [bookmark, { ...bh, "sec-fetch-site": "cross-site" }],
    [bookmark, { authorization: "Bearer omb_sess_" + key }], [bookmark, { ...phoneHeaders, cookie: desktopCookie }], [origin, { cookie: `${op.cookie}; ${lab.session}` }], [origin, phoneHeaders],
  ], ([site, h]) => lab.send("/api/inbox", { headers: { ...h, "x-omb-background": "1" } }, site)))

  let expV = visits
  for (const p of ["/api/limit-resets?refresh=1", "/api/connectors/connected", "/api/browser-sites?bot=bot_1", "/api/published-apps", "/api/automation-folders", "/api/bots/bot_1/computer/recovery"]) {
    await expectStatus(m(p, ren), 200, p); eq(hdr(lab.calls.at(-1), "x-omb-background"), null); expV++
  }
  eq((await lab.status()).visits, expV); await lab.sleep(true); eq((await dashboard(lab.owner)).phase, "asleep")
  await noCalls(lab, async () => { for (const p of ["/api/inbox", P.session, "/api/threads/thread-1/messages?limit=80", ...extraQuiet]) await expectAsleep(m(p, ren), p) })
  eq((await lab.status()).resumeRequests, 0); eq((await lab.status()).visits, expV)
  const tp = "/api/events?ticket=" + ticket; await expectStatus(m(tp), 503); eq((await lab.status()).resumeRequests, 1); await expectStatus(m(tp), 403); await expectAsleep(m("/api/inbox", ren))
  lab.machine.state = "idle"; eq((await (await m(P.session, { headers: { cookie: ren.headers.cookie, "sec-fetch-site": "same-origin" } })).json()).owner, bindings.OWNER_EMAIL)
  eq(hdr(lab.calls.at(-1), "x-omb-background"), null); await expectStatus(m("/api/inbox", ren), 200)
  await expectStatus(m("/api/auth/sessions/phone", { method: "DELETE", headers: { origin: bookmark, cookie: bh.cookie } }), 200)
  await expectStatus(m(P.inbox, { headers: { ...phoneHeaders, "x-omb-background": "1" } }), 403)
})

test("quiet read lifecycle fences, revocation, stock auth refusals and registry expiry/eviction recovery", async t => {
  await withLab(t, { lending: true, ownerProfile: true }, async lab => {
    const ren = await browserPolls(lab); await lab.pairPhone(); const owner = `${lab.owner.cookie}; ${lab.session}`
    let refusal = 401; lab.onHome = (_r, u) => u.pathname === "/api/inbox" ? J({ code: "session_expired" }, { status: refusal }) : undefined
    const init = await lab.status(); lab.noWrites = true; await lab.restart()
    for (const st of [401, 403]) {
      refusal = st
      for (const c of [owner, desktopCookie, `${lab.owner.cookie}; ${desktopCookie}`]) deq(await stockRefusalPoll(lab, c), [503, "unconfirmed"])
      await expectStatus(lab.mobile("/api/inbox", { headers: { ...phoneHeaders, "x-omb-background": "1" } }), st)
    }
    eq((await lab.status()).visits, init.visits); eq((await lab.status()).resumeRequests, init.resumeRequests)
    Object.assign(lab, { noWrites: false, onHome: undefined }); await lab.restart(); const visits = (await lab.status()).visits; lab.power = { idle: true, busy: [] }
    const stages = ["onPower", "onArchive", "onStop"].map(name => { const g = gate(); lab[name] = async () => { lab[name] = null; g.hit(); await g.wait() }; return g })
    const tick = lab.tick()
    try {
      for (const [i, g] of stages.entries()) {
        await g.started; await noCalls(lab, () => i === 0 ? expectUnconfirmed(lab.mobile("/api/inbox", ren), true) : expectAsleep(lab.mobile("/api/inbox", ren)))
        eq((await lab.status()).visits, visits); g.release()
      }
    } finally { for (const g of stages) g.release() }
    await tick; eq((await lab.status()).stopRequests, 1); await expectStatus(lab.admin("pause", {}), 200); await noCalls(lab, () => expectAsleep(lab.mobile("/api/inbox", ren)))
  })
  await withLab(t, { phone: true, ownerProfile: true }, async lab => {
    const ren = await browserPolls(lab), g = gate()
    lab.onHome = async (_r, u) => { if (u.pathname === "/api/inbox") { g.hit(); await g.wait(); return J({ rows: [] }, { headers: { "set-cookie": "stock=change; Secure" } }) } }
    const poll = lab.mobile("/api/inbox", ren)
    try {
      await g.started
      await expectStatus(lab.mobile("/api/auth/sessions/test", { method: "DELETE", headers: { cookie: ren.headers.cookie, origin: bookmark, "x-omb-background": "1" } }), 200)
      eq(lab.calls.at(-1).headers.has("x-omb-background"), false)
    } finally { g.release() }
    eq((await expectUnconfirmed(poll, true)).headers.has("set-cookie"), false)
    await noCalls(lab, async () => deq(await stockRefusalPoll(lab, ren.headers.cookie), [503, "unconfirmed"]))
  })
  for (const cause of ["expiry", "eviction"]) {
    await withLab(t, { phone: true, ownerProfile: true }, async lab => {
      const ren = await browserPolls(lab)
      if (cause === "expiry") { lab.machine.archiveAfter = new Date(Date.now() + 4501000).toISOString(); await lab.restart(3601000) }
      else { const orig = lab.session; for (let i = 0; i < 32; i++) { lab.session = orig.split("=")[0] + "=omb_sess_" + b64(Buffer.alloc(32, 64 + i)); await browserPolls(lab) }; lab.session = orig }
      await noCalls(lab, async () => {
        const m = await expectUnconfirmed(lab.mobile("/api/inbox", ren)), hint = await m.json()
        eq(hint.action, "reload_home"); match(hint.message, /32 browser sessions/); eq(m.headers.has("location"), false); eq(m.headers.has("set-cookie"), false)
        deq(await stockRefusalPoll(lab, ren.headers.cookie), [503, "unconfirmed"])
      })
      eq((await expectStatus(lab.mobile("/", { headers: { cookie: ren.headers.cookie }, redirect: "manual" }), 200)).headers.has("location"), false)
      await expectStatus(lab.mobile("/api/inbox", ren), 200); eq(hdr(lab.calls.at(-1), "x-omb-background"), "1")
    })
  }
})

test("limit-resets refresh=1 await, concurrent serialization, write-ahead fence, cooldown and 502/504 fencing", async t => {
  const busy = { idle: false, busy: ["recent-activity"] }, lr = "/api/limit-resets"
  const withLr = fn => withLab(t, { phone: true, ownerProfile: true, probeAlarm: true }, async lab => { lab.power = busy; const ren = await browserPolls(lab); return fn(lab, ren) })
  await withLr(async (lab, ren) => {
    const g = gate(), sleepSeen = [], due = Date.now() + 16 * 60_000; lab.due = Date.now() + 48 * 3600_000
    lab.onHome = async (req, u) => {
      if (u.pathname === lr) { eq(u.search, "?refresh=1"); eq(hdr(req, "x-omb-background"), "1"); g.hit(); await g.wait(); lab.due = due; return J({ checkedAt: Date.now(), engines: [] }) }
      if (u.pathname === "/api/cloud/power/sleep") sleepSeen.push(lab.due)
    }
    const poll = lab.mobile(lr, ren); let tick
    try {
      await g.started; lab.power = { idle: true, busy: [] }; await expectUnconfirmed(lab.mobile(lr, ren), true)
      tick = lab.tick(); await new Promise(r => setTimeout(r, 200)); deq(sleepSeen, []); g.release(); await expectStatus(poll, 200); await tick
    } finally { g.release() }
    deq(sleepSeen, [due]); eq((await lab.status()).stopRequests, 1); eq((await lab.status()).wakeAt, due - 420_000)
    lab.machine.state = "archived"; await lab.tick(); eq(await lab.alarm(), due - 420_000)
  })
  await withLr(async (lab, ren) => {
    const n = lab.calls.length, reqs = await hold(lab, "onPower", () => Promise.all(Array.from({ length: 8 }, () => lab.mobile(lr, ren))), async () => {})
    await Promise.all(reqs.map(r => r.text())); deq(reqs.map(r => r.status).sort((a, b) => a - b), [200, 503, 503, 503, 503, 503, 503, 503])
    const s = lab.calls.slice(n); eq(s.filter(c => c.path === "/api/v1/sandboxes/" + bindings.BOAT_MACHINE_ID).length, 1); eq(s.filter(c => c.path === "/api/cloud/power").length, 1); eq(s.filter(c => c.path === lr).length, 1)
  })
  await withLr(async (lab, ren) => {
    const g = gate(), due = Date.now() + 16 * 60_000; lab.due = Date.now() + 48 * 3600_000
    lab.onHome = async (_r, u) => { if (u.pathname === lr) { g.hit(); await g.wait(); return J({ checkedAt: Date.now(), engines: [] }) } }
    const inflight = lab.mobile(lr, ren).catch(() => null)
    try {
      await g.started; await lab.restart(5_000); await lab.sleep(); eq((await lab.status()).stopRequests, 0); ok((await lab.alarm()) > Date.now() + 5_000)
      lab.onHome = undefined; lab.due = due; await lab.restart(96_000); await lab.sleep(); eq((await lab.status()).stopRequests, 1); eq((await lab.status()).wakeAt, due - 420_000)
    } finally { g.release(); await inflight }
  })
  await withLr(async (lab, ren) => {
    lab.machine.archiveAfter = new Date(Date.now() + 1_800_000).toISOString(); const defer = () => noCalls(lab, () => expectUnconfirmed(lab.mobile(lr, ren), true))
    await expectStatus(lab.mobile(lr, ren), 200)
    for (const off of [0, 60_000, 10_000]) { if (off) await lab.restart(off); lab.power = busy; await defer() }
    await lab.restart(301_000); lab.power = busy; lab.onHome = (_r, u) => u.pathname === lr ? new Response("err", { status: 500 }) : undefined
    await expectStatus(lab.mobile(lr, ren), 500); lab.onHome = undefined; await defer()
    await lab.restart(602_000); lab.power = { idle: true, busy: [] }; const n0 = lab.calls.length
    await expectUnconfirmed(lab.mobile(lr, ren), true); eq(lab.calls.slice(n0).some(c => c.path === lr), false)
    lab.power = busy; lab.onHome = (_r, u) => u.pathname === lr ? new Response("fail", { status: 502 }) : undefined; await expectStatus(lab.mobile(lr, ren), 502); lab.onHome = undefined
    await lab.sleep(); eq((await lab.status()).stopRequests, 0); ok((await lab.alarm()) > Date.now() + 602_000); await defer()
    await lab.restart(697_000); lab.power = busy; await defer(); await lab.sleep(); eq((await lab.status()).stopRequests, 1)
    await lab.tick(); await expectStatus(lab.owner("/app"), 503); lab.machine.state = "idle"; lab.power = busy; await expectStatus(lab.owner("/app"), 200)
    lab.onHome = (_r, u) => u.pathname === lr ? new Response("fail", { status: 502 }) : undefined; await expectStatus(lab.mobile(lr, ren), 502); lab.onHome = undefined
    const { pauseId } = await (await lab.admin("pause", {})).json(), { generation, sha256 } = await lab.head()
    await expectStatus(lab.admin("activate", { generation, sha256, boatMachineId: bindings.BOAT_MACHINE_ID, pauseId }), 200); await lab.sleep(); eq((await lab.status()).stopRequests, 1); await defer()
  })
  for (const st of [502, 504]) {
    await withLr(async (lab, ren) => {
      const rg = gate(), hg = gate(), due = Date.now() + 16 * 60_000; let holdH = false; lab.due = Date.now() + 48 * 3600_000
      lab.onHome = async (_r, u) => {
        if (u.pathname === lr) { rg.hit(); await rg.wait(); return new Response("err", { status: st }) }
        if (holdH && u.pathname === "/api/health") { holdH = false; hg.hit(); await hg.wait(); return J({ ok: true }) }
      }
      const poll = lab.mobile(lr, ren)
      try { await rg.started; lab.power = { idle: true, busy: [] }; holdH = true; const tick = lab.tick(); await hg.started; rg.release(); await expectStatus(poll, st); hg.release(); await tick }
      finally { rg.release(); hg.release() }
      eq((await lab.status()).stopRequests, 0); ok((await lab.alarm()) > Date.now())
      lab.onHome = undefined; lab.due = due; await lab.restart(95_000); await lab.sleep(); eq((await lab.status()).stopRequests, 1); eq((await lab.status()).wakeAt, due - 420_000)
    })
  }
})

// 6. Idle browser previews, event streams, MCP OAuth
test("passive streams yield to sleep with 409 retry and idle previews enforce busy/stay-awake/grace/pause", { timeout: 30000 }, async t => {
  await withLab(t, { lending: true, ownerProfile: true }, async lab => {
    await lab.pairPhone(); const phoneEv = "/api/events?ticket=" + (await (await lab.mobile("/api/auth/stream-ticket", jsonPost({}, phoneHeaders))).json()).ticket
    const bRead = p => lab.mobile(p, { headers: { cookie: `${lab.owner.cookie}; ${lab.session}` } }), dRead = p => lab.mobile(p, desktopRead), v0 = (await lab.status()).visits
    await expectStatus(bRead(P.preview), 200); await expectStatus(dRead(P.preview), 200); eq((await lab.status()).visits, v0)
    lab.onHome = (_r, u) => u.pathname === "/api/events" ? new Response(new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode("data: live\n\n")) } }), { headers: { "content-type": "text/event-stream" } }) : undefined
    const open = async r => { eq(r.status, 200); const rd = r.body.getReader(); eq((await rd.read()).done, false); return rd }
    const readers = [await open(await bRead("/api/events")), await open(await dRead("/api/events"))]; eq((await lab.status()).visits, v0)
    readers.push(await open(await lab.mobile(phoneEv))); const v1 = (await lab.status()).visits; eq(v1, v0 + 1)
    let neg = 0; lab.onSleep = () => ++neg === 1 ? new Response(null, { status: 409 }) : null
    await lab.sleep(); eq(neg, 2); eq((await lab.status()).stopRequests, 1); for (const rd of readers) eq((await rd.read()).done, true)
    await lab.tick(); eq((await dashboard(lab.owner)).phase, "asleep")
    await noCalls(lab, async () => {
      for (const p of ["/api/events", "/api/%65vents", "/API/EVENTS", P.preview, P.preview + "?quality=low", "/api/bots/Bot_1-2/browser/%73tream"]) { await expectAsleep(bRead(p), p); await expectAsleep(dRead(p), p) }
      await expectAsleep(dRead(P.session))
    })
    eq((await lab.status()).resumeRequests, 0); eq((await lab.status()).visits, v1)
    await expectStatus(dRead("/api/bots"), 503); eq((await lab.status()).resumeRequests, 1)
    await noCalls(lab, async () => { await expectAsleep(bRead("/api/events")); await expectAsleep(dRead("/api/events")) })
  })
  await withLab(t, { preview: true }, async lab => {
    const r1 = await lab.preview(); eq(await lab.advance(290000), 1); await lab.tick()
    const r2 = await lab.preview(true); await expectStatus(lab.owner("/api/events"), 200); eq(await lab.advance(11000), 2)
    for (const w of ["turn", "run", "handoff", "live-call", "computer", "due-soon"]) { lab.power.busy.push(w); await lab.tick(); eq(await lab.advance(), 2, w); lab.power.busy.pop() }
    const now = Date.now() + lab.elapsed; await lab.tick(); eq(await lab.advance(), 0); for (const rd of [r1, r2]) eq((await rd.read()).done, true)
    const { wakeAt } = await dashboard(lab.owner); ok(wakeAt >= now + 130000 && wakeAt <= Date.now() + lab.elapsed + 130000); eq((await lab.status()).stopRequests, 0)
    await noCalls(lab, async () => { await expectAsleep(lab.owner(P.preview)); await expectAsleep(lab.mobile(P.preview, desktopRead)) })
    await expectStatus(lab.owner("/api/events"), 200); await lab.advance(130000); await lab.sleep(true)
    eq((await lab.status()).stopRequests, 1); eq((await dashboard(lab.owner)).phase, "asleep"); await noCalls(lab, () => expectAsleep(lab.owner(P.preview)))
  })
  await withLab(t, { preview: true }, async lab => {
    await lab.preview(); await expectStatus(lab.save({ stayAwakeMinutes: 120 }), 204); await lab.advance(301000); await lab.tick(); eq(await lab.advance(), 1)
    await expectStatus(lab.save({ stayAwakeMinutes: 0 }), 204); await lab.tick(); eq(await lab.advance(290000), 1)
    await expectStatus(lab.mobile("/api/bots", desktopRead), 200); await lab.advance(11000); await lab.tick(); eq(await lab.advance(), 1)
    await lab.advance(290000); await lab.tick(); eq(await lab.advance(), 0); await expectAsleep(lab.owner(P.preview))
    await expectStatus(lab.owner("/app"), 200); const reopened = await lab.preview(); await lab.advance(301000)
    await hold(lab, "onPower", () => lab.tick(), () => expectStatus(lab.save({ idleMinutes: 5 }), 204))
    eq(await lab.advance(), 1); await lab.advance(301000); await lab.tick(); eq((await reopened.read()).done, true)
    await expectAsleep(lab.owner(P.preview)); await lab.restart(); await lab.advance(); await noCalls(lab, () => expectAsleep(lab.owner(P.preview)))
    await expectStatus(lab.owner(P.wake, postFrom(bookmark)), 200); const afterWake = await lab.preview(true)
    await lab.advance(301000); await lab.tick(); eq((await afterWake.read()).done, true); await expectAsleep(lab.owner(P.preview))
    await expectStatus(lab.save({ idleMinutes: 10 }), 204); await (await lab.preview()).cancel()
  })
  const lab = await fixture(t, { preview: true })
  lab.onHome = () => undefined; eq(await (await lab.owner(P.preview)).text(), "app:" + P.preview); eq(await lab.advance(301000), 0); await lab.tick(); await expectStatus(lab.owner(P.preview), 200)
  lab.onHome = (_r, u) => [P.preview, "/api/events"].includes(u.pathname) ? new Response(new ReadableStream({ start(c) { c.enqueue(Buffer.of(42)) } }), { headers: { "content-type": "text/event-stream" } }) : undefined
  const prev = await lab.preview(), ev = (await lab.mobile("/api/events", desktopRead)).body.getReader(); deq(Array.from((await ev.read()).value), [42])
  await expectStatus(lab.admin("pause", {}), 200); eq((await prev.read()).done, true); eq((await ev.read()).done, true)
  await noCalls(lab, async () => { await expectAsleep(lab.owner(P.preview)); await expectAsleep(lab.mobile("/api/events", desktopRead)) })
})

test("mcp oauth metadata/callback, background marker restrictions, quiet sanitization, diagnostics and abort", { timeout: 15000 }, async t => {
  await withLab(t, { phone: true, ownerProfile: true }, async lab => {
    const state = "a".repeat(43), metaPath = "/mcp-oauth/client-metadata.json", cbPath = "/mcp-oauth/callback?code=auth-code-123&state=" + state, m = (p, o) => lab.mobile(p, o)
    const xsNav = { "sec-fetch-site": "cross-site", "sec-fetch-mode": "navigate", "sec-fetch-dest": "document" }
    await noCalls(lab, async () => {
      const r = await expectJson(m(metaPath), {
        client_id: bookmark + metaPath, client_name: "OpenMausBot", token_endpoint_auth_method: "none", response_types: ["code"],
        grant_types: ["authorization_code", "refresh_token"], redirect_uris: [bookmark + "/mcp-oauth/callback", "http://127.0.0.1/mcp-oauth/callback", "http://[::1]/mcp-oauth/callback"],
      })
      eq(hdr(r, "content-type"), "application/json; charset=utf-8"); eq(hdr(r, "cache-control"), "no-store"); await expectStatus(m(metaPath, { headers: xsNav }), 200)
      await expectStatus(m(metaPath, { headers: { "sec-fetch-site": "cross-site", "sec-fetch-mode": "cors", "sec-fetch-dest": "empty" } }), 403)
      await expectStatus(lab.send(metaPath), 403); await expectStatus(m(metaPath + "?x=1"), 403); await expectStatus(m(metaPath, { method: "POST", headers: { origin: bookmark } }), 403); await expectStatus(m(cbPath), 503)
    })
    await expectStatus(lab.owner("/", { redirect: "manual" }), 303); let mode = "ok"
    lab.onHome = (req, url) => {
      if (url.pathname !== "/mcp-oauth/callback") return
      eq(hdr(req, "cookie"), "_port_auth=synthetic-port"); eq(hdr(req, "authorization"), null)
      if (mode === "redirect") return new Response(null, { status: 302, headers: { location: bookmark + "/" } })
      if (mode === "html") return new Response("<h1>bad</h1>", { status: 200, headers: { "content-type": "text/html" } })
      if (mode === "invalid") return new Response("Invalid sign-in callback.", { status: 400, headers: { "content-type": "text/plain; charset=utf-8" } })
      return new Response("Signed in. You can close this tab and return to OpenMausBot.", { status: 200, headers: { "content-type": "text/plain; charset=utf-8", "set-cookie": "app=must-not-leak" } })
    }
    const v0 = (await lab.status()).visits; let okP
    await hold(lab, "onPower", () => lab.tick(), async () => { okP = m(cbPath, { headers: { cookie: "__Host-omb-edge=forged; app=secret", authorization: "Bearer omb_sess_should_strip", ...xsNav } }) })
    const okR = await okP; eq(okR.status, 200); eq(hdr(okR, "set-cookie"), null); eq(hdr(okR, "referrer-policy"), "no-referrer")
    match(hdr(okR, "content-security-policy"), /sandbox/); eq(await okR.text(), "Signed in. You can close this tab and return to OpenMausBot."); eq((await lab.status()).visits, v0)
    for (const [k, s] of [["invalid", 400], ["redirect", 502], ["html", 502]]) { mode = k; await expectStatus(m(cbPath), s) }
    mode = "ok"
    await expectAll([
      [origin, cbPath, {}], [bookmark, "/mcp-oauth/callback", {}], [bookmark, "/mcp-oauth/callback?state=short", {}], [bookmark, `/mcp-oauth/callback?state=${state}&state=${state}`, {}],
      [bookmark, `/mcp-oauth/callback?state=${state}&_token=1`, {}], [bookmark, cbPath, { headers: { origin: bookmark } }],
      [bookmark, cbPath, { headers: { "sec-fetch-site": "cross-site", "sec-fetch-mode": "no-cors", "sec-fetch-dest": "image" } }], [bookmark, `/mcp-oauth/callback?state=${state}&pad=${"x".repeat(4100)}`, {}],
    ], ([site, p, opts]) => lab.send(p, opts, site))
    await lab.sleep(true); eq((await dashboard(lab.owner)).phase, "asleep")
    await noCalls(lab, async () => { await expectStatus(m(cbPath, { headers: xsNav }), 503); await expectStatus(m(metaPath), 200) })
    eq((await lab.status()).resumeRequests, 0); eq((await lab.status()).visits, v0)
  })
  const lab = await fixture(t, { phone: true, ownerProfile: true }), ren = await browserPolls(lab)
  const api = (p, opts = {}) => lab.mobile(p, { ...opts, headers: { ...ren.headers, ...opts.headers } })
  await noCalls(lab, () => expectAll(["/_omb/export/head", "/api/cloud/power", "/api/auth/pair", "/api/inbox?_token=one"], api))
  for (const [p, opts] of [["/api/inbox/read-all", { method: "POST", headers: { origin: bookmark } }], ["/api/events", {}],
    ["/api/inbox?", {}], ["/api/inbox?ticket=unrecognized", {}], ["/api/inbox", { headers: { "x-omb-background": "1, 1" } }]]) {
    await expectStatus(api(p, opts), 200); eq(lab.calls.at(-1).headers.has("x-omb-background"), false)
  }
  let up; lab.onHome = (_r, u) => u.pathname === "/api/inbox" ? up() : undefined
  up = () => new Response(gzipSync('{"rows":[]}'), { encodeBody: "manual", headers: { "content-type": "application/json", "content-encoding": "gzip", "set-cookie": "stock=change; Secure" } })
  const gz = await expectJson(lab.mobile("/api/inbox", ren), { rows: [] }); eq(gz.headers.has("set-cookie"), false); eq(gz.headers.has("content-encoding"), false)
  up = () => J({ error: "asleep" }, { status: 503, headers: { "x-omb-cloud-power": "asleep" } }); await expectAsleep(lab.mobile("/api/inbox", ren))
  up = () => new Response(null, { status: 303, headers: { location: bookmark + P.session } }); eq((await expectUnconfirmed(lab.mobile("/api/inbox", ren), true)).headers.has("location"), false)
  lab.onHome = undefined; const logs = []; lab.captureLog = e => logs.push(e.message); await lab.restart(); const st0 = await lab.status()
  const def = (s = "unconfirmed") => s === "asleep" ? expectAsleep(lab.mobile("/api/inbox", ren)) : expectJson(lab.mobile("/api/inbox", ren), { error: s }, 503)
  const type = lab.machine.type; lab.machine.type = "private-provider-value"; await def(); await def(); lab.machine.type = type
  lab.onHome = (_r, u) => u.pathname === "/api/cloud/power" ? new Response("private-power-value", { status: 502 }) : undefined; await def()
  lab.onHome = (_r, u) => u.pathname === "/api/inbox" ? new Response(gzipSync(Buffer.alloc(4194305)), { encodeBody: "manual", headers: { "content-encoding": "gzip" } }) : undefined; await def(); await def()
  lab.onHome = (_r, u) => u.pathname === "/api/inbox" ? new Response("private-home-value", { status: 502 }) : undefined; await expectStatus(lab.mobile("/api/inbox", ren), 502)
  lab.onHome = undefined; lab.power = { sleeping: true, idle: false }; await def("asleep"); lab.power = { sleeping: false, idle: false }; eq((await lab.status()).visits, st0.visits)
  const g = gate(); lab.onHome = async (_r, u) => { if (u.pathname === "/api/inbox") { g.hit(); await g.wait(); return J({ rows: [] }) } }
  const poll = lab.signalPoll(ren)
  try { await g.started; await expectStatus(lab.signalPoll({ method: "DELETE" }), 204); await expectUnconfirmed(poll, true); ok((await (await lab.admin("pause", {})).json()).pauseId) } finally { g.release() }
  await def("asleep"); await lab.restart(); deq(logs, ["provider", "power", "response", "home"].map(stage => JSON.stringify({ event: "quiet_read_failed", stage })))
})

// 7. Desktop lending & recovery
test("paired desktop over owner login, isolation, termination and verified root owner bootstrap recovery", async t => {
  await withLab(t, { lending: true, ownerProfile: true }, async lab => {
    const mo = (p, o) => lab.mobile(p, withOwner(lab, o)), visits = (await lab.status()).visits, at = lab.power?.lastActivityAt ?? null, { cloudHome: _c, ...view } = lab.desktopIdentity
    for (const [p, init, exp] of [[P.session, desktopSt, lab.desktopIdentity], [P.inbox, inboxCheck, { count: 2 }], [P.session, desktopBg, { ...view, own: true }],
      [P.poll, desktopSharing(), { path: P.poll, body: {}, secret: computerSecret, background: "1", forged: null }]]) {
      await expectJson(mo(p, init), exp); eq(hdr(lab.calls.at(-1), "cookie"), desktopCookie + "; _port_auth=synthetic-port"); eq(hdr(lab.calls.at(-1), "x-omb-background"), "1")
    }
    eq((await lab.status()).visits, visits); eq(lab.power?.lastActivityAt ?? null, at)
    await expectJson(mo(P.inbox, desktopRead), { count: 2 }); eq(hdr(lab.calls.at(-1), "x-omb-background"), null); eq((await lab.status()).visits, visits + 1); ok(lab.power.lastActivityAt > 0)
    const visitSess = (c, o) => mo(P.session, { headers: { ...o.headers, cookie: c, "x-omb-cloud-signature": "untrusted" } })
    const br = await (await visitSess(lab.session, desktopBg)).json(); eq(br.owner, bindings.OWNER_EMAIL); eq(br.cloudHome, true); eq(br.own, undefined)
    eq(hdr(lab.calls.at(-1), "x-omb-background"), "1"); eq(hdr(lab.calls.at(-1), "x-omb-cloud-signature"), null)
    await noCalls(lab, async () => { await expectStatus(visitSess(`${desktopCookie}; ${lab.session}`, desktopBg), 403); await expectStatus(lab.mobile(P.session, { headers: { ...bg, cookie: `${desktopCookie}; ${lab.session}` } }), 403) })
    eq(await (await lab.mobile("/", { headers: { cookie: `${lab.owner.cookie}; ${lab.session}` }, redirect: "manual" })).text(), "app:/")
    const n0 = lab.calls.length, root = await mo("/", {
      headers: { cookie: desktopCookie + "; app=active; _port_auth=untrusted", accept: "text/html", "sec-fetch-mode": "navigate", "x-omb-cloud-signature": "untrusted" }, redirect: "manual",
    })
    eq(root.status, 200); eq(hdr(root, "set-cookie"), null); match(await root.text(), /Create computer link/)
    deq(cookiesOf(lab.calls.at(-1)), [desktopCookie, "app=active", "_port_auth=synthetic-port"]); eq(lab.calls.slice(n0).some(c => c.path === "/api/cloud/pairing"), false)
    await expectStatus(mo("/api/auth/logout", { method: "POST", headers: { cookie: desktopCookie, origin: bookmark } }), 200); await noCalls(lab, () => expectStatus(lab.mobile(P.session, desktopSt), 403))
  })
  for (const ended of ["live expiry", "registry expiry", "revoked"]) {
    await withLab(t, { lending: true, ownerProfile: true }, async lab => {
      lab.expired = true
      if (ended === "registry expiry") { lab.machine.archiveAfter = new Date(Date.now() + 4501000).toISOString(); await lab.restart(3601000) }
      if (ended === "revoked") await expectStatus(lab.mobile("/api/auth/sessions/" + desktopId, withOwner(lab, { method: "DELETE", headers: { cookie: desktopCookie, origin: bookmark } })), 200)
      const n = lab.calls.length; await expectUnconfirmed(lab.mobile(P.session, withOwner(lab, desktopBg)), true)
      if (ended === "live expiry") eq(hdr(lab.calls.at(-1), "x-omb-background"), "1"); else eq(lab.calls.length, n)
      await noCalls(lab, async () => {
        deq(await stockRefusalPoll(lab, `${lab.owner.cookie}; ${desktopCookie}`), [503, "unconfirmed"]); await expectUnconfirmed(lab.mobile(P.discovery, withOwner(lab, desktopBg)), true)
        deq(await stockRefusalPoll(lab, desktopCookie), [403, null]); await expectStatus(lab.mobile(P.session, desktopBg), 403)
      })
    })
  }
  for (const cause of ["registry expiry", "edge revoke", "eviction"]) {
    await withLab(t, { lending: true, ownerProfile: true }, async lab => {
      if (cause === "registry expiry") { lab.machine.archiveAfter = new Date(Date.now() + 4501000).toISOString(); await lab.restart(3601000) }
      else if (cause === "edge revoke") { lab.expired = true; await expectStatus(lab.mobile(P.session, withOwner(lab, desktopSt)), 401); lab.expired = false }
      else {
        const first = lab.desktopIdentity
        for (let i = 0; i < 32; i++) {
          await lab.open(); lab.desktopIdentity = { ...first, id: "fixture-device-" + i }
          lab.desktopCookie = desktopCookie.split("=")[0] + "=omb_sess_" + b64(Buffer.alloc(32, 20 + i)) + desktopSet.slice(desktopCookie.length)
          await expectStatus(lab.mobile("/api/auth/pair", desktopPost(windows)), 200)
        }
        lab.desktopIdentity = first
      }
      await noCalls(lab, async () => { await expectStatus(lab.mobile(P.session, desktopSt), 403); deq(await stockRefusalPoll(lab, `${lab.owner.cookie}; ${desktopCookie}`), [503, "unconfirmed"]) })
      const root = () => lab.mobile("/", withOwner(lab, { headers: { cookie: desktopCookie }, redirect: "manual" }))
      for (const bad of [{ owner: "other@example.invalid" }, { cloudGuest: true }, { team: { name: "Org" } }]) {
        lab.sessionOverride = { expiresAt: Date.now() + 7200000, ...bad }; eq(hdr(await expectStatus(root(), 503), "set-cookie"), null)
      }
      lab.sessionOverride = { expiresAt: Date.now() + 7200000 }; const okR = await expectStatus(root(), 303); eq(hdr(okR, "location"), "/"); ok(hdr(okR, "set-cookie").startsWith(lab.session + ";"))
      await expectStatus(lab.mobile("/", { headers: { cookie: `${lab.owner.cookie}; ${lab.session}` }, redirect: "manual" }), 200)
    })
  }
})

test("native desktop lending view, refusals, POST protocol, inbox badge, sleep/provider checks and drain", async t => {
  await withLab(t, { lending: true }, async lab => {
    const m = (p, o) => lab.mobile(p, o), { cloudHome: _c, ...unchanged } = lab.desktopIdentity
    for (const enc of [undefined, "gzip", "decoded"]) {
      lab.encoding = enc; const [sess, desc] = await Promise.all([m(P.session, desktopBg), m(P.discovery, desktopBg)])
      eq(sess.status, 200); eq(hdr(sess, "content-encoding"), null); eq(hdr(sess, "etag"), null); deq(await sess.json(), { ...unchanged, own: true })
      const raw = Buffer.from(await desc.arrayBuffer()); deq(JSON.parse(raw[0] === 0x1f ? gunzipSync(raw) : raw), lab.descriptor)
    }
    lab.encoding = undefined; await expectJson(m(P.discovery, desktopSt), lab.descriptor)
    for (const [p, h] of [[P.session, { cookie: desktopCookie }], [P.session, desktopSt.headers], [P.session, { ...bg, origin: undefined }], [P.session, { ...bg, "sec-fetch-site": "same-site" }],
      [P.session, { ...bg, "x-omb-background": "1, 1" }], [P.session + "?extra=1", bg], [P.session + "?", bg], ["/api/auth/%73ession", bg]]) {
      const r = await m(p, { headers: Object.fromEntries(Object.entries(h).filter(([, v]) => v !== undefined)) })
      if (p.includes("%")) { eq(hdr(r, "x-omb-background"), null); noMatch(await r.text(), /"own"/) } else deq(await r.json(), lab.desktopIdentity)
    }
    await expectStatus(m(P.session, { headers: { ...bg, "sec-fetch-site": "cross-site" } }), 403); await expectStatus(m(P.session, { headers: { ...bg, cookie: "" } }), 403); await expectStatus(lab.send(P.session, desktopBg), 403)
    await lab.pairPhone(); await expectJson(m(P.session, { headers: { ...phoneHeaders, "x-omb-background": "1" } }), { path: P.session, body: "" })
    for (const [site, visit] of [[bookmark, lab.owner], [origin, await lab.login()]]) {
      await expectStatus(visit("/", { redirect: "manual" }), 303)
      eq((await (await visit(P.session, { headers: { cookie: `${visit.cookie}; ${lab.session}`, origin: site, "x-omb-background": "1" } })).json()).cloudHome, true); eq(hdr(lab.calls.at(-1), "x-omb-background"), "1")
    }
    for (const ch of [{ kind: "loopback" }, { via: "bearer" }, { id: computerId }, { environmentId: computerId }, { scopes: ["client"] }, { expiresAt: Date.now() - 1 },
      { cloudGuest: true }, { hosted: true }, { team: { name: "Team" } }, { teamSignIn: "https://team.example.com" }, { speaker: "someone" }, { reactor: "someone" }, { owner: "owner@example.invalid" }]) {
      lab.sessionOverride = ch; await expectJson(m(P.session, desktopBg), { ...lab.desktopIdentity, ...ch }); await expectStatus(m(P.poll, desktopSharing()), 403)
    }
    lab.sessionOverride = undefined
    for (const d of [{ ...lab.descriptor, environmentId: computerId }, { ...lab.descriptor, version: "0.1.228" },
      ...[{ cloudTeam: true }, { cloudHome: false }, { botMove: undefined }, { sharedComputers: false }, { selfUpdate: "desktop-managed" }].map(c => ({ ...lab.descriptor, capabilities: { ...lab.descriptor.capabilities, ...c } }))]) {
      lab.liveDescriptor = d; await expectJson(m(P.session, desktopBg), lab.desktopIdentity); await expectStatus(m(P.poll, desktopSharing()), 403)
    }
    eq(lab.calls.some(c => c.path === P.poll), false); lab.liveDescriptor = undefined
    for (const p of [P.sharing + "/connect", P.poll, ...["lease", "result", "disconnect"].map(a => `${P.sharing}/${computerId}/${a}`)]) {
      const body = { id: computerId, environmentId }; await expectJson(m(p, desktopSharing(body, { "x-omb-lease": "forged" })), { path: p, body, secret: computerSecret, background: "1", forged: null })
    }
    await expectAll(["", "b".repeat(63), computerSecret + ", " + computerSecret, "A".repeat(64)], s => m(P.poll, desktopSharing({}, { "x-omb-computer-secret": s })))
    for (const [p, h] of [[P.poll, { "x-omb-background": "0" }], [P.poll + "?x=1", {}], [P.poll + "?", {}], [P.poll.replace("/poll", "/%70oll"), {}],
      [`${P.sharing}/${computerId}/forget`, {}], [P.sharing + "/wrong-id/poll", {}], [P.sharing + "/asks", {}], [`${P.sharing}/${computerId}/link`, {}]]) {
      eq((await (await m(p, desktopSharing({}, h))).json()).secret, null); eq(hdr(lab.calls.at(-1), "x-omb-background"), null)
    }
    for (const [headers, exp] of [[inboxCheck.headers, "1"], [{ cookie: desktopCookie, "x-omb-background": "1" }, "1"], [desktopRead.headers, null],
      [{ ...inboxCheck.headers, "x-omb-background": "1, 1" }, null], [{ ...inboxCheck.headers, "sec-fetch-site": "same-site" }, null]]) {
      await expectJson(m(P.inbox, { headers }), { count: 2 }); eq(hdr(lab.calls.at(-1), "x-omb-background"), exp); eq(hdr(lab.calls.at(-1), "origin"), null); eq(hdr(lab.calls.at(-1), "x-omb-computer-secret"), null)
    }
    await noCalls(lab, () => expectAll([{ cookie: desktopCookie + "x" }, { origin: "https://other.example.com" }, { "sec-fetch-site": "cross-site" }], extra => m(P.inbox, { headers: { ...inboxCheck.headers, ...extra } })))
    lab.onSession = async () => { lab.onSession = null; await expectStatus(lab.owner("/api/auth/sessions/" + desktopId, { method: "DELETE", headers: { origin: bookmark } }), 200) }
    await expectStatus(m(P.session, desktopBg), 403); await noCalls(lab, async () => { await expectStatus(m(P.poll, desktopSharing()), 403); await expectStatus(m(P.session, desktopBg), 403) })
  })
  for (const ownerProfile of [false, true]) {
    await withLab(t, { lending: true, ownerProfile }, async lab => {
      const req = (p, i) => lab.mobile(p, ownerProfile ? withOwner(lab, i) : i), noOrg = { headers: { cookie: desktopCookie, "sec-fetch-site": "same-origin" } }, v0 = (await lab.status()).visits
      for (const p of [P.session, P.discovery]) { await expectStatus(req(p, noOrg), 200, p); eq(hdr(lab.calls.at(-1), "x-omb-background"), "1") }
      eq((await lab.status()).visits, v0); await lab.sleep(); eq((await lab.status()).stopRequests, 1)
      for (const [p, i] of [[P.session, desktopBg], [P.session, desktopSt], [P.session, noOrg], [P.discovery, desktopBg],
        [P.discovery, desktopSt], [P.discovery, noOrg], [P.inbox, inboxCheck], [P.poll, desktopSharing()]]) await expectAsleep(req(p, i), p)
      eq((await lab.status()).resumeRequests, 0); await expectStatus(req("/api/bots", desktopRead), 503); eq((await lab.status()).resumeRequests, 1)
      lab.machine.state = "idle"; await expectStatus(req("/api/bots", desktopRead), 200); await expectStatus(req(P.poll, desktopSharing()), 200)
      await expectStatus(lab.admin("pause", {}), 200); await noCalls(lab, () => expectAsleep(req(P.poll, desktopSharing())))
    })
  }
  await withLab(t, { lending: true }, async lab => {
    lab.machine.state = "archived"; const n = lab.calls.length; await expectAsleep(lab.mobile(P.poll, desktopSharing()))
    deq(lab.calls.slice(n).map(c => `${c.method}:${c.path}`), ["GET:/api/v1/sandboxes/" + bindings.BOAT_MACHINE_ID])
    lab.machine.team = "another-team"; await expectJson(lab.mobile(P.poll, desktopSharing()), { error: "unconfirmed" }, 503)
    lab.machine.team = null; lab.machine.state = "idle"; lab.power = { idle: true, busy: [] }
    await hold(lab, "onArchive", () => lab.tick(), () => noCalls(lab, () => expectAsleep(lab.mobile(P.poll, desktopSharing())))); eq((await lab.status()).stopRequests, 1)
  })
  for (const fg of [false, true]) {
    await withLab(t, { lending: true, ownerProfile: true }, async lab => {
      const g = gate(), pGate = gate(); lab.onSharing = async p => { if (p === P.poll) { lab.onSharing = null; g.hit(); await g.wait() } }
      const check = () => lab.mobile(P.poll, withOwner(lab, desktopSharing())), poll = check()
      try {
        await g.started; lab.power = { idle: true, busy: [] }; lab.onPower = () => pGate.hit()
        const tick = lab.tick(); await pGate.started; await expectAsleep(check()); eq(lab.calls.some(c => c.path === "/api/cloud/power/sleep"), false)
        if (fg) await expectStatus(lab.mobile("/api/bots", withOwner(lab, desktopRead)), 200)
        g.release(); await expectStatus(poll, 200); await tick; eq((await lab.status()).stopRequests, fg ? 0 : 1)
      } finally { g.release() }
    })
  }
  const lab = await fixture(t, { lending: true })
  await hold(lab, "onPower", () => lab.tick(), async () => {
    for (const a of ["lease", "result", "result"]) {
      const p = `${P.sharing}/${computerId}/${a}`; await expectJson(lab.mobile(p, desktopSharing({ jobId: desktopId })), { path: p, body: { jobId: desktopId }, secret: computerSecret, background: "1", forged: null })
    }
  })
  eq((await lab.status()).stopRequests, 0)
  const wg = gate(); lab.onSharing = async () => { wg.hit(); await wg.wait() }; const poll = lab.mobile(P.poll, desktopSharing())
  try { await wg.started; await expectStatus(lab.owner("/api/auth/sessions/" + desktopId, { method: "DELETE", headers: { origin: bookmark } }), 200) } finally { wg.release() }
  await expectStatus(poll, 403); await noCalls(lab, () => expectStatus(lab.mobile(P.poll, desktopSharing()), 403))
})

// 8. Owner pages, Devices shell, Android QR, Phone pairing
test("owner pages stream code/cookie/files, validate capabilities, support desktop/phone open and drain on sleep/pause", { timeout: 20000 }, async t => {
  await withLab(t, { metrics: true, bookmarkOrigin: bookmark }, async lab => {
    const stock = lab.enableOwnerPage(origin), code = P.page + "?omb_page_code=" + openCode, opaque = { origin: "null", "sec-fetch-site": "cross-site" }, hdrC = { cookie: pageCookie }
    const get = (p, o, s) => lab.send(p, { redirect: "manual", ...o }, s)
    await expectStatus(get(code), 503); await expectStatus(get(P.asset, { headers: opaque }), 503); eq(lab.calls.length, 0); eq((await lab.status()).visits, 0)
    lab.machine.state = "ready"; const owner = await lab.login(); await expectStatus(owner("/app"), 200); await expectStatus(owner(P.page + "open", jsonPost({}, { origin })), 401)
    const grant = await (await owner(P.page + "open", jsonPost({}, { origin, cookie: `${owner.cookie}; ${lab.session}` }))).json(), v0 = (await lab.status()).visits, c0 = lab.calls.length
    const openB = () => get(grant.url.slice(origin.length), { headers: { "sec-fetch-site": "none", "sec-fetch-mode": "navigate", "sec-fetch-dest": "document" } })
    const att = await Promise.all([openB(), openB()]); deq(att.map(r => r.status).sort(), [303, 401]); const ex = att.find(r => r.status === 303)
    eq(hdr(ex, "location"), origin + P.page); eq(hdr(ex, "set-cookie"), `${pageCookie}; Path=${P.page}; HttpOnly; SameSite=Lax; Max-Age=86400; Secure`); eq(hdr(ex, "referrer-policy"), "no-referrer"); eq(stock.exchanges, 1)
    const view = await get(P.page, { headers: { cookie: `${pageCookie}; ${lab.session}` } })
    eq(view.status, 200); eq(hdr(view, "content-security-policy"), pageCsp(origin)); match(await view.text(), new RegExp('<base href="' + P.assetDir)); eq(hdr(view, "x-omb-page-origin"), null)
    const aH = { ...opaque, cookie: `${pageCookie}; ${owner.cookie}; ${lab.session}`, authorization: "Bearer synthetic-personal", "x-openmausbot-companion": "1", "x-omb-computer-secret": "private", "if-none-match": "ignored" }
    for (const method of ["GET", "HEAD"]) {
      const r = await get(P.asset, { method, headers: aH }); eq(r.status, 200); eq(hdr(r, "access-control-allow-origin"), "null"); eq(hdr(r, "access-control-allow-credentials"), null)
      eq(hdr(r, "set-cookie"), null); match(hdr(r, "cache-control"), /private, no-store/); eq(await r.text(), method === "GET" ? "h1{color:navy}" : "")
    }
    const noOrg = await get(P.asset, { headers: { "sec-fetch-mode": "no-cors", "sec-fetch-site": "cross-site" } }); eq(noOrg.status, 200); eq(hdr(noOrg, "access-control-allow-origin"), null); eq(await noOrg.text(), "h1{color:navy}")
    eq(hdr(await expectStatus(get(P.asset, { headers: { "sec-fetch-mode": "navigate", "sec-fetch-dest": "document", "sec-fetch-site": "cross-site" } }), 303), "location"), origin + P.page + "nested/example%20file.css?v=1")
    eq((await lab.status()).visits, v0); ok(lab.calls.slice(c0).every(c => c.path.startsWith("/api/published-pages/") || c.path.startsWith("/api/owner-page-files/")))
    await noCalls(lab, async () => {
      for (const [p, opts] of [[P.page, {}], [P.page + "open", { method: "POST", headers: { origin, cookie: pageCookie } }], [P.otherPage, { headers: { cookie: "omb_owner_page=bad" } }],
        [P.page, { headers: { cookie: `${pageCookie}; ${pageCookie}` } }], [code + "&omb_page_code=" + openCode, {}], [P.page + "?omb_page_code=short", {}],
        [code, { headers: opaque }], [code, { headers: { "sec-fetch-site": "cross-site", "sec-fetch-dest": "iframe" } }], [P.assetDir.replace(pageToken, "short") + "x.css", { headers: opaque }],
        [P.assetDir + "nested%2Fx.css", { headers: opaque }], [P.assetDir + "nested//x.css", { headers: opaque }], [P.asset + "&_token=blocked", { headers: opaque }],
        [P.asset + "&omb_page_code=" + openCode, { headers: opaque }], [P.asset, { method: "OPTIONS", headers: opaque }], [P.asset, { method: "POST", headers: opaque }],
        [P.asset, { headers: { origin: "https://another.example.com" } }], [`/api/page-files/${pageToken}/x.css`, { headers: opaque }], [P.session, { headers: { ...opaque, cookie: owner.cookie } }]]) {
        eq(hdr(await expectStatus(get(p, opts), 403, p), "access-control-allow-origin"), null)
      }
    })
    stock.code = true
    for (const r of [get(code, {}, bookmark), get(code, { method: "HEAD" }), owner(code, { method: "HEAD", redirect: "manual" })]) { await expectStatus(r, 403); eq(stock.code, true) }
    stock.codeExpired = true; await expectStatus(get(code), 401); eq(stock.exchanges, 1)
    Object.assign(stock, { codeExpired: false, oldRuntime: true, code: true }); eq(hdr(await expectStatus(get(code), 403), "set-cookie"), null); eq(stock.code, false)
    Object.assign(stock, { oldRuntime: false, code: true }); await expectStatus(get(P.otherPage + "?omb_page_code=" + openCode), 401); await expectStatus(get(code), 401)
    stock.cookie = true; await expectStatus(get(P.otherPage, { headers: hdrC }), 401)
    stock.csp = pageCsp(origin) + " allow-same-origin"; await expectStatus(get(P.page, { headers: hdrC }), 403); await expectStatus(get(P.asset, { headers: opaque }), 403); stock.csp = undefined
    for (const tgl of [{ cookieExpired: true, folderExpired: true }, { live: false }, { signedIn: false }]) {
      Object.assign(stock, { cookieExpired: false, folderExpired: false, live: true, signedIn: true }, tgl)
      await expectStatus(get(P.page, { headers: hdrC }), 401); await expectStatus(get(P.asset, { headers: opaque }), 404)
    }
    await lab.restart(); await expectStatus(get(P.page, { headers: hdrC }), 401); eq((await lab.status()).visits, v0)
    lab.machine.id = "bx_replaced"; await lab.restart(); await noCalls(lab, () => expectStatus(get(P.asset, { headers: opaque }), 503))
    lab.machine.id = bindings.BOAT_MACHINE_ID; await lab.restart()
    Object.assign(stock, { cookieExpired: false, folderExpired: false, live: true, signedIn: true, cookie: true }); await lab.sleep()
    const asleep = await lab.status(); eq(asleep.stopRequests, 1)
    await noCalls(lab, async () => { for (const [p, headers] of [[P.page, hdrC], [code, {}], [P.asset, { origin: "null" }]]) await expectStatus(get(p, { headers }), 503) }); deq(await lab.status(), asleep)
  })
  await withLab(t, { phone: true, ownerProfile: true }, async lab => {
    await lab.pairDesktop(); await lab.pairPhone(); const stock = lab.enableOwnerPage(bookmark)
    for (const [headers, cred] of [[{ cookie: desktopCookie, origin: bookmark }, "cookie"], [phoneHeaders, "authorization"]]) {
      const r = await lab.mobile(P.page + "open", jsonPost({}, headers)); eq(r.status, 200); ok(hdr(lab.calls.at(-1), cred).includes(headers[cred])); eq(hdr(lab.calls.at(-1), "x-omb-page-origin"), null)
      const link = (await r.json()).url, v = (await lab.status()).visits; eq(link, bookmark + P.page + "?omb_page_code=" + openCode)
      await expectStatus(lab.mobile(link.slice(bookmark.length), { redirect: "manual" }), 303); eq((await lab.status()).visits, v)
    }
    eq(stock.exchanges, 2)
  })
  await withLab(t, { metrics: true }, async lab => {
    const stock = lab.enableOwnerPage(origin); await lab.idle(); stock.folder = true; let content
    stock.fileBody = () => new ReadableStream({ start(c) { content = c; c.enqueue(new TextEncoder().encode("first")) } })
    const rd = (await lab.send(P.asset, { headers: { origin: "null" } })).body.getReader(); eq(new TextDecoder().decode((await rd.read()).value), "first")
    const pg = gate(); lab.onPower = async () => { lab.onPower = null; pg.hit(); await pg.wait() }; const sleep = lab.tick()
    try {
      await pg.started; await noCalls(lab, () => expectStatus(lab.send(P.asset, { headers: { origin: "null" } }), 503))
      pg.release(); await new Promise(r => setTimeout(r, 100)); eq(lab.calls.some(c => c.path === "/api/cloud/power/sleep"), false)
      content.enqueue(new TextEncoder().encode("last")); content.close(); eq(new TextDecoder().decode((await rd.read()).value), "last"); eq((await rd.read()).done, true)
    } finally { pg.release() }
    await sleep; eq((await lab.status()).stopRequests, 1)
  })
  await withLab(t, {}, async lab => {
    const stock = lab.enableOwnerPage(origin); await lab.idle(); stock.folder = true; stock.fileBody = () => new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode("first")) } })
    const rd = (await lab.send(P.asset, { headers: { origin: "null" } })).body.getReader(); eq(new TextDecoder().decode((await rd.read()).value), "first")
    await expectStatus(lab.admin("pause", {}), 409); await assert.rejects(rd.read()); await expectStatus(lab.admin("pause", {}), 200)
  })
  const lab = await fixture(t, { metrics: true }), stock = lab.enableOwnerPage(origin); lab.machine.state = "ready"
  const owner = await lab.login(); await expectStatus(owner("/app"), 200)
  const code = P.page + "?omb_page_code=" + openCode, dg = gate(); stock.code = true; stock.beforeReply = async () => { dg.hit(); await dg.wait() }
  const opening = lab.send(code, { redirect: "manual" })
  try { await dg.started; await expectStatus(lab.admin("pause", {}), 409); await expectStatus(lab.send(code, { redirect: "manual" }), 503) } finally { dg.release() }
  eq(hdr(await expectStatus(opening, 503), "set-cookie"), null); eq(stock.exchanges, 1); eq(stock.code, false); await expectStatus(lab.admin("pause", {}), 200); eq((await lab.status()).visits, 1)
})

test("Devices shell injection, shared bookmark QR and Android QR authorization/validation/single-use", async t => {
  const lab = await fixture(t, { phone: true }), primary = await lab.login()
  await noCalls(lab, async () => {
    for (const opts of [{}, androidForm, { headers: phoneHeaders }]) { await expectStatus(lab.mobile(P.android, opts), 403); await expectStatus(primary(P.android, opts), 403) }
    const prompt = await lab.owner(P.android); eq(prompt.status, 200); const pHtml = await prompt.text()
    match(pHtml, /Create Android QR/); noMatch(pHtml, /<svg|omb_pair_|<script/); eq(hdr(prompt, "referrer-policy"), "same-origin")
    ok(hdr(prompt, "content-security-policy").includes("style-src 'sha256-" + sha(pHtml.match(/<style>([^<]+)<\/style>/)[1]).toString("base64") + "'"))
    await expectAll([{ ...androidForm, body: "create=0" }, { ...androidForm, body: "x".repeat(33) }, { ...androidForm, headers: { ...androidForm.headers, origin } },
      jsonPost({}, { origin: bookmark }), { ...androidForm, headers: { "content-type": "application/x-www-form-urlencoded" } },
      { ...androidForm, headers: { ...androidForm.headers, "sec-fetch-site": "cross-site" } }], opts => lab.owner(P.android, opts))
    await expectStatus(lab.owner(P.android + "?create=1", androidForm), 403)
  })
  lab.refuseOffer = true; const ref = await lab.owner(P.android, androidForm); eq(ref.status, 403); noMatch(await ref.text(), /private denial|svg|omb_pair_/)
  await expectStatus(lab.mobile("/api/pair", jsonPost(byQr)), 401); lab.refuseOffer = false
  const expectedUri = `openmausbot://pair?address=${encodeURIComponent(bookmark)}&token=${invitation.credential}`
  for (const inv of [expectedUri.replace("bookmark", "other"), expectedUri + "x", expectedUri + "&name=X&hosts=other", expectedUri + "#x"]) {
    lab.inviteUrl = inv; const r = await lab.owner(P.android, androidForm); eq(r.status, 503); noMatch(await r.text(), /svg|omb_pair_/)
  }
  lab.inviteUrl = undefined; const offer = async () => (await lab.owner("/api/auth/pairing", jsonPost({ scopes: ["admin", "client"] }, { origin: bookmark }))).json()
  const body = await offer(); eq(body.url, bookmark + "/pair#code=" + invitation.code); match(body.bookmarkQr.path, /^[0-9 Mhvz-]+$/)
  const reply = await lab.owner(P.android, androidForm); eq(reply.status, 200); deq(lab.inviteRequest, { scopes: ["admin", "client"], ttlMs: 120000, label: "Android" })
  match(hdr(reply, "cache-control"), /no-store/); match(hdr(reply, "content-security-policy"), /frame-ancestors 'none'/)
  const qrHtml = await reply.text(); ok(qrHtml.includes(`d="${body.bookmarkQr.path}"`) && qrHtml.includes(invitation.code))
  match(qrHtml, /<svg .*<path d="M4 4h1v1h-1z/); noMatch(qrHtml, /omb_pair_|omb_sess_|<script|<img|openmausbot:\/\//)
  await expectStatus(lab.mobile("/api/pair", jsonPost(byQr)), 200); await expectStatus(lab.mobile("/api/auth/pair", jsonPost(byCode)), 401)
  lab.inviteUrl = "openmausbot://pair?address=https%3A%2F%2Fother.example.com&token=" + invitation.credential; eq((await offer()).bookmarkQr, undefined)

  const stock = lab.phone, html = "<!doctype html><html><head><title>Home</title></head><body>" + "home ".repeat(512) + "</body></html>"; let mode = "gzip", validators
  lab.phone = (req, url, b) => {
    if (url.pathname !== "/" && url.pathname !== "/other") return stock(req, url, b)
    validators = ["if-none-match", "if-modified-since"].map(k => req.headers.has(k)); const bytes = mode === "gzip" ? gzipSync(html) : Buffer.from(html)
    return new Response(bytes, { encodeBody: "manual", headers: { "content-type": "text/html; charset=utf-8", "content-length": String(bytes.length),
      "content-security-policy": "frame-ancestors 'none'", "x-frame-options": "DENY", etag: 'W/"stock"', vary: "Accept-Encoding", ...(mode === "plain" ? {} : { "content-encoding": "gzip" }) } })
  }
  for (const [site, p, enc] of [[origin, "/", "gzip"], [bookmark, "/other", "gzip"], [bookmark, "/", "gzip"], [bookmark, "/", "decoded"], [bookmark, "/", "plain"]]) {
    mode = enc; const v = await lab.login(site)
    const r = await lab.send(p, { headers: { cookie: `${v.cookie}; ${lab.session}`, "accept-encoding": "gzip", "if-none-match": 'W/"stock"', "if-modified-since": "Fri, 01 Jan 2021 12:00:00 GMT" }, redirect: "manual" }, site)
    eq(r.status, 200); eq(hdr(r, "content-security-policy"), "frame-ancestors 'none'"); eq(hdr(r, "x-frame-options"), "DENY")
    const raw = Buffer.from(await r.arrayBuffer()), dec = (raw[0] === 31 && raw[1] === 139 ? gunzipSync(raw) : raw).toString()
    if (site === bookmark && p === "/") { deq(validators, [false, false]); eq(dec.split("Create computer link").length, 2, enc); ok(dec.includes("<title>Home</title>")); eq(hdr(r, "etag"), null); eq(hdr(r, "content-encoding"), null) }
    else { deq(validators, [true, true]); eq(dec, html); eq(hdr(r, "etag"), 'W/"stock"') }
  }
})

test("phone discovery, QR/code pairing, separators, URLs, User-Agent, cancellation, sleeping confirm, wake and logout", async t => {
  await withLab(t, { phone: true }, async lab => {
    const m = (p, o) => lab.mobile(p, o); lab.machine.state = "archived"; await expectJson(m("/api/health"), { app: "openmausbot" })
    for (const [p, opts, site] of [[P.discovery, {}, bookmark], ["/api/pair", jsonPost(byQr), bookmark], ["/api/auth/pair", jsonPost(byCode), bookmark],
      ["/api/bots", { headers: phoneHeaders }, bookmark], ["/api/events?ticket=" + streamTicket, {}, bookmark], ["/api/pair", jsonPost(byQr), origin]]) {
      await expectStatus(lab.send(p, opts, site), p.includes("pair") && site === bookmark ? 401 : 403)
    }
    eq(lab.calls.length, 0); lab.machine.state = "idle"; await lab.open()
    const identity = await (await m(P.discovery)).json()
    deq(identity, { environmentId: "fixture", label: new URL(bookmark).host, version: "1.2.3", capabilities: { remoteSessions: true, jobs: true, cloudHome: true, selfUpdate: "operator" } })
    await noCalls(lab, async () => {
      await expectAll([{ origin: bookmark }, { cookie: "some=value" }, phoneHeaders, { "sec-fetch-site": "cross-site" }], h => m("/api/pair", jsonPost(byQr, h)))
      await expectAll([{ ...byCode, browser: true }, { ...byCode, cookie: true }, { code: "7KQ2-M9XD-H4TA" }, {}], inp => m("/api/auth/pair", jsonPost(inp)), 401)
      await expectStatus(m("/api/pair?x", jsonPost(byQr)), 403); await expectStatus(m("/api/pair", jsonPost({ ...byQr, deviceName: "x".repeat(9000) })), 403)
    })
    for (let n = 0; n < 2; n++) { const r = await m("/api/pair", jsonPost(byQr)); eq(r.status, 200); eq(hdr(r, "set-cookie"), null); eq((await r.json()).token, phoneToken) }
    await noCalls(lab, async () => {
      await expectStatus(m(P.discovery), 200); await expectStatus(m("/api/auth/pair", jsonPost(byCode)), 401); await expectStatus(m("/api/pair", jsonPost({ ...byQr, pairRequestId: "new-attempt" })), 401)
      await expectStatus(m("/", { headers: phoneHeaders }), 401); await expectAll(["/_omb/status", "/api/cloud/power", "/api/auth/pair", "/api/bots?_token=fixture", "/api/auth/pairing"], p => m(p, { headers: phoneHeaders }))
      await expectStatus(lab.send("/api/bots", { headers: phoneHeaders }), 403)
    })
    await lab.restart(); const app = await m("/api/bots", { headers: { ...phoneHeaders, "x-openmausbot-companion": "1" } }); eq((await app.json()).path, "/api/bots"); eq(hdr(app, "set-cookie"), null)
    eq((await (await m("/api/auth/stream-ticket", jsonPost({}, phoneHeaders))).json()).ticket, streamTicket)
    const stream = "/api/events?ticket=" + streamTicket; await expectStatus(m(stream + "&ticket=other"), 403); eq(await (await m(stream)).text(), "data: live\n\n"); await expectStatus(m(stream), 403)
    await expectStatus(lab.owner("/api/auth/sessions/phone", { method: "DELETE", headers: { origin: bookmark } }), 200)
    await noCalls(lab, async () => { await expectStatus(m(P.discovery), 403); await expectStatus(m("/api/bots", { headers: phoneHeaders }), 403); await expectStatus(m("/api/pair", jsonPost(byQr)), 401) })
    await lab.pairPhone(byCode, "/api/auth/pair"); lab.machine.state = "archived"; await lab.restart(601000)
    await noCalls(lab, async () => { await expectJson(m(P.discovery), identity); await lab.restart(3601000); await expectStatus(m(P.discovery), 403) })
  })
  const lab = await fixture(t, { phone: true }), m = (p, o) => lab.mobile(p, o); await lab.open()
  lab.pairStatus = 401; await expectStatus(m("/api/auth/pair", jsonPost(byCode)), 401); await expectStatus(m("/api/bots", { headers: phoneHeaders }), 403); lab.pairStatus = null
  lab.onPair = () => expectStatus(lab.owner("/api/auth/pairing/test-offer", { method: "DELETE", headers: { origin: bookmark } }), 200)
  await expectStatus(m("/api/pair", jsonPost(byQr)), 401); await expectStatus(m("/api/bots", { headers: phoneHeaders }), 403); lab.onPair = null
  await lab.open(); lab.expectedPair = { ...byCode, code: " 7kQ2\tm9Xd\u00a0H4tP " }; const agent = "OpenMausBot Android/1.0"
  eq((await (await m("/api/auth/pair", jsonPost(lab.expectedPair, { "user-agent": agent }))).json()).session.id, "phone"); eq(lab.pairAgent, agent)
  deq(JSON.parse((await (await m("/api/bots", jsonPost({ example: true }, phoneHeaders))).json()).body), { example: true })
  lab.expired = true; await expectStatus(m(P.session, { headers: phoneHeaders }), 401); await expectStatus(m("/api/bots", { headers: phoneHeaders }), 403); lab.expired = false
  for (const credential of [bookmark + "/pair#code=" + invitation.code, `openmausbot://pair?address=${encodeURIComponent(bookmark)}&token=${invitation.credential}`]) await lab.pairPhone({ ...byQr, credential })
  lab.expectedPair = undefined; await lab.open(); await lab.restart(601000); await noCalls(lab, () => expectStatus(m("/api/auth/pair", jsonPost(byCode)), 401))
  lab.machine.archiveAfter = new Date(Date.now() + 2_000_000).toISOString(); await lab.pairPhone(); await lab.restart()
  Object.assign(lab.machine, { state: "stopped", stop: { status: "completed" }, archiveAfter: null, access: "owner" })
  const read = () => m("/api/bots", { headers: phoneHeaders })
  await noCalls(lab, () => m("/api/bots", { headers: { authorization: "Bearer omb_sess_" + "A".repeat(43) } }))
  await Promise.all([read(), read()]); eq(lab.count("/resume"), 1)
  Object.assign(lab.machine, { state: "idle", archiveAfter: new Date(Date.now() + 900000).toISOString() })
  await expectStatus(read(), 200); await expectStatus(m("/api/auth/logout", jsonPost({}, phoneHeaders)), 200); await noCalls(lab, () => expectStatus(read(), 403))
})

// 9. Bot-link
test("bot-link owner/desktop pairing, digest persistence, rejections, quiet discovery and server invites", async t => {
  await withLab(t, { link: true }, async lab => {
    const sync = (tok, o, s) => lab.send(P.linkSync, linkSync(tok, o), s), before = await lab.status(), paired = await lab.pair(); deq(paired.place, linkPlace)
    const pCall = lab.linkCalls()[0]; eq(hdr(pCall, "cookie"), lab.session + "; _port_auth=synthetic-port"); eq(hdr(pCall, "origin"), boat); eq(hdr(pCall, "x-omb-background"), "1")
    const reg = await lab.registry(); eq(reg.grants.length, 1); eq(reg.grants[0].site, origin); eq(reg.grants[0].peer, linkPeer.id)
    ok(!JSON.stringify(reg).includes(paired.token) && !JSON.stringify(reg).includes(lab.session)); eq((await lab.status()).visits, before.visits); await lab.restart()
    const ex = await expectJson(sync(paired.token, { headers: { "x-omb-runtime": "forged", "x-openmausbot-companion": "forged" } }), { session: "one", frames: [] })
    eq(hdr(ex, "x-omb-bot-link"), "3"); const sent = lab.linkCalls().at(-1).headers
    eq(sent.get("authorization"), "Bearer " + paired.token); eq(sent.get("cookie"), "_port_auth=synthetic-port")
    eq(sent.get("x-omb-bot-link"), "3"); eq(sent.get("x-omb-background"), "1"); eq(sent.get("x-openmausbot-companion"), null); eq(sent.get("x-omb-runtime"), bindings.RUNTIME_TOKEN)

    const leaked = "omb_sess_" + b64(randomBytes(32)), leakedInv = "omb_sess_" + b64(randomBytes(32))
    for (const [st, ans, exp] of [[403, { error: "owner refused", token: leaked }, 403], [200, { token: "invalid", place: linkPlace }, 502], [200, { invite: leakedInv, place: linkPlace, expiresInMs: 600000 }, 502]]) {
      lab.onLink = () => J(ans, { status: st }); await expectStatus(lab.owner(P.linkPair, jsonPost(linkBody, { cookie: `${lab.owner.cookie}; ${lab.session}`, origin })), exp)
    }
    lab.onLink = null; eq((await lab.registry()).grants.length, 1); await expectStatus(sync(leaked), 403); await expectStatus(lab.send(P.linkPair, jsonPost(serverBody, linkAuth(leakedInv))), 403)

    const auth = linkAuth(paired.token), wrong = "omb_sess_" + b64(randomBytes(32))
    await noCalls(lab, () => expectAll([
      [P.linkSync, linkSync(wrong)], [P.linkSync, linkSync(paired.token, { site: bookmark }), bookmark], [P.linkSync, linkSync(paired.token, { headers: { origin: bookmark } })],
      [P.linkSync, linkSync(paired.token, { headers: { cookie: `${lab.owner.cookie}; ${lab.session}` } })], [P.linkSync, linkSync(paired.token, { headers: { "x-omb-background": "1, 1" } })],
      [P.linkSync, linkSync(paired.token, { headers: { "content-encoding": "gzip" } })], [P.linkSync + "?x=1", linkSync(paired.token)], [P.linkSync + "?", linkSync(paired.token)],
      [P.linkSync.replace("/sync", "/%73ync"), linkSync(paired.token)], [P.linkSync + "/", linkSync(paired.token)], ["/api/bot-link/Sync", linkSync(paired.token)],
      [P.linkSync, { headers: auth }], [P.linkFile, { method: "HEAD", headers: auth }], [P.linkPair, jsonPost(linkBody, auth)], [P.linkPair, { method: "DELETE", headers: auth }],
      ["/api/bot-link/commands", { headers: auth }], [P.session, { headers: { ...auth, cookie: `${lab.owner.cookie}; ${lab.session}` } }],
      ["/api/inbox", { headers: { ...auth, origin: bookmark } }, bookmark], ["/api/bot-link/commands", { headers: linkAuth(phoneToken, bookmark) }, bookmark],
    ], ([p, opts, site]) => lab.send(p, opts, site)))
    const fg = linkSync(paired.token); delete fg.headers["x-omb-background"]; await expectStatus(lab.send(P.linkSync, fg), 200); eq(hdr(lab.linkCalls().at(-1), "x-omb-background"), "1")
    await expectStatus(lab.owner("/api/bots", { headers: linkLevel }), 200); eq(lab.calls.at(-1).headers.has("x-omb-bot-link"), false)

    const vInv = (await lab.status()).visits
    await expectJson(lab.send(P.discovery, { headers: linkBg }), { environmentId: linkPlace.id, capabilities: { botLink: 3, botLinkInvite: 1 } })
    lab.linkCapabilities = { cloudTeam: true }; await expectStatus(lab.send(P.discovery, { headers: linkBg }), 404); lab.linkCapabilities = undefined
    const { invite, expiresInMs } = await lab.pair({ ...serverBody, invite: true }), invN = lab.linkCalls().length; eq(expiresInMs, 600000)
    await expectStatus(sync(invite), 403); await expectStatus(lab.send(P.linkFile, { headers: linkAuth(invite) }), 403)
    await expectStatus(lab.send(P.linkPair, jsonPost({ ...serverBody, computer: linkPeer }, linkAuth(invite))), 403); eq(lab.linkCalls().length, invN)
    await expectStatus(lab.send(P.linkPair, jsonPost(serverBody, linkAuth(invite))), 403)
    const next = await lab.pair({ ...serverBody, invite: true }), admit = () => lab.send(P.linkPair, jsonPost(serverBody, { ...linkAuth(next.invite), ...linkLevel }))
    const replies = await Promise.all([admit(), admit()]); deq(replies.map(r => r.status).sort(), [200, 403])
    const { token: srvTok } = await replies.find(r => r.ok).json(), last = lab.linkCalls().at(-1)
    eq(hdr(last, "x-omb-bot-link"), "3"); eq(hdr(last, "x-omb-background"), "1"); eq(hdr(last, "cookie"), "_port_auth=synthetic-port")
    await expectStatus(sync(srvTok), 200); eq((await lab.status()).visits, vInv)
  })
  const desk = await fixture(t, { phone: true, ownerProfile: true }); await desk.pairDesktop(); desk.enableBotLink(); const dv = (await desk.status()).visits
  const { token: dt } = await (await desk.mobile(P.linkPair, jsonPost({ computer: linkPeer, name: "Home" }, { cookie: desktopCookie, origin: bookmark, ...linkBg }))).json()
  await expectStatus(desk.send(P.linkSync, linkSync(dt)), 403); await expectStatus(desk.mobile(P.linkSync, linkSync(dt, { site: bookmark })), 200); eq((await desk.status()).visits, dv)
})

test("bot-link revocation, delayed fences, eviction, expiry, machine binding, serialization and sync yield", { timeout: 20000 }, async t => {
  await withLab(t, { link: true }, async lab => {
    const sync = (tok, o) => lab.send(P.linkSync, linkSync(tok, o)), { token: replaced } = await lab.pair(), { token: unlinked } = await lab.pair()
    await expectStatus(sync(replaced), 403); const otherB = { ...linkBody, computer: { ...linkPeer, id: "other-peer" } }, { token: other } = await lab.pair(otherB)
    const delH = { cookie: `${lab.owner.cookie}; ${lab.session}`, origin, ...linkBg }
    await expectStatus(lab.owner(P.linkPair + "?" + new URLSearchParams({ computer: "x".repeat(201) }), { method: "DELETE", headers: delH }), 200)
    await expectStatus(sync(unlinked), 200); await expectStatus(sync(other), 200); await expectStatus(lab.unlink(), 200); await expectStatus(sync(unlinked), 403); await expectStatus(sync(other), 200)
    const { token: another } = await lab.pair(); await expectStatus(lab.owner(P.linkPair, { method: "DELETE", headers: delH }), 200)
    eq((await lab.registry()).grants.length, 0); await expectStatus(sync(another), 403); await expectStatus(sync(other), 403)
    const { token: byeP } = await lab.pair(otherB); await expectStatus(sync(byeP, { payload: { ack: 0, frames: [{ t: "bye" }], wait: 0 } }), 200); await expectStatus(sync(byeP), 403)
    for (const st of [401, 403]) {
      const { token } = await lab.pair(); lab.onLink = c => c.path === P.linkSync ? J({ error: "ended" }, { status: st }) : undefined
      await expectStatus(sync(token), st); await noCalls(lab, () => expectStatus(sync(token), 403))
    }
    lab.onLink = null; const { token: active } = await lab.pair(), g1 = gate(); lab.onLink = async c => { if (c.path === P.linkSync) { g1.hit(); await g1.wait() } }
    const ex = sync(active); try { await g1.started; await expectStatus(lab.unlink(), 200); await expectStatus(ex, 403) } finally { g1.release() }
    const g2 = gate(); lab.onLink = async c => { if (c.path === P.linkPair && c.method === "POST") { g2.hit(); await g2.wait() } }
    const pend = lab.owner(P.linkPair, jsonPost(linkBody, delH))
    try { await g2.started; await expectStatus(lab.owner("/api/auth/logout", { method: "POST", headers: { cookie: `${lab.owner.cookie}; ${lab.session}`, origin } }), 200) } finally { g2.release() }
    await expectStatus(pend, 502); eq((await lab.registry()).grants.length, 0); lab.onLink = null
    const first = (await lab.pair()).token; let newest; for (let n = 0; n < 32; n++) newest = (await lab.pair({ ...linkBody, computer: { ...linkPeer, id: "peer-" + n } })).token
    eq((await lab.registry()).grants.length, 32); await noCalls(lab, () => expectStatus(sync(first), 403)); await expectStatus(sync(newest), 200)
    const { invite } = await lab.pair({ ...serverBody, invite: true }); await lab.restart(600001); await noCalls(lab, () => expectStatus(lab.send(P.linkPair, jsonPost(serverBody, linkAuth(invite))), 403))
    const prevId = lab.machine.id; lab.machine.id = "bx_00000000"; await lab.restart(); await noCalls(lab, () => expectStatus(sync(newest), 403))
    lab.machine.id = prevId; await lab.restart(); await noCalls(lab, () => expectStatus(sync(newest), 403))
    const { token: expL } = await lab.pair(); await lab.restart(30 * 86400000 + 1); await noCalls(lab, () => expectStatus(sync(expL), 403))
  })
  await withLab(t, { link: true }, async lab => {
    const alias = await lab.login(bookmark), gSer = gate(); lab.onLink = async c => { if (c.path === P.linkPair) { gSer.hit(); await gSer.wait() } }
    const firstP = lab.pair(), pairAlias = () => alias(P.linkPair, jsonPost(linkBody, { cookie: `${alias.cookie}; ${lab.session}`, origin: bookmark, ...linkBg }))
    try { await gSer.started; await expectStatus(pairAlias(), 409); eq(lab.linkCalls().length, 1) } finally { gSer.release() }
    const { token: oldT } = await firstP; lab.onLink = null; const { token: aliasT } = await (await pairAlias()).json()
    await expectStatus(lab.send(P.linkSync, linkSync(oldT)), 403); await expectStatus(lab.send(P.linkSync, linkSync(aliasT, { site: bookmark }), bookmark), 200)
    const { token } = await lab.pair(), exchange = () => lab.send(P.linkSync, linkSync(token))
    lab.onLink = () => J({ error: "asleep" }, { status: 503, headers: { "x-omb-cloud-power": "asleep" } }); await expectAsleep(exchange())
    lab.onLink = () => new Response(null, { status: 307, headers: { location: origin + P.session } }); eq(hdr(await expectStatus(exchange(), 502), "location"), null)
    lab.onLink = null; await expectStatus(exchange(), 200)
    const gAb = gate(); lab.onLink = async c => { if (c.path === P.linkSync) { gAb.hit(); await gAb.wait() } }
    const aborted = lab.controller("https://test-abort.invalid/bot-link", jsonPost({ ack: 0, frames: [], wait: 25000 }, { "x-test-link-auth": linkAuth(token).authorization }))
    try { await gAb.started; await expectStatus(lab.signalPoll({ method: "DELETE" }), 204); eq((await aborted).status, 503) } finally { gAb.release() }
    lab.onLink = null; await expectStatus(exchange(), 200); const before = await lab.status()
    for (const [state, power] of [["archived", {}], ["starting", {}], ["idle", { sleeping: true }]]) { lab.machine.state = state; lab.power = power; await expectStatus(exchange(), 503) }
    lab.machine.state = "idle"; lab.power = {}; const gSl = gate(); lab.onLink = async c => { if (c.path === P.linkSync) { gSl.hit(); await gSl.wait() } }; const held = exchange()
    try {
      await gSl.started; let neg = 0; lab.onSleep = () => ++neg === 1 ? new Response(null, { status: 409 }) : null
      await lab.sleep(); eq(neg, 2); eq((await lab.status()).stopRequests, 1); eq(hdr(await held, "x-omb-cloud-power"), "asleep")
    } finally { gSl.release() }
    await noCalls(lab, async () => { eq(hdr(await exchange(), "x-omb-cloud-power"), "asleep"); await expectStatus(lab.admin("pause", {}), 200); eq(hdr(await exchange(), "x-omb-cloud-power"), "asleep") })
    eq((await lab.status()).visits, before.visits); eq((await lab.status()).resumeRequests, before.resumeRequests)
  })
  const pLab = await fixture(t, { link: true }), { token: pt } = await pLab.pair(), gp = gate(); pLab.onLink = async c => { if (c.path === P.linkSync) { gp.hit(); await gp.wait() } }
  const heldP = pLab.send(P.linkSync, linkSync(pt))
  try {
    await gp.started; await expectStatus(pLab.admin("pause", {}), 200); eq(hdr(await heldP, "x-omb-cloud-power"), "asleep")
    eq(hdr(await pLab.send(P.linkSync, linkSync(pt)), "x-omb-cloud-power"), "asleep"); eq(pLab.linkCalls().filter(c => c.path === P.linkSync).length, 1)
  } finally { gp.release() }
})

test("bot-link streams files within 100 MiB limit and drains active transfers before sleep and pause", { timeout: 45000 }, async t => {
  await withLab(t, { link: true }, async lab => {
    const { token } = await lab.pair(), visits = (await lab.status()).visits, read = (s = "") => lab.send(P.linkFile + s, { headers: linkAuth(token) }), write = b => lab.send(P.linkFile, linkUpload(token, b))
    let received = 0, interrupted = false
    lab.onLinkFile = async (req, url) => {
      eq(hdr(req, "cookie"), "_port_auth=synthetic-port"); eq(hdr(req, "authorization"), "Bearer " + token); eq(hdr(req, "x-omb-background"), "1"); eq(url.searchParams.get("name"), "hello there.txt")
      if (req.method === "PUT") { received = 0; try { for await (const c of req.body) received += c.length } catch { interrupted = true; return new Response(null, { status: 400 }) }; return J({ ok: true }) }
      if (url.searchParams.has("probe")) return J({ have: true })
      if (url.searchParams.has("too-big")) return new Response("large", { headers: { "content-length": String(fileLimit + 1), "content-type": "application/octet-stream" } })
      if (url.searchParams.has("medium")) return new Response(fileChunks(2 * 1024 * 1024), { headers: { "content-type": "application/octet-stream" } })
      if (url.searchParams.has("stream")) return new Response(fileChunks(fileLimit + 1), { headers: { "content-type": "application/octet-stream" } })
      return new Response(new Uint8Array([0, 1, 2, 255]), { headers: { "content-type": "application/octet-stream", "set-cookie": "must-not-leak=1" } })
    }
    await expectJson(read("&probe=1&bytes=4"), { have: true })
    const file = await read(); eq(hdr(file, "set-cookie"), null); deq(new Uint8Array(await file.arrayBuffer()), new Uint8Array([0, 1, 2, 255]))
    const med = new Uint8Array(await (await read("&medium=1")).arrayBuffer()); eq(med.length, 2 * 1024 * 1024); eq(med[0], 41); eq(med.at(-1), 41)
    await expectStatus(read("&too-big=1"), 413)
    const large = await read("&stream=1"); let readCount = 0; await assert.rejects(async () => { for await (const c of large.body) readCount += c.length }); ok(readCount <= fileLimit)
    await expectJson(write(fileChunks(fileLimit)), { ok: true }); eq(received, fileLimit)
    await expectStatus(write(fileChunks(fileLimit + 1)), 413); ok(received <= fileLimit && (interrupted || received < fileLimit))
    const n = lab.linkCalls().length; await expectStatus(lab.controller("https://test-link.invalid/oversized", { headers: { "x-test-link-auth": linkAuth(token).authorization } }), 413)
    eq(lab.linkCalls().length, n); eq((await lab.status()).visits, visits)
  })
  for (const mode of ["sleep", "pause"]) {
    await withLab(t, { link: true }, async d => {
      const { token } = await d.pair(); let finish; const g = gate()
      d.onLinkFile = () => new Response(new ReadableStream({ start(c) { c.enqueue(new Uint8Array([1])); finish = () => c.close(); g.hit() } }))
      const rd = () => d.send(P.linkFile, { headers: linkAuth(token) }), f = rd(); let tick
      try {
        await g.started
        if (mode === "pause") await expectStatus(d.admin("pause", {}), 409)
        else { const ch = new Promise(r => { d.onPower = r }); d.power = { idle: true, busy: [] }; tick = d.tick(); await ch; eq(d.calls.some(c => c.path === "/api/cloud/power/sleep"), false) }
        const n = d.linkCalls().length; await expectStatus(rd(), 503); await expectStatus(d.send(P.linkSync, linkSync(token)), 503); eq(d.linkCalls().length, n)
      } finally { finish() }
      deq(new Uint8Array(await (await f).arrayBuffer()), new Uint8Array([1]))
      if (mode === "pause") await expectStatus(d.admin("pause", {}), 200); else { await tick; eq((await d.status()).stopRequests, 1) }
    })
  }
})

// 10. Owner dashboard, readiness, power settings, stay-awake, ledger, poller
test("owner login paths, wake page, poller VM, dashboard/readiness/settings auth, R2 cap, sleeping view and grants", async t => {
  await withLab(t, { bookmarkOrigin: bookmark }, async lab => {
    const submit = (vals, q = "") => lab.send("/_omb/login" + q, {
      method: "POST", redirect: "manual", headers: { origin, "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams([["key", key], ...vals.map(v => ["next", v])]).toString(),
    })
    for (const next of ["", "https://other.invalid/", "//other.invalid", "/\\other.invalid", "/%2fother.invalid", "/%5cevil", "/a/..//other.invalid", "/_OMB/login?x", "/%5fomb/login",
      "/a/../_omb/login", "/_omb/login/retry", "/a\r\nX-Test: x", "/a%0Ab", "/a%00b", "/a?key=" + key, "/?omb_page_code=" + key, "/?_token=" + key, `/api/owner-page-files/${key}/file`]) {
      ok((await ownerDocument(await lab.send("/_omb/login?" + new URLSearchParams({ next })), 401)).includes('name="next" value="/"')); eq(hdr(await submit([next]), "location"), "/")
    }
    eq(hdr(await submit(["/one", "/two"]), "location"), "/"); eq(hdr(await submit([], "?next=/_omb/manage"), "location"), P.manage)
    const path = "/inbox/thread%20one?q=a%2Bb&sort=old&sort=new", esc = path.replaceAll("&", "&amp;")
    for (const e of [path, "/_omb/login?" + new URLSearchParams({ next: path })]) {
      const pr = await lab.send(e, { headers: navHeaders }, bookmark); eq(hdr(pr, "referrer-policy"), "same-origin")
      const html = await ownerDocument(pr, 401); ok(html.includes(`name="next" value="${esc}"`)); match(html, /label for="key"/); match(html, /aria-controls="key"/); match(html, /current-password/)
    }
    const login = await lab.send("/_omb/login", { method: "POST", redirect: "manual", headers: { origin: bookmark, "content-type": "application/x-www-form-urlencoded" }, body: new URLSearchParams({ key, next: path }).toString() }, bookmark)
    eq(login.status, 303); eq(hdr(login, "location"), path); eq(lab.calls.length, 0)
    const cookie = hdr(login, "set-cookie").split(";")[0], open = () => lab.send(path, { headers: { ...navHeaders, cookie }, redirect: "manual" }, bookmark)
    const waiting = await open(); eq(hdr(waiting, "refresh"), "5"); eq(hdr(waiting, "retry-after"), "5"); match(hdr(waiting, "content-security-policy"), /connect-src 'self'/)
    const body = await ownerDocument(waiting, 503); match(body, /Waking your Home…/)
    ok(body.includes(`href="${esc}"`) && body.includes('fetch("/_omb/ready"') && body.includes('location.replace(retryLink.getAttribute("href"))') && body.includes("setInterval(check, 1000)"))
    eq(hdr(await lab.send(path, { headers: { cookie, accept: "application/json" } }, bookmark), "refresh"), null)
    const del = Promise.withResolvers(), dest = []; let tick, cnt = 0
    runInNewContext(body.split("<script>")[1].split("</script>")[0], {
      document: { querySelector: s => s === ".retry" && { getAttribute: k => k === "href" && path } }, location: { replace: v => dest.push(v) },
      setInterval(cb, ms) { eq(ms, 1000); tick = cb; return 1 }, clearInterval(id) { eq(id, 1); tick = null },
      fetch(u) { eq(u, P.ready); return ++cnt === 1 ? del.promise : J({ ready: cnt === 3 }) },
    })
    const p1 = tick(); await tick(); eq(cnt, 1); del.reject(Error("offline")); await p1; await tick(); deq(dest, []); await tick(); deq(dest, [path]); eq(tick, null)
    lab.machine.state = "idle"; const paired = await open(); eq(paired.status, 303); eq(hdr(paired, "location"), path); eq(hdr(paired, "set-cookie").split(";")[0], lab.session)
    eq(await (await lab.send(path, { headers: { ...navHeaders, cookie: `${cookie}; ${lab.session}` } }, bookmark)).text(), "app:" + path)
  })
  await withLab(t, { bookmarkOrigin: bookmark, metrics: true, probeAlarm: true, files: true }, async lab => {
    await lab.files.put("private-key", "abc"); await lab.files.put("another", "12345")
    for (const site of [origin, bookmark]) {
      ok((await ownerDocument(await lab.send(P.manage, {}, site), 401)).includes('name="next" value="/_omb/manage"'))
      const visit = await lab.login(site), other = site === origin ? bookmark : origin, page = await visit(P.manage)
      match(hdr(page, "content-security-policy"), /connect-src 'self'/); eq(hdr(page, "referrer-policy"), "same-origin")
      const html = await ownerDocument(page, 200)
      for (const txt of ["Refresh", "Wake Home Now", "Back to Home", "Pair Android", "Sign Out", "/_omb/logout", "Idle sleep", "Stay awake 2h", "Allow sleep", "Awake Time &amp; Sleep Efficiency", P.settings]) ok(html.includes(txt))
      if (site === origin) {
        const pairPath = "/_omb/login?next=/_omb/android", xs = { ...navHeaders, "sec-fetch-site": "cross-site" }
        ok(html.includes(`href="${bookmark}${pairPath}"`)); ok((await ownerDocument(await lab.send(pairPath, { headers: xs }, bookmark), 401)).includes('name="next" value="/_omb/android"'))
        await expectStatus(lab.send(P.manage, { headers: xs }, bookmark), 403)
      } else ok(html.includes('href="/_omb/android"'))
      const postSet = settingsReq({ idleMinutes: 10 }, site)
      for (const [p, opts] of [[P.dash, {}], [P.ready, {}], [P.settings, postSet]]) {
        await expectStatus(lab.send(p, opts, site), 403); await expectStatus(lab.controller(site + p, opts), 403); await expectStatus(visit(p, opts, other), 403)
        if (p !== P.dash) {
          await expectStatus(visit(p + "?x", opts), 403); await expectStatus(visit(p.replaceAll("_", "%5F"), opts), 403)
          await expectAll([{ origin: other }, { "sec-fetch-site": "cross-site" }, { cookie: desktopCookie }, exportAuth, { "content-encoding": "gzip" }], ex => visit(p, { ...opts, headers: { ...opts.headers, ...ex } }))
        }
      }
      await expectStatus(visit(P.settings), 403); await expectStatus(visit(P.ready, postSet), 403)
      await expectAll([{ "content-type": "application/json" }, { origin: site, "content-type": "text/plain" }], headers => visit(P.settings, { ...postSet, headers }))
      for (const act of [P.wake, "/_omb/logout"]) {
        await expectStatus(visit(act), 403); await expectStatus(lab.send(act, postFrom(site), site), 403); await expectStatus(lab.controller(site + act, postFrom(site)), 403)
        await expectAll([{}, { origin: other }, { origin: site, "sec-fetch-site": "cross-site" }, { origin: site, cookie: desktopCookie },
          { origin: site, cookie: `${visit.cookie}; ${visit.cookie}` }], headers => visit(act, { method: "POST", headers, redirect: "manual" }))
      }
      const rdy = await expectJson(visit(P.ready), { ready: false, phase: "asleep" }); match(hdr(rdy, "cache-control"), /no-store/); eq(hdr(rdy, "x-robots-tag"), "noindex, nofollow")
      await expectStatus(visit(P.settings, postSet), 204); const data = await dashboard(visit); assertPrivate(JSON.stringify(data))
      eq(data.boatMachineId, bindings.BOAT_MACHINE_ID); eq(data.phase, "asleep"); eq(data.wakeAt, null); deq(data.home, { status: "asleep" })
      deq(data.r2, { available: true, objectCount: 2, totalBytes: 8, truncated: false }); eq((await lab.status()).visits, 0); eq(await lab.alarm(), null)
      const out = await expectStatus(visit("/_omb/logout", postFrom(site)), 303); eq(hdr(out, "location"), "/"); eq(hdr(out, "set-cookie"), "__Host-omb-edge=; Max-Age=0; HttpOnly; Secure; SameSite=Lax; Path=/")
    }
    lab.filePages = true; await lab.restart(); const cap = await dashboard(await lab.login()); assertPrivate(JSON.stringify(cap))
    deq(cap.r2, { available: true, objectCount: 5000, totalBytes: 15000, truncated: true }); eq(lab.calls.length, 0)
    lab.filePages = false; await lab.restart(); await lab.idle(); await lab.tick(); await lab.tick(); await expectStatus(lab.send(P.woke, wokeReq()), 204)
    lab.noWrites = true; await lab.restart(); const before = await lab.status()
    await noCalls(lab, async () => {
      const a = await dashboard(lab.visit); assertPrivate(JSON.stringify(a)); eq(a.phase, "asleep"); eq(a.archiveBytes, lab.data.length); eq(a.generation, 1); eq(a.stopRequests, 1); eq(a.storageBytes, before.dbBytes)
      deq(a.archiveBudget, { used: 3, limit: 16384 }); eq(a.wakeAt, await lab.alarm()); deq(a.lastHomeWake, before.lastHomeWake); deq(a.home, { status: "asleep" })
    })
    eq((await lab.status()).visits, before.visits)
  })
  const counts = async l => { const d = await dashboard(l.owner); assertPrivate(JSON.stringify(d)); return d.grants }, gLab = await fixture(t, { lending: true, ownerProfile: true })
  await gLab.pairPhone(byCode, "/api/auth/pair"); deq(await counts(gLab), { browsers: 1, phones: 1, desktops: 1, botLinks: 0, unclassified: 0 }); gLab.enableBotLink()
  await expectStatus(gLab.mobile(P.linkPair, jsonPost(linkBody, { cookie: desktopCookie, origin: bookmark, ...linkBg })), 200); eq((await counts(gLab)).botLinks, 1)
  await expectStatus(gLab.mobile(P.linkPair + "?" + new URLSearchParams({ computer: linkPeer.id }), { method: "DELETE", headers: { cookie: desktopCookie, origin: bookmark, ...linkBg } }), 200)
  eq((await counts(gLab)).botLinks, 0); await gLab.restart(3601000); deq(await counts(gLab), { browsers: 0, phones: 0, desktops: 0, botLinks: 0, unclassified: 0 })
})

test("dashboard live projection, busy-code VM, stalled report/R2/alarm tolerance, pause and protected stop", { timeout: 20000 }, async t => {
  await withLab(t, { metrics: true, probeAlarm: true }, async lab => {
    await lab.idle(); const before = await lab.status(), alarm = await lab.alarm(), n = lab.calls.length
    lab.power = { idle: false, busy: ["private-report"], nextDueAt: Date.now() + 60000 }; lab.report = reports
    const read = async () => { const d = await dashboard(lab.visit); assertPrivate(JSON.stringify(d)); eq(d.phase, "awake"); return d.home }
    deq(await read(), {
      status: "awake", disk: { totalBytes: 9000, freeBytes: 1500 }, clock: { errorMs: -5 }, box: "bwrap",
      checks: { passed: 5, total: 7, warnings: 1 }, seccomp: "on", power: { idle: false, busy: 1, reasons: [], nextDueAt: lab.power.nextDueAt },
    })
    deq(lab.calls.slice(n).map(c => c.path), ["/api/v1/sandboxes/" + lab.machine.id, "/api/cloud/power", "/api/cloud/health", "/api/cloud/box"])
    const codes = ["turn", "run", "handoff", "live-call", "computer", "due-soon", "maintenance", "recent-activity", "recent-work", "just-woke"]
    const unknown = ["private-report", "turn: private-key", "RUN", "run ", "computer/secret", "<script>"]
    const script = (await ownerDocument(await lab.visit(P.manage), 200)).split("<script>")[1].split("</script>")[0]
    const mk = () => ({ dataset: {}, children: [], addEventListener() {}, append(...x) { this.children.push(...x) }, replaceChildren() { this.children = [] } }), els = {}
    for (const [busy, reasons, label] of [[[...unknown, ...codes, ...codes], codes, `Busy (${codes.join(", ")})`],
      [["maintenance", "private-report", "recent-activity"], ["maintenance", "recent-activity"], "Busy (maintenance, recent-activity)"], [unknown, [], `Busy (${unknown.length})`], [[], [], "Idle"]]) {
      lab.power = { idle: !busy.length, busy }; const d = await dashboard(lab.visit); assertPrivate(JSON.stringify(d))
      deq(d.home.power, { idle: !busy.length, busy: busy.length, reasons, nextDueAt: null })
      await runInNewContext(script, { document: { createElement: mk, getElementById: id => els[id] ??= mk() }, window: {}, fetch: async () => J(d) })
      eq(els.live.children.find(r => r.children[0].textContent === "Power").children[1].textContent, label)
    }
    for (const r of [() => new Response("private-report", { status: 500 }), () => new Response("x".repeat(65537)), () => J({})]) { lab.report = r; deq(await read(), { status: "unavailable" }) }
    lab.report = reports; lab.machine.state = "archived"; deq(await read(), { status: "asleep" })
    ok(lab.calls.slice(n).every(c => c.method === "GET")); eq(await lab.alarm(), alarm); eq((await lab.status()).visits, before.visits)
    lab.machine.state = "idle"; Object.assign(lab, { stallFiles: true, failAlarmRead: true }); await lab.restart()
    const tol = await dashboard(lab.visit); eq(tol.wakeAt, null); deq(tol.r2, { available: false }); eq(tol.home.status, "awake")
    Object.assign(lab, { stallFiles: false, failAlarmRead: false }); await lab.restart()
    const bh = Promise.withResolvers(); lab.report = async p => { if (p.endsWith("/box")) await bh.promise; return reports(p) }
    try { deq((await dashboard(lab.visit)).home, { status: "unavailable" }) } finally { bh.resolve() }
    lab.report = reports; eq((await dashboard(lab.visit)).home.status, "awake"); lab.power = { idle: true, busy: [] }
    await hold(lab, "onArchive", () => lab.tick(), () => noCalls(lab, async () => {
      const d = await dashboard(lab.visit); eq(d.phase, "stopping"); deq(d.home, { status: "asleep" })
      await expectAsleep(lab.visit("/api/events")); await expectAsleep(lab.visit(P.preview))
      await expectStatus(lab.visit(P.settings, settingsReq({ stayAwakeMinutes: 120 })), 409); await expectJson(lab.visit(P.ready), { ready: false, phase: "stopping" })
    }))
    eq((await lab.status()).stopRequests, 1)
  })
  const lab = await fixture(t); await lab.idle(); const pg = gate(); lab.report = async p => { pg.hit(); await pg.wait(); return reports(p) }
  const pending = lab.visit(P.dash); await pg.started; try { await expectStatus(lab.admin("pause", {}), 409) } finally { pg.release() }
  deq((await (await pending).json()).home, { status: "asleep" }); eq(lab.calls.at(-1).path, "/api/cloud/health")
  const { pauseId } = await (await lab.admin("pause", {})).json()
  await noCalls(lab, async () => { const p = await dashboard(lab.visit); assertPrivate(JSON.stringify(p)); ok(!JSON.stringify(p).includes(pauseId)); eq(p.phase, "paused"); await expectStatus(lab.visit(P.wake, postFrom(origin)), 409) })
})

test("manual wake, readiness lifecycle, power settings, stay-awake and awake ledger across replacement", async t => {
  await withLab(t, { bookmarkOrigin: bookmark }, async lab => {
    const visit = await lab.login(bookmark), wake = () => visit(P.wake, postFrom(bookmark))
    lab.capacity.nextStartDollars = 1; await expectStatus(wake(), 503); ok(lab.calls.every(c => c.method === "GET"))
    lab.capacity = limits(); await expectStatus(wake(), 202); await lab.restart(); await expectStatus(wake(), 202)
    const d = await dashboard(visit); eq(d.phase, "starting"); eq(d.resumeRequests, 1); eq(d.resumeAccepted, 1); eq(lab.count("/resume"), 1); lab.machine.state = "idle"; await expectStatus(wake(), 200)
  })
  await withLab(t, { metrics: true, probeAlarm: true, bookmarkOrigin: bookmark }, async lab => {
    const visit = await lab.login(bookmark), poll = () => visit(P.ready)
    await expectStatus(visit("/app"), 503); const retry = await lab.alarm(); await expectJson(poll(), { ready: false, phase: "starting" }); eq(await lab.alarm(), retry)
    await lab.restart(100_000); await expectJson(poll(), { ready: false, phase: "starting" })
    lab.machine.state = "idle"; lab.health = {}; await expectJson(poll(), { ready: false, phase: "starting" }); await expectJson(poll(), { ready: false, phase: "starting" })
    lab.health = { app: "openmausbot" }; lab.power = { idle: true, busy: [] }; await expectJson(poll(), { ready: true, phase: "awake" })
    const alarm = await lab.alarm(); await expectJson(poll(), { ready: true, phase: "awake" }); eq(await lab.alarm(), alarm)
    eq((await lab.status()).visits, 1); eq(lab.count("/resume"), 1); eq(lab.count("/commands"), 1); eq(lab.count("/sleep"), 0)
    await expectStatus(visit("/app"), 200); await lab.restart(110_000); await expectJson(poll(), { ready: true, phase: "awake" }); eq(await lab.alarm(), alarm)
    await expectStatus(lab.admin("pause", {}), 200); await noCalls(lab, () => expectJson(poll(), { ready: false, phase: "paused" }))
  })
  await withLab(t, { metrics: true }, async lab => {
    const visit = await lab.login(); lab.capacity.nextStartDollars = 1; await expectStatus(visit("/app"), 503); lab.capacity = limits()
    eq((await (await visit(P.ready)).json()).ready, false); eq((await lab.status()).resumeRequests, 0)
    await lab.idle(); await lab.tick(); await lab.tick(); await noCalls(lab, () => expectJson(visit(P.ready), { ready: false, phase: "asleep" }))
  })
  await withLab(t, { metrics: true }, async lab => {
    await lab.idle(); const save = v => lab.visit(P.settings, settingsReq(v)), prefs = async () => (await dashboard(lab.visit)).powerPrefs
    deq(await prefs(), { idleMinutes: 10, stayAwakeUntil: null }); eq(lab.calls.find(c => c.path === "/api/cloud/power").search, "?idleMinutes=10")
    await expectAll([{}, { idleMinutes: "5" }, { idleMinutes: null }, { idleMinutes: 5.5 }, { idleMinutes: 1440 }, { stayAwakeUntil: 123 }, { stayAwakeMinutes: null },
      { stayAwakeMinutes: 1 }, { stayAwakeMinutes: -120 }, { idleMinutes: 30, extra: "private-report" }, [5, 120], '{"idleMinutes":5,"idleMinutes":10}', "{", " ".repeat(256) + "{}"], save, 400)
    lab.refuse = true
    for (const m of [5, 10, 30]) {
      await expectStatus(save({ idleMinutes: m }), 204); await lab.restart(); deq(await prefs(), { idleMinutes: m, stayAwakeUntil: null })
      const n = lab.calls.length; await lab.tick(); const c = lab.calls.slice(n); eq(c.find(x => x.path === "/api/cloud/power").search, "?idleMinutes=" + m); deq(JSON.parse(c.find(x => x.path.endsWith("/sleep")).body), { idleMinutes: m })
    }
    lab.refuse = false; const before = Date.now()
    await hold(lab, "onPower", () => lab.tick(), () => expectStatus(save({ idleMinutes: 30, stayAwakeMinutes: 120 }), 204)); eq(lab.count("/sleep"), 3)
    const dl = Date.now() + 7200000; await expectStatus(save({ idleMinutes: 5 }), 204); const p = await prefs(); eq(p.idleMinutes, 5); ok(p.stayAwakeUntil >= before + 7200000 && p.stayAwakeUntil <= dl)
    await expectStatus(save({ stayAwakeMinutes: 0 }), 204); deq(await prefs(), { idleMinutes: 5, stayAwakeUntil: null })
    await expectStatus(save({ stayAwakeMinutes: 120 }), 204); lab.machine.archiveAfter = new Date(Date.now() + 300000).toISOString(); await lab.restart(); await lab.tick()
    eq(lab.calls.filter(c => c.method === "PATCH").length, 1); eq(lab.count("/sleep"), 3)
    lab.noWrites = true; await lab.restart(7201000); lab.machine.archiveAfter = new Date(Date.now() + 8101000).toISOString(); lab.report = reports
    const exp = await dashboard(lab.visit); eq(exp.powerPrefs.stayAwakeUntil, null); eq(exp.home.status, "awake")
    lab.noWrites = false; await lab.restart(7201000); lab.due = null; await lab.tick(); eq((await lab.status()).stopRequests, 1); await lab.tick()
    await noCalls(lab, async () => {
      eq((await prefs()).stayAwakeUntil, null); await expectStatus(save({ stayAwakeMinutes: 120 }), 204); await lab.tick()
      await expectStatus(lab.admin("pause", {}), 200); await expectStatus(save({ stayAwakeMinutes: 120 }), 409); await lab.tick()
    })
  })
  const usage = async l => (await dashboard(l.visit)).usage
  await withLab(t, {}, async lab => {
    await lab.idle(); eq((await usage(lab)).intervals, 1); await lab.restart(60000); await lab.tick(); const closed = await usage(lab); ok(closed.awakeMs24h >= 60000 && closed.awakeMs24h < 90000)
    await lab.restart(120000); await lab.tick(); const sl = await usage(lab); eq(sl.awakeMs24h, closed.awakeMs24h); ok(sl.sleepPercent30d > 40 && sl.sleepPercent30d < 60 && Object.values(sl).every(Number.isFinite))
    await lab.visit("/app"); lab.machine.state = "idle"; await expectStatus(lab.visit("/app"), 200); await lab.restart(180000); await expectStatus(lab.admin("pause", {}), 200)
    const paused = await usage(lab); eq(paused.intervals, 2); ok(paused.awakeMs7d >= closed.awakeMs24h + 60000); await lab.restart(240000); eq((await usage(lab)).awakeMs30d, paused.awakeMs30d)
  })
  const rep = await fixture(t, { maintenance: true }); await rep.restart(60000); await rep.beginPause()
  const prior = await usage(rep); eq(prior.intervals, 1); ok(prior.awakeMs30d >= 60000)
  rep.machine.id = replacement; await rep.restart(120000); await expectStatus(rep.activate(), 200)
  const b4 = await usage(rep); eq(b4.awakeMs30d, prior.awakeMs30d); eq(b4.intervals, 1); await expectStatus(rep.visit("/app"), 200); eq((await usage(rep)).intervals, 2)
})

// 11. Immutable asset cache & Passkeys
test("immutable asset cache admission while asleep, unsafe/noncanonical exclusions and streaming cap", { timeout: 15000 }, async t => {
  await withLab(t, { phone: true }, async lab => {
    lab.onHome = (_r, u) => u.pathname === P.bundle ? new Response("bundle", { headers: staticHeaders }) : undefined
    await noCalls(lab, async () => { await expectStatus(lab.mobile(P.bundle), 403); await expectStatus(lab.mobile(P.bundle, desktopRead), 403) })
    await lab.pairDesktop(); const miss0 = await lab.owner(P.bundle); eq(await miss0.text(), "bundle"); eq(hdr(miss0, "x-omb-edge-cache"), null)
    await lab.idle(); await lab.tick(); await lab.tick(); eq(lab.machine.state, "archived"); lab.calls.length = 0
    for (const v of [lab.owner, p => lab.mobile(p, desktopRead)]) {
      const hit = await v(P.bundle); eq(hdr(hit, "x-omb-edge-cache"), "hit"); eq(hdr(hit, "cache-control"), "private, max-age=31536000, immutable"); eq(hdr(hit, "set-cookie"), null); eq(await hit.text(), "bundle")
    }
    await expectStatus(lab.mobile(P.bundle), 403); await expectStatus(lab.mobile(P.bundle, { headers: { cookie: desktopCookie.slice(0, -2) + "AA" } }), 403)
    await expectStatus(lab.send(P.bundle, { headers: { cookie: lab.owner.cookie } }), 403); deq(lab.calls, [])
  })
  const lab = await fixture(t, { bookmarkOrigin: bookmark }); lab.machine.state = "idle"
  const visit = await lab.login(), other = await lab.login(bookmark); let headers = staticHeaders, n = 0
  lab.onHome = (_r, u) => u.pathname.startsWith("/assets/") ? new Response("body" + (++n), { headers }) : undefined
  const miss = async (p, o, s = visit) => { const pr = n, r = await s(p, o); eq(hdr(r, "x-omb-edge-cache"), null, p); eq(await r.text(), "body" + (pr + 1), p) }
  for (const [i, ex] of [{ "set-cookie": "_port_auth=secret" }, { "set-cookie": "app=session" }, { "cache-control": "no-store, immutable" }, { "cache-control": "private, max-age=86400" },
    { "cache-control": "max-age=86399" }, { "content-type": "text/html" }, { "content-type": "image/png" }, { vary: "cookie" }, { "cache-control": "no-cache, immutable" }].entries()) {
    headers = { ...staticHeaders, ...ex }; const p = P.bundle.replace("home", "home" + i); await miss(p); await miss(p)
  }
  headers = { ...staticHeaders, "cache-control": "max-age=86400" }
  for (const p of ["/assets/home.js", P.bundle + "?v=1", "/assets/home-1234567.js"]) { await miss(p); await miss(p) }
  await miss(P.bundle); await miss(P.bundle, {}, other); await miss(P.bundle, { headers: { range: "bytes=0-4" } }); await miss(P.bundle + "?v=1")
  eq(hdr(await visit(P.bundle), "x-omb-edge-cache"), "hit")
  const big = P.bundle.replace("home", "big"); let ctrl
  lab.onHome = (_r, u) => u.pathname === big ? new Response(new ReadableStream({ start(c) { ctrl = c; c.enqueue(Buffer.of(42)) } }), { headers: staticHeaders }) : undefined
  const rd = (await visit(big)).body.getReader(); deq(Array.from((await rd.read()).value), [42])
  for (let i = 0; i < 10; i++) ctrl.enqueue(Buffer.alloc(1024 * 1024)); ctrl.close()
  let total = 1; for (;;) { const { value, done } = await rd.read(); if (done) break; total += value.length }; eq(total, 10 * 1024 * 1024 + 1)
  lab.onHome = (_r, u) => u.pathname === big ? new Response("fresh", { headers: staticHeaders }) : undefined
  eq(await (await visit(big)).text(), "fresh"); eq(lab.calls.filter(c => c.path === big).length, 2)
})

test("passkeys lifecycle, challenge spend, rollback, canonical gates, concurrent removal and login script VM", async t => {
  await withLab(t, { passkeys: true }, async lab => {
    const { options, register, assertion, verify, id } = lab.pk, owner = lab.owner, page = await lab.mobile("/_omb/login")
    match(hdr(page, "content-security-policy"), /connect-src 'self'/); match(await ownerDocument(page, 401), /Sign in with Passkey/); match(await ownerDocument(await owner(P.manage), 200), /Add passkey/)
    deq(await options(), { available: false }); await expectAll([{ flags: 0x41 }, { label: "<script>" }, { point: b64(Buffer.alloc(32)) }], bad => register(bad))
    await expectStatus(register(), 200); await expectStatus(register(), 403); await lab.restart()
    const desc = { type: "public-key", id }; deq((await options("register")).excludeCredentials, [desc])
    const req = await options(); deq(req.allowCredentials, [desc]); eq(req.rpId, new URL(bookmark).hostname); eq(req.userVerification, "required"); ok(!JSON.stringify(req).includes("My laptop"))
    const primary = await lab.login(); deq((await dashboard(primary)).passkeys, []); await expectJson(lab.send(P.pk + "login/options", jsonPost({}, { origin })), { available: false })
    const [entry] = (await dashboard(owner)).passkeys; deq(entry, { id, label: "My laptop", createdAt: entry.createdAt, lastUsedAt: null }); ok(entry.createdAt > 0)
    const signed = await assertion({ challenge: req.challenge }), login = await expectJson(verify(signed), { ok: true, redirect: "/inbox?q=hello" })
    const cookie = hdr(login, "set-cookie"); match(cookie, /^__Host-omb-edge=\d+\.[\w-]+; Path=\/; Max-Age=604800; HttpOnly; Secure; SameSite=Strict$/)
    const hdrC = { cookie: cookie.split(";")[0] }; await expectStatus(lab.send(P.dash, { headers: hdrC }), 403)
    ok((await (await lab.mobile(P.dash, { headers: hdrC })).json()).passkeys[0].lastUsedAt >= entry.createdAt)
    await expectStatus(verify(signed), 403); await expectJson(verify(await assertion({ next: "//wrong.invalid" })), { ok: true, redirect: "/" })
    const refuse = async b => eq(hdr(await expectStatus(verify(b), 403), "set-cookie"), null)
    for (const bad of [{ flags: 1 }, { flags: 4 }, { rp: origin }, { client: { origin } }, { client: { crossOrigin: true } }, { client: { crossOrigin: "false" } }, { client: { crossOrigin: null } }, { client: { type: "webauthn.create" } }]) await refuse(await assertion(bad))
    const good = await assertion(), badSig = Buffer.from(good.signature, "base64url"); badSig[badSig.length - 1] ^= 1; await refuse({ ...good, signature: b64(badSig) }); await refuse(good)
    const mal = await assertion(); await refuse({ ...mal, id: null }); await refuse(mal)
    const conc = await assertion(); deq((await Promise.all([verify(conc), verify(conc)])).map(r => r.status).sort(), [200, 403])
    const sameC = await Promise.all([assertion({ count: 2 }), assertion({ count: 2 })]); deq((await Promise.all(sameC.map(verify))).map(r => r.status).sort(), [200, 403])
    for (const count of [2, 1, 0]) await refuse(await assertion({ count }))
    const exp = await assertion({ count: 3 }); await lab.restart(120000); await refuse(exp); await expectStatus(verify(await assertion({ count: 3 })), 200)
    const next = "/inbox?q=hello", html = await ownerDocument(await lab.mobile("/_omb/login?next=" + encodeURIComponent(next)), 401)
    const vis = Promise.withResolvers(), chals = [], dest = [], btn = { set hidden(v) { if (!v) vis.resolve() }, addEventListener(e, h) { eq(e, "click"); this.click = h } }
    const els = { passkey: btn, hint: {}, toggle: { addEventListener() {} }, key: { type: "password" } }
    runInNewContext(html.split("<script>")[1].split("</script>")[0], {
      atob, btoa, window: { PublicKeyCredential: {} }, document: { getElementById: k => els[k], querySelector: s => s === '[name="next"]' && { value: next } },
      location: { replace: v => dest.push(v) }, fetch: (p, o) => lab.mobile(p, { ...o, headers: { ...o.headers, origin: bookmark } }),
      navigator: { credentials: { async get({ publicKey }) {
        eq(b64(publicKey.allowCredentials[0].id), id); const ch = b64(publicKey.challenge); chals.push(ch); if (chals.length === 1) throw Error("cancelled")
        const body = await assertion({ challenge: ch, count: 4 }), response = {}; for (const f of ["clientDataJSON", "authenticatorData", "signature"]) response[f] = Buffer.from(body[f], "base64url")
        return { id, response }
      } } },
    })
    await vis.promise; await btn.click(); eq(btn.disabled, false); match(els.hint.textContent, /owner key/); eq(els.key.type, "password"); await btn.click(); deq(dest, [next]); eq(new Set(chals).size, 2)
    const rem = { method: "DELETE", headers: { origin: bookmark } }; await expectStatus(lab.mobile(P.pk + id, rem), 403); await expectStatus(primary(P.pk + id, { method: "DELETE", headers: { origin } }), 403)
    const out = await assertion({ count: 5 }); await expectStatus(owner(P.pk + id, rem), 200); await expectStatus(verify(out), 403)
    deq(await options(), { available: false }); deq((await dashboard(await lab.login(bookmark))).passkeys, []); deq(lab.calls, [])
  })
  const lab = await fixture(t, { passkeys: true }), { options, register, assertion, verify, id } = lab.pk, owner = lab.owner, base = P.pk + "login/options"
  await expectAll([base + "?", base + "?x=1", base + "/", base.replace("login", "%6cogin"), base.toUpperCase()], p => owner(p, jsonPost({}, { origin: bookmark })))
  await expectAll([{}, { origin }, { origin: bookmark, "sec-fetch-site": "cross-site" }, { origin: bookmark, authorization: "Bearer bogus" }, { origin: bookmark, "content-encoding": "identity" }], h => owner(base, jsonPost({}, h)))
  for (const p of ["register/options", "register/verify"]) {
    await expectStatus(lab.mobile(P.pk + p, jsonPost({}, { origin: bookmark })), 403)
    await expectStatus(lab.controller(bookmark + P.pk + p, jsonPost({}, { origin: bookmark })), 403)
  }
  for (const [act, max] of [["register", 16384], ["login", 8192]]) {
    const p = `${P.pk}${act}/verify`; await expectStatus(owner(p, jsonPost({}, { origin: bookmark, "content-type": "text/plain" })), 403); await expectStatus(owner(p, jsonPost("x".repeat(max), { origin: bookmark })), 403)
  }
  await expectStatus(register(), 200); lab.delayPasskey = true; await lab.restart()
  const pending = await hold(lab, "armGate", async () => verify(await assertion()), () => expectStatus(owner(P.pk + id, { method: "DELETE", headers: { origin: bookmark } }), 200))
  eq(hdr(await expectStatus(pending, 403), "set-cookie"), null); deq(await options(), { available: false }); lab.delayPasskey = false; await lab.restart()
  await expectStatus(register(), 200); const regOpt = await options("register"), login0 = await options()
  for (let n = 0; n < 15; n++) await options()
  await expectStatus(verify(await assertion({ challenge: login0.challenge })), 403)
  await expectStatus(register({ challenge: regOpt.challenge, credential: randomBytes(32) }), 200)
  for (let n = 2; n < 8; n++) await expectStatus(register({ credential: randomBytes(32) }), 200)
  await expectStatus(owner(P.pk + "register/options", jsonPost({}, { origin: bookmark })), 403); deq(lab.calls, [])
})
