import { execFileSync, spawn } from "node:child_process"
import { createHash, createHmac, randomBytes, randomUUID } from "node:crypto"
import { chmodSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs"
import http from "node:http"
import https from "node:https"
import net from "node:net"
import { join } from "node:path"
import { pathToFileURL } from "node:url"

const PRIMARY_HOST = "fixture.example.workers.dev"
const BOOKMARK_HOST = "bookmark.example.com"
const PRIMARY_ORIGIN = `https://${PRIMARY_HOST}`
const BOOKMARK_ORIGIN = `https://${BOOKMARK_HOST}`
const BOAT_ORIGIN = "https://fixture-8787.on.boat.dev"
const BOAT_MACHINE_ID = "bx_23456789"
const ALLOWED_HOSTS = new Set([PRIMARY_HOST, BOOKMARK_HOST])
const PAIR_ALPHABET = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ"

function randomCode() {
  const bytes = randomBytes(12)
  const chars = Array.from(bytes, b => PAIR_ALPHABET[b % PAIR_ALPHABET.length]).join("")
  return `${chars.slice(0, 4)}-${chars.slice(4, 8)}-${chars.slice(8, 12)}`
}

function sha256File(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex")
}

function parseArgs(argv) {
  const out = {}
  for (let i = 0; i < argv.length; i++) {
    if (argv[i].startsWith("--")) {
      out[argv[i].slice(2)] = argv[i + 1]
      i++
    }
  }
  return out
}

function stockHomeHtml() {
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Home · OpenMausBot</title>
<style>
body{font:15px/1.5 system-ui,sans-serif;margin:0;padding:24px;background:#f5f7f8;color:#142a36}
main{max-width:44rem;margin:0 auto;background:#fff;border:1px solid #d5e0e5;border-radius:16px;padding:24px}
button{margin-right:8px;padding:8px 12px;border-radius:8px;border:1px solid #879da1;background:#09625d;color:#fff;cursor:pointer}
input{width:100%;padding:8px;margin:8px 0}
</style>
</head>
<body>
<main>
<header>
<h1>OpenMausBot Home</h1>
<nav><a href="/_omb/manage">Manage Home</a> <a href="/_omb/android">Pair Android</a></nav>
</header>
<p id="home-status" role="status">Home ready on synthetic boundary.</p>
<section aria-label="Devices">
<h2>Settings · Devices</h2>
<button type="button" id="open-phone">Add phone</button>
<button type="button" id="open-computer">Add computer</button>
<div id="device-host"></div>
</section>
</main>
<script>
const host = document.getElementById("device-host")
document.getElementById("open-phone").addEventListener("click", async () => {
  host.replaceChildren()
  const panel = document.createElement("section")
  panel.dataset.addPanel = ""
  panel.dataset.addStep = "phone"
  host.append(panel)
  const res = await fetch("/api/auth/pairing", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ scopes: ["admin", "client"], ttlMs: 120000 }),
  })
  const offer = await res.json()
  panel.innerHTML = '<div data-pair-panel="phone"><div style="width:196px;background:white" data-pair-qr><svg></svg></div><span data-pairing-code></span><button type="button" data-copy-link>Copy link</button></div>'
  panel.querySelector("[data-pairing-code]").textContent = offer.code
})
document.getElementById("open-computer").addEventListener("click", () => {
  host.replaceChildren()
  const panel = document.createElement("section")
  panel.dataset.addPanel = ""
  panel.dataset.addStep = "computer"
  panel.innerHTML = '<div data-add-card><p>Cloud sign in</p></div>'
  host.append(panel)
})
</script>
</body>
</html>`
}

function generateTlsCert(runDir) {
  const keyPath = join(runDir, "tls-key.pem")
  const certPath = join(runDir, "tls-cert.pem")
  execFileSync("openssl", [
    "req", "-x509", "-newkey", "rsa:2048", "-nodes",
    "-keyout", keyPath, "-out", certPath, "-days", "2",
    "-subj", `/CN=${BOOKMARK_HOST}`,
    "-addext", `subjectAltName=DNS:${PRIMARY_HOST},DNS:${BOOKMARK_HOST}`,
  ], { stdio: "pipe" })
  chmodSync(keyPath, 0o600)
  chmodSync(certPath, 0o644)
  const pubPem = execFileSync("openssl", ["x509", "-in", certPath, "-pubkey", "-noout"])
  const spkiDer = execFileSync("openssl", ["pkey", "-pubin", "-outform", "der"], { input: pubPem })
  const spkiHash = createHash("sha256").update(spkiDer).digest("base64")
  return { keyPath, certPath, spkiHash }
}

async function launchChrome(chromeBin, runDir, proxyPort, spkiHash) {
  const profileDir = join(runDir, "chrome-profile")
  mkdirSync(profileDir, { recursive: true, mode: 0o700 })
  const chrome = spawn(chromeBin, [
    "--headless=new",
    "--no-sandbox",
    "--disable-gpu",
    "--disable-dev-shm-usage",
    "--remote-debugging-port=0",
    `--user-data-dir=${profileDir}`,
    `--proxy-server=http://127.0.0.1:${proxyPort}`,
    `--ignore-certificate-errors-spki-list=${spkiHash}`,
    "--no-first-run",
    "--no-default-browser-check",
    "--window-size=1280,900",
    "about:blank",
  ], { stdio: ["ignore", "ignore", "pipe"] })

  const cdpWsUrl = await new Promise((resolve, reject) => {
    let stderr = ""
    const timer = setTimeout(() => reject(new Error(`Chrome CDP startup timed out: ${stderr}`)), 15000)
    chrome.stderr.on("data", chunk => {
      stderr += chunk.toString()
      const match = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/)
      if (match) {
        clearTimeout(timer)
        resolve(match[1])
      }
    })
    chrome.on("exit", code => {
      clearTimeout(timer)
      reject(new Error(`Chrome exited early (${code}): ${stderr}`))
    })
  })
  const cdpOrigin = new URL(cdpWsUrl.replace(/^ws:/, "http:")).origin
  return { chrome, cdpWsUrl, cdpOrigin }
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = []
    req.on("data", c => chunks.push(c))
    req.on("end", () => resolve(Buffer.concat(chunks)))
    req.on("error", reject)
  })
}

async function main() {
  const args = parseArgs(process.argv.slice(2))
  const runDir = args["run-dir"]
  const evidenceDir = args["evidence-dir"]
  const repoDir = args.repo
  const chromeBin = args.chrome
  const vaultBin = args.vault
  if (!runDir || !repoDir || !chromeBin || !vaultBin) {
    throw new Error("Missing required arguments for verify server")
  }
  const edgeDir = join(repoDir, "product/edge")
  const mfEntry = join(edgeDir, "node_modules/miniflare/dist/src/index.js")
  if (!existsSync(mfEntry)) {
    throw new Error(`Miniflare missing at ${mfEntry}`)
  }
  const { Miniflare, convertV4MiniflareOptions, Response: MFResponse } = await import(
    pathToFileURL(mfEntry).href
  )

  const { keyPath, certPath, spkiHash } = generateTlsCert(runDir)
  const ownerKey = randomBytes(32).toString("base64url")
  const exportKey = randomBytes(32).toString("base64url")
  const runtimeToken = randomBytes(32).toString("base64url")
  const bootstrapSecret = randomBytes(32).toString("base64url")
  const grantSecret = randomBytes(32).toString("base64url")
  const boatPortAuth = "verify-port-" + randomBytes(8).toString("hex")
  const boatApiKey = "verify-boat-" + randomBytes(8).toString("hex")
  const controlToken = randomBytes(24).toString("base64url")
  const homeId = randomUUID()
  const ownerEmail = "owner@example.invalid"

  const bindings = {
    PUBLIC_ORIGIN: PRIMARY_ORIGIN,
    BOOKMARK_ORIGIN: BOOKMARK_ORIGIN,
    BOAT_ORIGIN: BOAT_ORIGIN,
    BOAT_MACHINE_ID: BOAT_MACHINE_ID,
    BOAT_PORT_AUTH: boatPortAuth,
    BOAT_API_KEY: boatApiKey,
    RUNTIME_TOKEN: runtimeToken,
    OWNER_KEY: ownerKey,
    EXPORT_KEY: exportKey,
    OWNER_EMAIL: ownerEmail,
    OMB_CLOUD_MACHINE_ID: homeId,
    OMB_CLOUD_BOOTSTRAP_SECRET: bootstrapSecret,
    CLOUD_GRANT_SECRET: grantSecret,
  }

  const machine = {
    id: BOAT_MACHINE_ID,
    team: null,
    subdomain: "fixture",
    type: "default",
    billingMultiplier: 1,
    state: "archived",
    snapshotAvailable: true,
    stoppedAt: new Date(Date.now() - 60_000).toISOString(),
    archiveAfter: null,
  }

  const scenario = {
    homeReady: true,
    idle: false,
    busy: ["maintenance", "recent-activity", "private-task-should-drop"],
    nextDueAt: null,
  }

  const calls = []
  const seenNonces = new Set()
  const pairings = new Map()
  const sessions = new Map()
  const browserPairs = new Set()
  let activeLease = null
  let archivePayload = Buffer.alloc(131073, 7)

  function verifyCloudSignature(req, url, bodyText) {
    const stamp = req.headers.get("x-omb-cloud-timestamp") || ""
    const nonce = req.headers.get("x-omb-cloud-nonce") || ""
    const sig = req.headers.get("x-omb-cloud-signature") || ""
    if (!stamp || !nonce || seenNonces.has(nonce)) return false
    const nowSec = Math.floor(Date.now() / 1000)
    if (Math.abs(nowSec - Number(stamp)) > 300) return false
    const digest = createHash("sha256").update(bodyText).digest("base64url")
    const canonical = ["v1", stamp, nonce, req.method, url.pathname + url.search, digest].join("\n")
    const expected = "v1=" + createHmac("sha256", bootstrapSecret).update(canonical).digest("base64url")
    if (sig !== expected) return false
    seenNonces.add(nonce)
    return true
  }

  function extractStockSession(req) {
    const cookie = req.headers.get("cookie") || ""
    for (const part of cookie.split(";")) {
      const trimmed = part.trim()
      if (trimmed.startsWith("omb_session_8799_verify=")) {
        const value = trimmed.slice("omb_session_8799_verify=".length)
        return sessions.get(value) || null
      }
    }
    const auth = req.headers.get("authorization") || ""
    if (auth.startsWith("Bearer ")) {
      return sessions.get(auth.slice("Bearer ".length)) || null
    }
    return null
  }

  const jsonRes = (data, status = 200, extra = {}) =>
    new MFResponse(JSON.stringify(data), {
      status,
      headers: { "content-type": "application/json", ...extra },
    })

  const persistDir = join(runDir, "miniflare")
  mkdirSync(persistDir, { recursive: true, mode: 0o700 })

  const mf = new Miniflare(convertV4MiniflareOptions({
    compatibilityDate: "2026-07-01",
    compatibilityFlags: ["enable_request_signal"],
    cf: false,
    modulesRoot: edgeDir,
    bindings,
    r2Buckets: ["FILES_BUCKET"],
    modules: [
      { type: "ESModule", path: join(edgeDir, "worker.mjs") },
      { type: "ESModule", path: join(edgeDir, "pkg/omb_edge.js") },
      { type: "CompiledWasm", path: join(edgeDir, "pkg/omb_edge_bg.wasm") },
    ],
    durableObjects: { HOME: { className: "Home", useSQLite: true } },
    resourcePersistencePath: persistDir,
    outboundService: async req => {
      const url = new URL(req.url)
      const bodyText = req.method === "GET" || req.method === "HEAD" ? "" : await req.text()
      const record = (target, status) => {
        calls.push({
          index: calls.length,
          ts: new Date().toISOString(),
          target,
          method: req.method,
          path: url.pathname,
          search: url.search,
          status,
        })
      }

      if (url.origin === "https://boat.dev") {
        if (req.headers.get("authorization") !== `Bearer ${boatApiKey}`) {
          record("boat", 401)
          return jsonRes({ ok: false, error: "unauthorized" }, 401)
        }
        if (url.pathname === "/api/v1/limits" && req.method === "GET") {
          const active = machine.state === "idle" ? 1 : 0
          record("boat", 200)
          return jsonRes({
            ok: true,
            canStart: true,
            activeSandboxes: active,
            maxActiveSandboxes: 2,
            nextStartDollars: 0,
            planIncluded: { vmHoursRemaining: 1, periodEnd: new Date(Date.now() + 3_600_000).toISOString() },
            keepGoing: { enabled: false, mode: "wallet" },
            wallet: { balanceDollars: 9 },
            subscriptionRemainingSeconds: 3600,
            starts: { minute: { remaining: 3 }, hour: { remaining: 3 }, day: { remaining: 3 } },
          })
        }
        const base = `/api/v1/sandboxes/${machine.id}`
        if (url.pathname === base && req.method === "GET") {
          record("boat", 200)
          return jsonRes({ ok: true, sandbox: machine })
        }
        if (url.pathname === `${base}/resume` && req.method === "POST") {
          const parsed = JSON.parse(bodyText || "{}")
          if (parsed.ttlSeconds !== 900) {
            record("boat", 400)
            return jsonRes({ ok: false }, 400)
          }
          machine.state = "idle"
          machine.archiveAfter = new Date(Date.now() + 900_000).toISOString()
          record("boat", 202)
          return new MFResponse(null, { status: 202 })
        }
        if (url.pathname === `${base}/stop` && req.method === "POST") {
          machine.state = "archived"
          machine.stoppedAt = new Date().toISOString()
          machine.archiveAfter = null
          record("boat", 202)
          return new MFResponse(null, { status: 202 })
        }
        if (url.pathname === `${base}/commands` && req.method === "POST") {
          record("boat", 200)
          return jsonRes({ ok: true })
        }
        if (url.pathname === base && req.method === "PATCH") {
          machine.archiveAfter = new Date(Date.now() + 900_000).toISOString()
          record("boat", 200)
          return jsonRes({ ok: true, sandbox: machine })
        }
        record("boat", 404)
        return jsonRes({ ok: false }, 404)
      }

      if (url.origin !== BOAT_ORIGIN) {
        record("other", 403)
        return new MFResponse("blocked outbound host", { status: 403 })
      }

      const cookieHeader = req.headers.get("cookie") || ""
      const hasPortAuth = cookieHeader.split(";").some(c => c.trim() === `_port_auth=${boatPortAuth}`)
      const leakedEdgeCookie = cookieHeader.includes("__Host-omb-edge")

      if (url.pathname.startsWith("/_omb/")) {
        if (req.headers.get("authorization") !== `Bearer ${runtimeToken}` || !hasPortAuth || leakedEdgeCookie) {
          record("runtime", 403)
          return jsonRes({ ok: false }, 403)
        }
        if (url.pathname === "/_omb/prepare" && req.method === "POST") {
          const { lease, generation, expiresAt } = JSON.parse(bodyText)
          activeLease = lease
          const sha256 = createHash("sha256").update(archivePayload).digest("hex")
          record("runtime", 200)
          return jsonRes({ lease, generation, sha256, bytes: archivePayload.length, expiresAt })
        }
        if (url.pathname === "/_omb/thaw" && req.method === "POST") {
          activeLease = null
          record("runtime", 200)
          return jsonRes({ ok: true })
        }
        if (url.pathname === "/_omb/archive") {
          if (req.headers.get("x-omb-lease") !== activeLease) {
            record("runtime", 409)
            return new MFResponse(null, { status: 409 })
          }
          const headers = {
            "content-type": "application/octet-stream",
            "content-length": String(archivePayload.length),
            "cache-control": "no-store",
          }
          record("runtime", 200)
          return new MFResponse(req.method === "HEAD" ? null : archivePayload, { status: 200, headers })
        }
        record("runtime", 404)
        return new MFResponse(null, { status: 404 })
      }

      if (req.headers.get("x-omb-runtime") !== runtimeToken || !hasPortAuth || leakedEdgeCookie) {
        record("home", 403)
        return jsonRes({ ok: false, error: "runtime auth failed" }, 403)
      }

      if (url.pathname === "/api/health") {
        if (!scenario.homeReady) {
          record("home", 503)
          return jsonRes({ ok: false }, 503)
        }
        record("home", 200)
        return jsonRes({ app: "openmausbot" })
      }

      if (url.pathname.startsWith("/api/cloud/")) {
        if (!verifyCloudSignature(req, url, bodyText)) {
          record("home", 401)
          return jsonRes({ ok: false, error: "bad signature" }, 401)
        }
        if (url.pathname === "/api/cloud/power" && req.method === "GET") {
          const now = Date.now()
          record("home", 200)
          return jsonRes({
            v: 1,
            at: now,
            bootedAt: now - 120_000,
            wokeAt: now - 120_000,
            idle: scenario.idle,
            busy: scenario.idle ? [] : scenario.busy,
            lastActivityAt: null,
            lastWorkAt: null,
            nextDueAt: scenario.nextDueAt,
            sleeping: false,
            wokeBy: null,
          })
        }
        if (url.pathname === "/api/cloud/power/sleep" && req.method === "POST") {
          if (!scenario.idle) {
            record("home", 409)
            return jsonRes({ ok: false, busy: scenario.busy }, 409)
          }
          record("home", 200)
          return jsonRes({ ok: true, nextDueAt: scenario.nextDueAt })
        }
        if (url.pathname === "/api/cloud/health" && req.method === "GET") {
          const now = Date.now()
          record("home", 200)
          return jsonRes({
            v: 1,
            version: "0.1.227",
            at: now,
            bootedAt: now - 120_000,
            system: { disk: { totalBytes: 10_737_418_240, freeBytes: 6_442_450_944 } },
            clock: { v: 1, errorMs: 12, measuredAt: now },
          })
        }
        if (url.pathname === "/api/cloud/box" && req.method === "GET") {
          record("home", 200)
          return jsonRes({
            v: 1,
            at: Date.now(),
            box: "bwrap",
            reason: null,
            failed: [],
            checks: "5/5",
            hardening: { seccomp: "on", hidepid: true },
          })
        }
        if (url.pathname === "/api/cloud/pairing" && req.method === "POST") {
          const parsed = JSON.parse(bodyText || "{}")
          if (parsed.owner !== ownerEmail || parsed.purpose !== "browser") {
            record("home", 400)
            return jsonRes({ ok: false }, 400)
          }
          const credential = "omb_pair_" + randomBytes(32).toString("base64url")
          browserPairs.add(credential)
          record("home", 200)
          return jsonRes({ purpose: "browser", credential, expiresAt: Date.now() + 120_000 })
        }
      }

      if (url.pathname === "/.well-known/openmausbot/environment" && req.method === "GET") {
        record("home", 200)
        return jsonRes({
          v: 1,
          environmentId: "env-verify-home",
          version: "0.1.227",
          capabilities: { pairing: true, botLink: true },
        })
      }

      if (url.pathname === "/api/auth/pairing") {
        const active = extractStockSession(req)
        if (!active) {
          record("home", 401)
          return jsonRes({ error: "unauthorized" }, 401)
        }
        if (req.method === "GET") {
          record("home", 200)
          return jsonRes({
            pairings: Array.from(pairings.values()).map(({ id, code, expiresAt }) => ({ id, code, expiresAt })),
          })
        }
        if (req.method === "POST") {
          const id = "pair_" + randomBytes(8).toString("hex")
          const code = randomCode()
          const credential = "omb_pair_" + randomBytes(32).toString("base64url")
          const expiresAt = Date.now() + 120_000
          const inviteUrl = `openmausbot://pair?address=${encodeURIComponent(BOOKMARK_ORIGIN)}&token=${credential}`
          const offer = {
            id,
            code,
            credential,
            url: `${BOOKMARK_ORIGIN}/pair#code=${code}`,
            inviteUrl,
            expiresAt,
          }
          pairings.set(id, offer)
          record("home", 200)
          return jsonRes(offer)
        }
      }

      if (url.pathname.startsWith("/api/auth/pairing/") && req.method === "DELETE") {
        const active = extractStockSession(req)
        if (!active) {
          record("home", 401)
          return jsonRes({ error: "unauthorized" }, 401)
        }
        const id = url.pathname.slice("/api/auth/pairing/".length)
        pairings.delete(id)
        record("home", 200)
        return jsonRes({ ok: true })
      }

      if ((url.pathname === "/api/auth/pair" || url.pathname === "/api/pair") && req.method === "POST") {
        const parsed = JSON.parse(bodyText || "{}")
        if (parsed.browser === true && browserPairs.delete(parsed.code)) {
          const token = "omb_sess_" + randomBytes(32).toString("base64url")
          const sess = {
            id: "sess_" + randomBytes(6).toString("hex"),
            owner: ownerEmail,
            scopes: ["admin", "client"],
            expiresAt: Date.now() + 3_600_000,
          }
          sessions.set(token, sess)
          record("home", 200)
          return jsonRes({ session: sess }, 200, {
            "set-cookie": `omb_session_8799_verify=${token}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=3600`,
          })
        }
        let matched = null
        for (const offer of pairings.values()) {
          if (offer.code === parsed.code || offer.credential === parsed.credential || offer.credential === parsed.code) {
            matched = offer
            break
          }
        }
        if (!matched || matched.expiresAt <= Date.now()) {
          record("home", 401)
          return jsonRes({ code: "pairing_code_wrong", error: "invalid or used code" }, 401)
        }
        pairings.delete(matched.id)
        const token = "omb_sess_" + randomBytes(32).toString("base64url")
        const sess = {
          id: "sess_" + randomBytes(6).toString("hex"),
          owner: ownerEmail,
          scopes: ["admin", "client"],
          expiresAt: Date.now() + 3_600_000,
        }
        sessions.set(token, sess)
        record("home", 200)
        if (parsed.cookie === true) {
          return jsonRes({ session: sess }, 200, {
            "set-cookie": `omb_session_8799_verify=${token}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=3600`,
          })
        }
        return jsonRes({ session: sess, token })
      }

      if (url.pathname === "/api/auth/session" && req.method === "GET") {
        const active = extractStockSession(req)
        if (!active) {
          record("home", 401)
          return jsonRes({ error: "unauthorized" }, 401)
        }
        record("home", 200)
        return jsonRes({ ...active, kind: "session", via: "cookie", cloudHome: true })
      }

      if (url.pathname === "/assets/app-B8c_0-Kz.js" && req.method === "GET") {
        record("home", 200)
        return new MFResponse('export const app = "openmausbot";\n', {
          status: 200,
          headers: {
            "content-type": "text/javascript; charset=utf-8",
            "cache-control": "public, max-age=31536000, immutable",
          },
        })
      }

      if (url.pathname === "/mcp-oauth/callback" && req.method === "GET") {
        const nonPortCookies = cookieHeader
          .split(";")
          .map(s => s.trim())
          .filter(Boolean)
          .filter(c => !c.startsWith("_port_auth="))
        if (nonPortCookies.length > 0 || req.headers.has("authorization") || !url.searchParams.get("state")) {
          record("home", 400)
          return new MFResponse("rejected callback", {
            status: 400,
            headers: { "content-type": "text/plain; charset=utf-8" },
          })
        }
        record("home", 200)
        return new MFResponse(`MCP OAuth sign-in completed for state ${url.searchParams.get("state")}.`, {
          status: 200,
          headers: { "content-type": "text/plain; charset=utf-8" },
        })
      }

      if (url.pathname === "/" && req.method === "GET") {
        record("home", 200)
        return new MFResponse(stockHomeHtml(), {
          status: 200,
          headers: {
            "content-type": "text/html; charset=utf-8",
            "cache-control": "no-store",
            "referrer-policy": "no-referrer",
          },
        })
      }

      record("home", 404)
      return new MFResponse("not found", { status: 404 })
    },
  }))
  await mf.ready

  const bucket = await mf.getR2Bucket("FILES_BUCKET")
  await bucket.put("welcome.txt", "x".repeat(256))

  const tlsServer = https.createServer({
    key: readFileSync(keyPath),
    cert: readFileSync(certPath),
  }, async (req, res) => {
    try {
      const host = (req.headers.host || "").split(":")[0]
      if (!ALLOWED_HOSTS.has(host)) {
        res.writeHead(403)
        res.end("disallowed host")
        return
      }
      const body = req.method === "GET" || req.method === "HEAD" ? undefined : await readBody(req)
      const headers = new Headers()
      for (const [k, v] of Object.entries(req.headers)) {
        const lower = k.toLowerCase()
        if (lower === "host" || lower === "connection" || lower === "proxy-connection" || lower === "content-length") {
          continue
        }
        if (Array.isArray(v)) {
          for (const item of v) headers.append(k, item)
        } else if (v !== undefined) {
          headers.set(k, v)
        }
      }
      const reply = await mf.dispatchFetch(`https://${host}${req.url}`, {
        method: req.method,
        headers,
        body,
        redirect: "manual",
      })
      const outHeaders = {}
      const setCookies = reply.headers.getSetCookie ? reply.headers.getSetCookie() : []
      for (const [k, v] of reply.headers.entries()) {
        if (k.toLowerCase() === "set-cookie") continue
        outHeaders[k] = v
      }
      if (setCookies.length) outHeaders["set-cookie"] = setCookies
      res.writeHead(reply.status, outHeaders)
      if (req.method === "HEAD" || !reply.body) {
        res.end()
        return
      }
      const buf = Buffer.from(await reply.arrayBuffer())
      res.end(buf)
    } catch (err) {
      res.writeHead(502, { "content-type": "text/plain; charset=utf-8" })
      res.end(`proxy dispatch failed: ${err.message}`)
    }
  })
  await new Promise(resolve => tlsServer.listen(0, "127.0.0.1", resolve))
  const tlsPort = tlsServer.address().port

  const proxyServer = http.createServer((req, res) => {
    res.writeHead(405, { "content-type": "text/plain" })
    res.end("use HTTP CONNECT")
  })
  proxyServer.on("connect", (req, socket, head) => {
    const [host, portStr] = (req.url || "").split(":")
    if (!ALLOWED_HOSTS.has(host) || portStr !== "443") {
      socket.write("HTTP/1.1 403 Forbidden\r\n\r\n")
      socket.destroy()
      return
    }
    const upstream = net.connect(tlsPort, "127.0.0.1", () => {
      socket.write("HTTP/1.1 200 Connection Established\r\n\r\n")
      if (head?.length) upstream.write(head)
      upstream.pipe(socket)
      socket.pipe(upstream)
    })
    upstream.on("error", () => socket.destroy())
    socket.on("error", () => upstream.destroy())
  })
  await new Promise(resolve => proxyServer.listen(0, "127.0.0.1", resolve))
  const proxyPort = proxyServer.address().port

  const { chrome, cdpWsUrl, cdpOrigin } = await launchChrome(chromeBin, runDir, proxyPort, spkiHash)
  const tabSessions = new Map()
  let browserSession = null

  async function openPersistentCdp(wsUrl, onEvent) {
    const ws = new WebSocket(wsUrl)
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`CDP connect timeout: ${wsUrl}`)), 10_000)
      ws.onopen = () => { clearTimeout(timer); resolve() }
      ws.onerror = err => { clearTimeout(timer); reject(err) }
    })
    let seq = 0
    const pending = new Map()
    ws.onmessage = ev => {
      const msg = JSON.parse(ev.data)
      if (msg.id && pending.has(msg.id)) {
        const { resolve, reject } = pending.get(msg.id)
        pending.delete(msg.id)
        if (msg.error) reject(new Error(msg.error.message))
        else resolve(msg.result)
      } else if (msg.method && onEvent) {
        onEvent(msg.method, msg.params)
      }
    }
    const send = (method, params = {}) => new Promise((resolve, reject) => {
      const id = ++seq
      const timer = setTimeout(() => {
        pending.delete(id)
        reject(new Error(`CDP timeout on ${method}`))
      }, 20_000)
      pending.set(id, {
        resolve: val => { clearTimeout(timer); resolve(val) },
        reject: err => { clearTimeout(timer); reject(err) },
      })
      ws.send(JSON.stringify({ id, method, params }))
    })
    return { ws, send }
  }

  async function getBrowserSession() {
    if (browserSession && browserSession.ws.readyState === WebSocket.OPEN) return browserSession
    browserSession = await openPersistentCdp(cdpWsUrl)
    browserSession.ws.onclose = () => { browserSession = null }
    return browserSession
  }

  async function getTabSession(targetId) {
    const existing = tabSessions.get(targetId)
    if (existing && existing.ws.readyState === WebSocket.OPEN) return existing
    const targets = await (await fetch(`${cdpOrigin}/json/list`)).json()
    const target = targets.find(t => t.id === targetId && t.type === "page")
    if (!target) throw new Error(`Target not found: ${targetId}`)
    const stateObj = {
      ws: null,
      send: null,
      authenticatorId: null,
      pageErrors: [],
      dialogs: [],
      dialogAccept: false,
    }
    const conn = await openPersistentCdp(target.webSocketDebuggerUrl, (method, params) => {
      if (method === "Runtime.exceptionThrown") {
        const desc = params.exceptionDetails?.exception?.description || params.exceptionDetails?.text || "exception"
        stateObj.pageErrors.push(desc)
      } else if (method === "Page.javascriptDialogOpening") {
        stateObj.dialogs.push({ type: params.type, message: params.message })
        conn.send("Page.handleJavaScriptDialog", { accept: stateObj.dialogAccept }).catch(() => {})
      }
    })
    stateObj.ws = conn.ws
    stateObj.send = conn.send
    conn.ws.onclose = () => { tabSessions.delete(targetId) }
    await conn.send("Page.enable")
    await conn.send("Runtime.enable")
    await conn.send("DOM.enable")
    tabSessions.set(targetId, stateObj)
    return stateObj
  }

  async function enableVirtualAuthenticator(targetId) {
    const session = await getTabSession(targetId)
    if (session.authenticatorId) {
      return { authenticatorId: session.authenticatorId, reused: true }
    }
    await session.send("WebAuthn.enable")
    const added = await session.send("WebAuthn.addVirtualAuthenticator", {
      options: {
        protocol: "ctap2",
        transport: "internal",
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
        automaticPresenceSimulation: true,
      },
    })
    session.authenticatorId = added.authenticatorId
    return { authenticatorId: added.authenticatorId, reused: false }
  }

  let shuttingDown = false
  async function shutdown() {
    if (shuttingDown) return
    shuttingDown = true
    for (const session of tabSessions.values()) {
      try { session.ws.close() } catch {}
    }
    tabSessions.clear()
    try { browserSession?.ws.close() } catch {}
    try { chrome.kill("SIGTERM") } catch {}
    await new Promise(r => proxyServer.close(r))
    await new Promise(r => tlsServer.close(r))
    await new Promise(r => controlServer.close(r))
    try { await mf.dispose() } catch {}
    process.exit(0)
  }

  const wasmPath = join(edgeDir, "pkg/omb_edge_bg.wasm")
  const workerPath = join(edgeDir, "worker.mjs")
  const gitHead = execFileSync("git", ["-C", repoDir, "rev-parse", "HEAD"], { encoding: "utf8" }).trim()
  const buildInfo = {
    gitHead,
    wasmSha256: sha256File(wasmPath),
    workerSha256: sha256File(workerPath),
  }

  const controlServer = http.createServer(async (req, res) => {
    if (req.headers.authorization !== `Bearer ${controlToken}`) {
      res.writeHead(403)
      res.end()
      return
    }
    const url = new URL(req.url, "http://127.0.0.1")
    const sendJson = (data, status = 200) => {
      res.writeHead(status, { "content-type": "application/json" })
      res.end(JSON.stringify(data))
    }
    if (url.pathname === "/health" && req.method === "GET") {
      return sendJson({
        ok: true,
        serverPid: process.pid,
        chromePid: chrome.pid,
        chromeAlive: chrome.exitCode === null,
        proxyPort,
        build: buildInfo,
      })
    }
    if (url.pathname === "/calls" && req.method === "GET") {
      const target = url.searchParams.get("target")
      const since = Number(url.searchParams.get("since") || 0)
      const filtered = calls.filter(c => c.index >= since && (!target || c.target === target))
      return sendJson({ total: calls.length, calls: filtered })
    }
    if (url.pathname === "/scenario" && req.method === "GET") {
      return sendJson({ machineState: machine.state, ...scenario })
    }
    if (url.pathname === "/scenario" && req.method === "POST") {
      const patch = JSON.parse((await readBody(req)).toString("utf8") || "{}")
      if (typeof patch.homeReady === "boolean") scenario.homeReady = patch.homeReady
      if (typeof patch.idle === "boolean") scenario.idle = patch.idle
      if (Array.isArray(patch.busy)) scenario.busy = patch.busy.map(String)
      if (patch.nextDueAt === null || typeof patch.nextDueAt === "number") scenario.nextDueAt = patch.nextDueAt
      if (patch.machineState === "archived" || patch.machineState === "idle") {
        machine.state = patch.machineState
        machine.archiveAfter = patch.machineState === "idle" ? new Date(Date.now() + 900_000).toISOString() : null
      }
      if (patch.resetCalls) calls.length = 0
      return sendJson({ machineState: machine.state, ...scenario })
    }
    if (url.pathname === "/cdp" && req.method === "POST") {
      try {
        const { targetId, method, params, dialogAccept, drainEvents } = JSON.parse((await readBody(req)).toString("utf8") || "{}")
        if (targetId === "browser") {
          const b = await getBrowserSession()
          return sendJson({ result: await b.send(method, params || {}) })
        }
        if (!targetId) return sendJson({ error: "missing targetId" }, 400)
        const session = await getTabSession(targetId)
        if (typeof dialogAccept === "boolean") session.dialogAccept = dialogAccept
        if (drainEvents) {
          const pageErrors = session.pageErrors.splice(0)
          const dialogs = session.dialogs.splice(0)
          return sendJson({ pageErrors, dialogs })
        }
        const result = await session.send(method, params || {})
        return sendJson({ result })
      } catch (err) {
        return sendJson({ error: err.message }, 500)
      }
    }
    if (url.pathname === "/passkey" && req.method === "POST") {
      try {
        const { targetId } = JSON.parse((await readBody(req)).toString("utf8") || "{}")
        if (!targetId) return sendJson({ error: "missing targetId" }, 400)
        return sendJson(await enableVirtualAuthenticator(targetId))
      } catch (err) {
        return sendJson({ error: err.message }, 500)
      }
    }
    if (url.pathname === "/shutdown" && req.method === "POST") {
      sendJson({ ok: true })
      setTimeout(() => { shutdown() }, 50)
      return
    }
    res.writeHead(404)
    res.end()
  })
  await new Promise(resolve => controlServer.listen(0, "127.0.0.1", resolve))
  const controlPort = controlServer.address().port

  const state = {
    runDir,
    evidenceDir: evidenceDir || "",
    repoDir,
    serverPid: process.pid,
    chromePid: chrome.pid,
    chromeBin,
    vaultBin,
    primaryOrigin: PRIMARY_ORIGIN,
    bookmarkOrigin: BOOKMARK_ORIGIN,
    boatMachineId: BOAT_MACHINE_ID,
    proxyPort,
    tlsPort,
    controlPort,
    controlToken,
    cdpOrigin,
    cdpWsUrl,
    certPath,
    spkiHash,
    ownerKey,
    exportKey,
    build: buildInfo,
    startedAt: new Date().toISOString(),
  }

  const tmpState = join(runDir, "state.json.tmp")
  const statePath = join(runDir, "state.json")
  writeFileSync(tmpState, JSON.stringify(state, null, 2) + "\n", { mode: 0o600 })
  renameSync(tmpState, statePath)

  process.on("SIGTERM", shutdown)
  process.on("SIGINT", shutdown)
}

main().catch(err => {
  console.error(err.stack || err.message)
  process.exit(1)
})
