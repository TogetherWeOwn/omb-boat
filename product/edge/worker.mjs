import { initSync, authorize, login, reconcile } from "./pkg/omb_edge.js"
import wasm from "./pkg/omb_edge_bg.wasm"

initSync({ module: wasm })

const page = (status, body, extra = {}) => new Response(
  '<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><title>Home</title><main><h1>Home</h1>' + body + '</main>',
  { status, headers: {
    "content-type": "text/html;charset=UTF-8", "cache-control": "no-store",
    "referrer-policy": "no-referrer", "x-content-type-options": "nosniff",
    "content-security-policy": "default-src 'none'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
    ...extra,
  } },
)
const denied = () => page(403, "Access denied.")
const unavailable = () => page(503, 'Home is unavailable. <a href="/">Try again</a>.', {"retry-after":"5"})
const waiting = req => req.method === "GET" && !req.headers.has("upgrade") && req.headers.get("accept")?.includes("text/html")
  ? page(503, 'Home is starting. This page will refresh in three seconds. <a href="/">Try now</a>.', {refresh:"3", "retry-after":"3"})
  : unavailable()

async function bounded(body, max) {
  const chunks = []
  let size = 0
  if (body) for await (const chunk of body) {
    size += chunk.length
    if (size > max) throw new Error("Response too large")
    chunks.push(chunk)
  }
  const bytes = new Uint8Array(size)
  let offset = 0
  for (const chunk of chunks) {
    bytes.set(chunk, offset)
    offset += chunk.length
  }
  return bytes
}

function configured(env) {
  return /^https:\/\/[a-z0-9.-]+\.workers\.dev$/.test(env.PUBLIC_ORIGIN)
    && /^https:\/\/[a-z0-9-]+-8787\.on\.boat\.dev$/.test(env.BOAT_ORIGIN)
    && /^bx_[a-z0-9]{8}$/.test(env.BOAT_MACHINE_ID)
    && /^[A-Za-z0-9_-]{43}$/.test(env.RUNTIME_TOKEN)
    && /^[^\s;,]+$/.test(env.BOAT_PORT_AUTH || "") && env.BOAT_API_KEY
}

const home = env => env.HOME.getByName("home")
export default {
  async fetch(req, env) {
    try {
      const url = new URL(req.url)
      const origin = req.headers.get("origin")
      const read = ["GET","HEAD","OPTIONS"].includes(req.method) && !req.headers.has("upgrade")
      if (!configured(env) || url.origin !== env.PUBLIC_ORIGIN ||
          (origin !== null || !read) && origin !== url.origin ||
          req.headers.get("sec-fetch-site") === "cross-site" || url.searchParams.has("_token")) return denied()
      const path = decodeURIComponent(url.pathname).toLowerCase()
      if (path === "/_omb/login" && req.method === "POST" && !url.search &&
          req.headers.get("content-type")?.split(";")[0] === "application/x-www-form-urlencoded") {
        const form = new URLSearchParams(new TextDecoder().decode(await bounded(req.body, 128)))
        const cookie = login(env.OWNER_KEY, url.origin, form.get("key") || "", Date.now()/1000)
        return cookie ? page(303, "", {location:"/", "set-cookie":cookie}) : denied()
      }
      if (/^\/(?:_omb|api\/cloud|api\/auth\/pair)(?:\/|$)/.test(path) ||
          /[%\\]|\/\/|(?:^|\/)\.{1,2}(?:\/|$)/.test(path)) return denied()
      if (!authorize(env.OWNER_KEY, url.origin, req.headers.get("cookie") || "", Date.now()/1000)) {
        return req.method === "GET" && path === "/" && !url.search
          ? page(401, '<form method="post" action="/_omb/login"><label>Owner key <input type="password" name="key" autocomplete="current-password" required></label> <button>Open Home</button></form>')
          : denied()
      }
      return await home(env).fetch(req)
    } catch { return unavailable() }
  },
  async scheduled(_, env) {
    if (configured(env)) await home(env).fetch("https://clock.invalid/")
  },
}

const privateCookie = pair => /^(?:__Host-omb-edge|_port_auth)\s*=/i.test(pair.trim())
async function proxy(req, env) {
  const url = new URL(req.url)
  const headers = new Headers(req.headers)
  for (const key of [...headers.keys()]) {
    if (/^(?:host$|forwarded$|x-forwarded-|x-real-ip$|cf-|x-omb-|proxy-|x-original-|x-rewrite-)/i.test(key)) headers.delete(key)
  }
  const cookies = (headers.get("cookie") || "").split(";").filter(v => v.trim() && !privateCookie(v))
  headers.set("cookie", [...cookies, "_port_auth="+env.BOAT_PORT_AUTH].join("; "))
  headers.set("x-omb-runtime", env.RUNTIME_TOKEN)
  if (headers.has("origin")) headers.set("origin", env.BOAT_ORIGIN)
  const response = await fetch(env.BOAT_ORIGIN + url.pathname + url.search, {
    method:req.method, body:req.body, headers, redirect:"manual", cache:"no-store",
  })
  const out = new Headers(response.headers)
  const location = out.get("location")
  if (location) {
    const target = new URL(location, req.url)
    if (![env.BOAT_ORIGIN, env.PUBLIC_ORIGIN].includes(target.origin) || target.searchParams.has("_token")) return denied()
    out.set("location", env.PUBLIC_ORIGIN + target.pathname + target.search + target.hash)
  }
  out.delete("set-cookie")
  for (const value of response.headers.getAll("set-cookie")) {
    if (!privateCookie(value)) out.append("set-cookie", value)
  }
  out.set("cache-control", "no-store, no-transform")
  return new Response(response.body, {status:response.status, headers:out, webSocket:response.webSocket})
}

export class Home {
  constructor(ctx, env) {
    this.storage = ctx.storage
    this.env = env
    this.busy = false
    this.readyUntil = 0
  }

  now() { return Date.now() }
  setting(name) { return this.env[name] }
  read(key) { return this.storage.kv.get(key) }
  write(key, value) { this.storage.kv.put(key, value) }
  sync() { return this.storage.sync() }

  async arm(at) {
    await this.storage.setAlarm(at)
    if (await this.storage.getAlarm() !== at) throw new Error("Alarm not confirmed")
  }

  async exchange(url, options, timeout, max) {
    const abort = new AbortController()
    const timer = setTimeout(() => abort.abort(), timeout)
    try {
      const r = await fetch(url, {...JSON.parse(options), signal:abort.signal, redirect:"manual", cache:"no-store"})
      return [r.status, await bounded(r.body, max), r.headers.getAll("set-cookie")]
    } finally { clearTimeout(timer) }
  }

  async cycle(visit) {
    if (!configured(this.env)) return false
    const machine = this.read("machine")
    if (machine && machine !== this.env.BOAT_MACHINE_ID) return false
    if (!machine && visit) this.write("machine", this.env.BOAT_MACHINE_ID)
    if (visit) {
      this.write("visits", (this.read("visits") || 0) + 1)
      for (let i=0; this.busy && i<40; i++) await new Promise(resolve=>setTimeout(resolve,50))
      if (!this.busy && this.readyUntil > this.now()) return true
    }
    if (this.busy) return false
    this.busy = true
    this.readyUntil = 0
    try {
      const ready = await reconcile(this, visit)
      if (ready) this.readyUntil = this.now() + 10000
      return ready
    } finally { this.busy = false }
  }

  async alarm() { await this.cycle(false) }

  async fetch(req) {
    if (new URL(req.url).origin === "https://clock.invalid") {
      await this.alarm()
      return new Response(null, {status:204})
    }
    return await this.cycle(true) ? proxy(req, this.env) : waiting(req)
  }
}
