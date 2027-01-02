import {
  initSync, ct_eq, key_shape, sha256_hex, sha256_b64url, hmac_b64url, hmac_verify_b64url, Hasher,
  bookmark_origin, valid_owner_email, valid_bootstrap_secret, valid_signing,
  home_sign, home_parse_readiness, home_parse_power, home_parse_sleep, home_parse_health, home_parse_box,
  home_redeem_pairing, home_parse_redemption, home_parse_session, home_valid_session_cookie, home_parse_session_cookie,
  boat_inspect, boat_included, passkey_parse_registration, passkey_parse_assertion, valid_passkey_id, b64url_decode,
  owner_csp, login_page, waking_page, manage_page, android_style_hash, android_page, phone_geometry,
  pair_script_hash, pair_page, devices_script,
} from "./pkg/omb_edge.js"
import wasm from "./pkg/omb_edge_bg.wasm"

initSync({ module: wasm })

const COOKIE = "__Host-omb-edge"
const COOKIE_LIFE = 7 * 86400
const MAX_SAFE_MS = 9_007_199_254_740_991
const DAY = 86_400_000
const MINUTE = 60_000
const TWO_HOURS = 120 * MINUTE
const TTL_SECONDS = 900
const RUNTIME_START_MS = 300_000
const COLD_WAKE_MS = RUNTIME_START_MS + 120_000
const BACKGROUND_DRAIN_MS = 23_000
const LIMIT_RESET_POLL_MS = 300_000
const LIMIT_RESET_FENCE_MS = 90_000
const CHUNK = 64 * 1024
const ARCHIVE_MAX = 128 * 1024 * 1024
const STORAGE_LIMIT = 800_000_000
const DAILY_CHUNKS = 16_384
const LINK_FILE_LIMIT = 100 * 1024 * 1024
const LINK_CAPACITY = 32
const LINK_INVITE_MS = 10 * MINUTE
const LINK_TERM_MS = 30 * DAY
const LINK_MAX_AGE_MS = 180 * DAY
const BROWSER_LIMIT = 32
const PASSKEY_TTL = 120_000
const PASSKEY_LIMIT = 8
const ACTIVE_WORK = ["turn", "run", "handoff", "live-call", "computer", "due-soon"]
const OTHER_REASONS = ["maintenance", "recent-activity", "recent-work", "just-woke"]
const SESSION_PATH = "/api/auth/session"
const DISCOVERY_PATH = "/.well-known/openmausbot/environment"
const WAKE_PATH = "/api/cloud/machines/woke"
const EXTERNAL_WAKE_PATH = "/api/cloud/machines/wake"
const MCP_METADATA = "/mcp-oauth/client-metadata.json"
const MCP_CALLBACK = "/mcp-oauth/callback"
const PAGE_FILES = "/api/owner-page-files/"
const PAGES_PREFIX = "/api/published-pages/"
const PAGE_ORIGIN_HEADER = "x-omb-page-origin"
const WAKE_ARRIVAL = "x-omb-edge-received-at"
const QUIET_FIXED = new Set([
  SESSION_PATH, "/api/auth/sessions", "/api/computers/browsing", "/api/diagnostics/storage",
  "/api/inbox", "/api/inbox/count", "/api/instances", "/api/license", "/api/limit-resets",
  "/api/live/call", "/api/me", "/api/needs-you", "/api/pending", "/api/phones",
  "/api/settings/custom-domain", "/api/shared-computers", "/api/time-zone", "/api/usb-phones",
])
const ASSET_LIMIT = 10 * 1024 * 1024
const ASSET_TYPES = {
  js: ["text/javascript", "application/javascript"], css: ["text/css"], woff2: ["font/woff2"],
  svg: ["image/svg+xml"], png: ["image/png"], webp: ["image/webp"],
  ico: ["image/x-icon", "image/vnd.microsoft.icon"],
}
const OWNER_HEADERS = {
  "cache-control": "private, no-store", "x-content-type-options": "nosniff", "x-robots-tag": "noindex, nofollow",
}

const utf8 = body => new TextDecoder("utf-8", { fatal: true }).decode(body)
const utf8Bytes = text => new TextEncoder().encode(text)
const gzip = bytes => bytes[0] === 0x1f && bytes[1] === 0x8b
const authRefused = status => status === 401 || status === 403
const isId = (s, max = 128) => typeof s === "string" && s.length >= 1 && s.length <= max && /^[A-Za-z0-9_-]+$/.test(s)
const isUuid = s => typeof s === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(s)
const isPauseId = s => typeof s === "string" && /^[0-9a-f]{32}$/.test(s)
const isJsonCt = (ct, strict = false) => (!strict || !ct.includes(",")) && (ct.split(";")[0] || "").trim().toLowerCase() === "application/json"
const isFormCt = ct => (ct.split(";")[0] || "") === "application/x-www-form-urlencoded"
const isValidSecret = s => typeof s === "string" && s.length >= 32 && /^[\x21-\x7e]+$/.test(s)
const validPortAuth = s => typeof s === "string" && s.length > 0 && /^[\x21-\x7e]+$/.test(s) && !s.includes(";") && !s.includes(",")
const waitingPage = (method, upgrade, accept) => method === "GET" && !upgrade && accept.includes("text/html")

function parseStrictObject(text, allowed) {
  if (typeof text !== "string" || !/^\s*\{/.test(text)) return null
  const seen = new Set()
  let depth = 0, i = 0, expectKey = false
  while (i < text.length) {
    const ch = text[i]
    if (ch === '"') {
      let j = i + 1, esc = false
      while (j < text.length && (esc || text[j] !== '"')) { esc = !esc && text[j] === "\\"; j++ }
      if (j >= text.length) return null
      if (depth === 1 && expectKey) {
        let key
        try { key = JSON.parse(text.slice(i, j + 1)) } catch { return null }
        if (seen.has(key) || (allowed && !allowed.has(key))) return null
        seen.add(key)
        expectKey = false
      }
      i = j + 1
      continue
    }
    if (ch === "{") { depth++; if (depth === 1) expectKey = true }
    else if (ch === "}") { depth-- }
    else if (ch === "[") { depth++ }
    else if (ch === "]") { depth-- }
    else if (ch === "," && depth === 1) { expectKey = true }
    i++
  }
  let value
  try { value = JSON.parse(text) } catch { return null }
  return value && typeof value === "object" && !Array.isArray(value) ? value : null
}

function ownerSig(key, origin, expiry) {
  return hmac_b64url(key, `omb-edge-v1\n${origin}\n${expiry}`)
}

function ownerCookie(key, origin, nowSec) {
  const expiry = Math.trunc(nowSec) + COOKIE_LIFE
  return `${COOKIE}=${expiry}.${ownerSig(key, origin, expiry)}; Path=/; Max-Age=${COOKIE_LIFE}; HttpOnly; Secure; SameSite=Strict`
}

function loginOwner(key, origin, value, nowSec) {
  return key_shape(key) && ct_eq(key, value) ? ownerCookie(key, origin, nowSec) : null
}

function authorize(key, origin, cookies, nowSec) {
  const matches = []
  for (const part of cookies.split(";")) {
    const trimmed = part.trim()
    if (trimmed.startsWith(`${COOKIE}=`)) matches.push(trimmed.slice(COOKIE.length + 1))
  }
  if (matches.length !== 1 || !key_shape(key)) return false
  const dot = matches[0].indexOf(".")
  if (dot <= 0) return false
  const expStr = matches[0].slice(0, dot), tag = matches[0].slice(dot + 1)
  if (!/^-?\d+$/.test(expStr)) return false
  const expiry = Number(expStr), now = Math.trunc(nowSec)
  return Number.isSafeInteger(expiry) && expiry > now && expiry <= now + COOKIE_LIFE && ct_eq(ownerSig(key, origin, expiry), tag)
}

function exportAllowed(key, auth) {
  return key_shape(key) && ct_eq(`Bearer ${key}`, auth)
}

function domainMatches(value, suffix) {
  if (!value.startsWith("https://") || !value.endsWith(suffix)) return false
  const host = value.slice(8, value.length - suffix.length)
  return host.split(".").every(l => l.length > 0 && /^[a-z0-9-]+$/.test(l))
}

function configured(cfg) {
  const pub = cfg.setting("PUBLIC_ORIGIN"), boat = cfg.setting("BOAT_ORIGIN"), id = cfg.setting("BOAT_MACHINE_ID")
  const owner = cfg.setting("OWNER_KEY"), rt = cfg.setting("RUNTIME_TOKEN"), exp = cfg.setting("EXPORT_KEY")
  return domainMatches(pub, ".workers.dev") && domainMatches(boat, "-8787.on.boat.dev") &&
    /^bx_[a-z0-9]{8}$/.test(id) && key_shape(owner) && key_shape(rt) && key_shape(exp) &&
    owner !== rt && rt !== exp && owner !== exp && validPortAuth(cfg.setting("BOAT_PORT_AUTH")) &&
    cfg.setting("BOAT_API_KEY").length > 0 && cfg.setting("OMB_CLOUD_MACHINE_ID").length > 0 &&
    valid_owner_email(cfg.setting("OWNER_EMAIL")) && valid_bootstrap_secret(cfg.setting("OMB_CLOUD_BOOTSTRAP_SECRET"))
}

function phoneBearer(header) {
  if (!header.startsWith("Bearer omb_sess_")) return null
  const token = header.slice("Bearer omb_sess_".length)
  return key_shape(token) ? token : null
}

function sessionCookies(cookies) {
  return cookies.split(";").map(s => s.trim()).filter(v => v.startsWith("omb_session_"))
}

function desktopCookie(cookies) {
  const found = sessionCookies(cookies)
  if (found.length !== 1) return null
  const pair = found[0], eq = pair.indexOf("=")
  if (eq <= 0) return null
  const name = pair.slice(0, eq), token = pair.slice(eq + 1)
  return name.length <= 32 && isId(name, 32) && token.startsWith("omb_sess_") && key_shape(token.slice(9)) ? pair : null
}

function safeSubpath(raw, decoded) {
  if (decoded.includes("\\") || decoded.includes("\0") || decoded.includes("//")) return false
  if (decoded.split("/").some(p => p === "." || p === "..")) return false
  return raw.split("/").length === decoded.split("/").length
}

function pageIdOf(path) {
  if (!path.startsWith(PAGES_PREFIX)) return null
  const tail = path.slice(PAGES_PREFIX.length), slash = tail.indexOf("/")
  const id = slash === -1 ? tail : tail.slice(0, slash)
  return id.length >= 20 && id.length <= 63 && /^[a-z0-9]+$/.test(id) ? id : null
}

function pageFilePath(raw, decoded) {
  if (!raw.startsWith(PAGE_FILES)) return false
  const rest = raw.slice(PAGE_FILES.length), slash = rest.indexOf("/")
  return slash > 0 && key_shape(rest.slice(0, slash)) && safeSubpath(raw, decoded)
}

function pageCookieToken(pair) {
  const eq = pair.trim().indexOf("=")
  if (eq <= 0) return null
  const name = pair.trim().slice(0, eq).trim(), val = pair.trim().slice(eq + 1).trim()
  return name === "omb_owner_page" ? val : null
}

function pageCookie(cookies) {
  const tokens = cookies.split(";").map(pageCookieToken).filter(Boolean)
  return tokens.length === 1 && key_shape(tokens[0]) ? `omb_owner_page=${tokens[0]}` : null
}

function pageSetCookie(value, path) {
  const id = pageIdOf(path)
  if (!id) return false
  const idx = value.indexOf("; ")
  if (idx <= 0) return false
  const tok = pageCookieToken(value.slice(0, idx))
  return !!tok && key_shape(tok) &&
    value.slice(idx + 2) === `Path=${PAGES_PREFIX}${id}/; HttpOnly; SameSite=Lax; Max-Age=86400; Secure`
}

function pageRedirect(from, to, status) {
  if (!pageIdOf(to)) return false
  if (from.startsWith(PAGE_FILES)) {
    const fRest = from.slice(PAGE_FILES.length), fSlash = fRest.indexOf("/")
    const fTail = fSlash === -1 ? "" : fRest.slice(fSlash + 1)
    const tRest = to.slice(PAGES_PREFIX.length), tSlash = tRest.indexOf("/")
    const tTail = tSlash === -1 ? "" : tRest.slice(tSlash + 1)
    return status === 303 && tTail === fTail
  }
  return status === 303 ? (from === to || to === from + "/") : status === 308 && to === from + "/"
}

function pageSandbox(csp, site) {
  const dirs = csp.split(";").map(s => s.trim())
  const base = `base-uri ${site}${PAGE_FILES}`
  const sb = dirs.find(d => d.split(/\s+/)[0] === "sandbox")
  return dirs.includes(base) && !!sb && !sb.split(/\s+/).some(v => v.toLowerCase() === "allow-same-origin")
}

function quietReadPath(path, search) {
  const query = search.startsWith("?") ? search.slice(1) : search
  if (QUIET_FIXED.has(path)) return search === ""
  if (path === "/api/bots") return query === "messages=3"
  const parts = path.split("/")
  if (parts.length === 4 && parts[0] === "" && parts[1] === "api" && parts[2] === "bots" && isId(parts[3])) {
    return query === "messages=80"
  }
  if (parts.length === 5 && parts[0] === "" && parts[1] === "api" && parts[2] === "bots" && isId(parts[3]) &&
      (parts[4] === "bot-api" || parts[4] === "pending")) return search === ""
  if (parts.length === 5 && parts[0] === "" && parts[1] === "api" && parts[2] === "threads" && isId(parts[3])) {
    if (parts[4] === "messages") {
      if (query === "limit=8" || query === "limit=80") return true
      const amp = query.indexOf("&")
      if (amp === -1) return false
      const a = query.slice(0, amp), b = query.slice(amp + 1)
      return (a === "limit=1" && b.startsWith("around=") && isId(b.slice(7))) ||
        (a === "limit=8" && b.startsWith("before=") && isId(b.slice(7)))
    }
    if (parts[4] === "job") {
      let wait = query
      if (query.startsWith("since=")) {
        if (query.endsWith("&")) return false
        const rest = query.slice(6), amp = rest.indexOf("&")
        const at = amp === -1 ? rest : rest.slice(0, amp)
        wait = amp === -1 ? "" : rest.slice(amp + 1)
        if (!/^\d+$/.test(at) || Number(at) > MAX_SAFE_MS) return false
      }
      return wait === "" || (wait.startsWith("wait=25000&version=") && wait.length === 35 && isId(wait.slice(19), 16))
    }
  }
  return false
}

function isBrowserStream(path) {
  return path.startsWith("/api/bots/") && path.endsWith("/browser/stream") && isId(path.slice(10, -15))
}

function immutableAssetPath(path) {
  if (!path.startsWith("/assets/")) return false
  const rest = path.slice(8), dot = rest.lastIndexOf(".")
  if (dot <= 0) return false
  const stem = rest.slice(0, dot), ext = rest.slice(dot + 1)
  if (!(ext in ASSET_TYPES) || !/^[A-Za-z0-9_]/.test(stem) || stem.includes("..") || !/^[A-Za-z0-9_.-]+$/.test(stem)) {
    return false
  }
  const part = stem.slice(stem.lastIndexOf(".") + 1), dash = part.indexOf("-")
  return dash >= 0 && part.length - dash - 1 >= 8
}

function privateCookie(pair) {
  const eq = pair.indexOf("=")
  if (eq === -1) return true
  const name = pair.slice(0, eq).trim().toLowerCase()
  return name === COOKIE.toLowerCase() || name === "_port_auth"
}

function forwardHeader(key) {
  if (key === "host" || key === "forwarded" || key === "x-real-ip") return false
  for (const p of ["x-forwarded-", "cf-", "x-omb-", "proxy-", "x-original-", "x-rewrite-"]) {
    if (key.startsWith(p)) return false
  }
  return true
}

function computerPath(path) {
  if (path === "/api/shared-computers/connect") return true
  if (!path.startsWith("/api/shared-computers/")) return false
  const rest = path.slice(22), slash = rest.indexOf("/")
  if (slash === -1) return false
  return isUuid(rest.slice(0, slash)) && ["poll", "lease", "result", "disconnect"].includes(rest.slice(slash + 1))
}

const computerSecret = s => typeof s === "string" && /^[0-9a-f]{64}$/.test(s)
const mcpOAuthState = s => typeof s === "string" && s.length >= 16 && s.length <= 256 && /^[A-Za-z0-9._~-]+$/.test(s)
const linkLevel = v => v === "1" || v === "2" || v === "3"

function mcpClientMetadata(origin) {
  if (!bookmark_origin(origin)) return null
  return JSON.stringify({
    client_id: `${origin}${MCP_METADATA}`, client_name: "OpenMausBot", token_endpoint_auth_method: "none",
    response_types: ["code"], grant_types: ["authorization_code", "refresh_token"],
    redirect_uris: [`${origin}${MCP_CALLBACK}`, `http://127.0.0.1${MCP_CALLBACK}`, `http://[::1]${MCP_CALLBACK}`],
  })
}

function desktopBgRoute(r) {
  if (!r.canonical || r.query || r.upgrade) return null
  if (r.fetchSite !== null && r.fetchSite !== "none" && r.fetchSite !== "same-origin") return null
  const exactOrigin = r.origin === r.site
  if (r.method === "GET" && r.computerSecret === null) {
    if ((r.path === SESSION_PATH || r.path === DISCOVERY_PATH) && r.background === "1" && exactOrigin) return "DesktopBackground"
    if ((r.path === SESSION_PATH || r.path === DISCOVERY_PATH) && r.background === null && (exactOrigin || r.origin === null)) return "DesktopStatus"
    return null
  }
  if (!exactOrigin) return null
  if (r.method === "POST" && r.background === "1" && computerPath(r.path)) {
    return r.contentType === "application/json" && !r.contentEncoding && computerSecret(r.computerSecret)
      ? "DesktopBackground" : "Deny"
  }
  return null
}

function botLinkRoute(r, lower, primary, owner) {
  if (r.path === DISCOVERY_PATH && r.method === "GET" && r.canonical && !r.upgrade && !r.contentEncoding &&
      r.origin === null && !r.cookies && !r.authorization && r.computerSecret === null && r.background === "1") {
    return "LinkDiscovery"
  }
  if (lower !== "/api/bot-link" && !lower.startsWith("/api/bot-link/")) return null
  const sameOrigin = r.origin === r.site, read = r.method === "GET"
  if (r.path !== lower || !r.canonicalPath || r.upgrade || r.contentEncoding || r.pageCodes.length ||
      r.computerSecret !== null || (r.origin !== null && !sameOrigin) || (!read && !sameOrigin) ||
      (r.fetchSite !== null && r.fetchSite !== "none" && r.fetchSite !== "same-origin") ||
      (r.background !== null && r.background !== "1")) return "Deny"
  const json = isJsonCt(r.contentType)
  if (r.authorization) {
    if (!phoneBearer(r.authorization) || r.cookies) return "Deny"
    if (r.path === "/api/bot-link/pair" && r.method === "POST" && r.canonical && json) return "LinkInvite"
    if (r.path === "/api/bot-link/sync" && r.method === "POST" && r.canonical && json) return "LinkSync"
    if (r.path === "/api/bot-link/file" && ((r.method === "GET") || (r.method === "PUT" && r.contentType === "application/octet-stream"))) return "LinkFile"
    return "Deny"
  }
  if (r.path === "/api/bot-link/pair" && (owner || !primary) && desktopCookie(r.cookies) &&
      ((r.method === "POST" && r.canonical && json) || r.method === "DELETE")) return "LinkOwner"
  if (r.path === "/api/bot-link/pair" || r.path === "/api/bot-link/file" || r.path === "/api/bot-link/sync") return "Deny"
  return null
}

function classify(req, env, url, io) {
  const cfg = io ?? settings(env)
  if (!configured(cfg)) return "Deny"
  const site = url.origin, primary = site === cfg.setting("PUBLIC_ORIGIN")
  if (!primary && (site !== cfg.setting("BOOKMARK_ORIGIN") || !bookmark_origin(site))) return "Deny"
  let path
  try { path = decodeURIComponent(url.pathname) } catch { return "Deny" }
  const h = req.headers
  const r = {
    site, path, rawPath: url.pathname, query: !!url.search, search: url.search,
    canonical: req.url === site + path, canonicalPath: req.url === site + path + url.search,
    token: url.searchParams.has("_token"), method: req.method, origin: h.get("origin"),
    pageCodes: url.searchParams.getAll("omb_page_code"), mcpStates: url.searchParams.getAll("state"),
    crossSite: h.get("sec-fetch-site") === "cross-site", upgrade: h.has("upgrade"),
    html: waitingPage(req.method, h.has("upgrade"), h.get("accept") || ""),
    contentType: h.get("content-type") || "", cookies: h.get("cookie") || "",
    authorization: h.get("authorization") || "", hasCookie: h.has("cookie"), hasAuth: h.has("authorization"),
    fetchSite: h.get("sec-fetch-site"), fetchMode: h.get("sec-fetch-mode"), fetchDest: h.get("sec-fetch-dest"),
    background: h.get("x-omb-background"), computerSecret: h.get("x-omb-computer-secret"),
    contentEncoding: h.has("content-encoding"),
  }
  let route = computeRoute(r, primary, cfg.setting("OWNER_KEY"), cfg.setting("EXPORT_KEY"), cfg.now() / 1000)
  if (route === "PageGrant" && !primary && io && !r.crossSite && io.desktopSession(r.cookies, false)) return "Desktop"
  if (route === "Visit" && !primary && io && !r.authorization) {
    const bg = desktopBgRoute(r)
    if (bg && io.desktopSession(r.cookies, false)) return bg
  }
  if (route === "Visit" && !primary && !r.authorization && r.method === "GET" &&
      r.path === DISCOVERY_PATH && !r.contentEncoding && desktopBgRoute(r) === "DesktopBackground") return "QuietRead"
  const isQuiet = r.method === "GET" && r.background === "1" && r.canonicalPath && !r.upgrade &&
    !r.contentEncoding && r.computerSecret === null && (r.origin === null || r.origin === r.site) &&
    (r.fetchSite === null || r.fetchSite === "none" || r.fetchSite === "same-origin") && quietReadPath(r.path, r.search)
  if (!isQuiet) return route
  if (route === "Visit" && r.authorization) return "Deny"
  if (route === "Visit" || route === "Desktop") return "QuietRead"
  if (route === "Device" && phoneBearer(r.authorization)) return "QuietRead"
  return route
}

function computeRoute(r, primary, owner, expKey, now) {
  if (r.token || (r.pageCodes.length && r.method !== "GET")) return "Deny"
  const lower = r.path.toLowerCase()
  if (lower === MCP_METADATA) {
    return !primary && r.method === "GET" && r.path === MCP_METADATA && r.canonical && !r.query &&
      !r.upgrade && !r.contentEncoding && r.origin === null && !r.pageCodes.length &&
      (!r.crossSite || (r.fetchMode === "navigate" && r.fetchDest === "document")) ? "McpClientMetadata" : "Deny"
  }
  if (lower === MCP_CALLBACK) {
    const nav = r.crossSite
      ? (r.fetchMode === "navigate" && r.fetchDest === "document")
      : ((r.fetchMode === null || r.fetchMode === "navigate") && (r.fetchDest === null || r.fetchDest === "document"))
    return !primary && r.method === "GET" && r.path === MCP_CALLBACK && r.canonicalPath && r.query &&
      r.search.length <= 4096 && !r.upgrade && !r.contentEncoding && r.origin === null &&
      !r.pageCodes.length && nav && r.mcpStates.length === 1 && mcpOAuthState(r.mcpStates[0])
      ? "McpOAuthCallback" : "Deny"
  }
  const pageRead = (r.method === "GET" || r.method === "HEAD") && !r.upgrade
  if (r.path.startsWith(PAGE_FILES)) {
    return pageRead && pageFilePath(r.rawPath, r.path) && !r.pageCodes.length &&
      (r.origin === null || r.origin === "null" || r.origin === r.site) ? "PageFile" : "Deny"
  }
  const pageGrant = pageRead && !!pageIdOf(r.rawPath) && safeSubpath(r.rawPath, r.path) && !r.authorization &&
    (r.origin === null || r.origin === r.site) &&
    (r.pageCodes.length === 0 ? !!pageCookie(r.cookies) : r.pageCodes.length === 1 && r.method === "GET" && key_shape(r.pageCodes[0]))
  if (r.crossSite) {
    if (!primary && r.path === "/_omb/login" && r.canonicalPath && r.search === "?next=/_omb/android" &&
        r.method === "GET" && !r.upgrade && r.origin === null && !r.hasAuth &&
        r.fetchMode === "navigate" && r.fetchDest === "document") return "Prompt"
    return pageGrant && r.origin === null && r.fetchMode === "navigate" && r.fetchDest === "document" ? "PageGrant" : "Deny"
  }
  if (lower === EXTERNAL_WAKE_PATH) {
    const crossList = (r.fetchSite || "").split(",").some(v => v.trim().toLowerCase() === "cross-site")
    return primary && r.method === "POST" && r.canonical && r.path === EXTERNAL_WAKE_PATH && !r.query &&
      !r.upgrade && !r.contentEncoding && r.origin === null && !r.hasCookie && !r.hasAuth &&
      !crossList && isJsonCt(r.contentType, true) ? "ExternalWake" : "Deny"
  }
  const ownerSession = authorize(owner, r.site, r.cookies, now)
  if (pageGrant && !ownerSession) return "PageGrant"
  if (lower === WAKE_PATH) {
    return r.path === WAKE_PATH && r.canonical && !r.query && !r.upgrade && r.method === "POST" &&
      r.origin === null && !r.cookies && !r.authorization && r.contentType === "application/json" &&
      !r.contentEncoding ? "Wake" : "Deny"
  }
  const bl = botLinkRoute(r, lower, primary, ownerSession)
  if (bl) return bl
  if (!primary && !r.query && !r.upgrade && !r.authorization) {
    if (r.path === "/pair" && r.method === "GET" && r.origin === null) return "PairPage"
    if (r.path === "/api/auth/pair" && r.method === "POST" && r.origin === r.site && isJsonCt(r.contentType)) return "DesktopPair"
  }
  if ((!primary || (!r.query && !r.upgrade && r.origin === null)) && exportAllowed(expKey, r.authorization)) {
    if (!primary) return "Deny"
    if (r.method === "GET" && lower === "/_omb/status") return "Status"
    if (r.method === "GET" && lower.startsWith("/_omb/export/")) return "Export"
    if (r.method === "POST" && lower === "/_omb/pause") return "Pause"
    if (r.method === "POST" && lower === "/_omb/activate") return "Activate"
    return "Deny"
  }
  if (!primary && r.origin === null && !r.cookies && !r.upgrade) {
    if (r.method === "GET" && !r.query && r.path === DISCOVERY_PATH) {
      if (!r.authorization) return "Discovery"
      if (phoneBearer(r.authorization)) return "Device"
    }
    if (!r.authorization && !r.query) {
      if (r.method === "GET" && r.path === "/api/health") return "Identity"
      if (r.method === "POST" && (r.path === "/api/pair" || r.path === "/api/auth/pair") && isJsonCt(r.contentType)) return "Pair"
    }
    if (r.path.startsWith("/api/") && !lower.includes("%") && !lower.includes("\\") && !lower.includes("//") &&
        !lower.split("/").some(p => p === "." || p === "..") && !lower.startsWith("/api/cloud") &&
        !lower.startsWith("/api/pair") && !lower.startsWith("/api/auth/pair") &&
        ["GET", "HEAD", "POST", "PATCH", "PUT", "DELETE"].includes(r.method) &&
        (phoneBearer(r.authorization) || (r.path === "/api/events" && r.method === "GET" && !r.authorization && r.query))) {
      return "Device"
    }
  }
  const read = (r.method === "GET" || r.method === "HEAD" || r.method === "OPTIONS") && !r.upgrade
  if (r.origin !== null ? r.origin !== r.site : !read) return "Deny"
  if (!r.upgrade && !r.hasAuth && !r.contentEncoding) {
    if (r.path === "/_omb/login" && r.canonicalPath) {
      if (r.method === "GET") return "Prompt"
      if (r.method === "POST" && isFormCt(r.contentType)) return "Login"
      return "Deny"
    }
    if (r.canonical && r.path.startsWith("/_omb/passkeys/")) {
      if (r.origin !== r.site || (r.fetchSite !== null && r.fetchSite !== "same-origin")) return "Deny"
      const tail = r.path.slice("/_omb/passkeys/".length), json = isJsonCt(r.contentType, true)
      if (r.method === "POST" && tail === "login/options") return "PasskeyOptions"
      if (r.method === "POST" && tail === "login/verify" && json) return "PasskeyVerify"
      if (r.method === "POST" && tail === "register/options" && ownerSession) return "PasskeyOptions"
      if (r.method === "POST" && tail === "register/verify" && ownerSession && json) return "PasskeyVerify"
      if (r.method === "DELETE" && ownerSession && valid_passkey_id(tail)) return "PasskeyRemove"
      return "Deny"
    }
    if (r.canonical) {
      if (r.method === "GET" && r.path === "/_omb/manage") return ownerSession ? "Manage" : "Prompt"
      if (r.method === "GET" && r.path === "/_omb/ready" && ownerSession) return "Ready"
      if (r.method === "POST" && r.path === "/_omb/manage/settings" && ownerSession && isJsonCt(r.contentType, true)) return "ManageSettings"
      if (r.method === "GET" && r.path === "/_omb/manage/data" && ownerSession) return "ManageData"
      if (r.method === "POST" && r.path === "/_omb/manage/wake" && ownerSession) return "ManageWake"
      if (r.method === "POST" && r.path === "/_omb/logout" && ownerSession) return "Logout"
    }
  }
  if (!primary && r.path === "/_omb/android" && !r.query && !r.upgrade && !r.authorization &&
      (r.method === "GET" || (r.method === "POST" && isFormCt(r.contentType))) && ownerSession) return "Android"
  if (lower.includes("%") || lower.includes("\\") || lower.includes("//") ||
      lower.split("/").some(p => p === "." || p === "..") ||
      ["/_omb", "/api/cloud", "/api/auth/pair"].some(p => lower === p || lower.startsWith(p + "/"))) return "Deny"
  if (ownerSession && !r.authorization.includes("omb_sess_")) return "Visit"
  if (!primary && !r.authorization && !lower.startsWith("/api/pair") && desktopCookie(r.cookies)) {
    return desktopBgRoute(r) ?? "Desktop"
  }
  if (!r.upgrade && r.method === "GET" &&
      ((lower === "/" && !r.query) || (r.html && !r.hasAuth && !lower.startsWith("/api/") && !r.pageCodes.length &&
        (r.fetchMode === "navigate" || !r.cookies.includes(COOKIE))))) return "Prompt"
  return "Deny"
}

const page = (status, body, extra = {}) => new Response(
  '<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><title>Home</title><main><h1>Home</h1>' + body + "</main>",
  { status, headers: {
    "content-type": "text/html;charset=UTF-8", "cache-control": "no-store",
    "referrer-policy": "no-referrer", "x-content-type-options": "nosniff",
    "content-security-policy": "default-src 'none'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
    ...extra,
  } },
)
const denied = () => page(403, "Access denied.")
const wakeReply = status => new Response(null, { status, headers: { "cache-control": "no-store" } })
const ownerPage = (status, body, extra = {}) => new Response(body, { status, headers: {
  "content-type": "text/html;charset=UTF-8", "cache-control": "private, no-store, no-transform",
  "referrer-policy": status === 503 ? "no-referrer" : "same-origin",
  "x-content-type-options": "nosniff", "x-robots-tag": "noindex, nofollow",
  "content-security-policy": owner_csp(status === 200, status === 503), ...extra,
} })

function returnPath(site, value) {
  if (!value?.startsWith("/") || /^\/(?:\/|_omb\/login)/i.test(value) || value.includes("#")) return "/"
  try {
    const target = URL.parse(value, site)
    if (!target || target.origin !== site || target.pathname.startsWith("//")) return "/"
    const path = decodeURIComponent(target.pathname)
    if (/^\/(?:\/|_omb\/login)/i.test(path) || /[\p{Cc}\\]/u.test(decodeURIComponent(value))) return "/"
    if (path.includes("%") || path.startsWith(PAGE_FILES)) return "/"
    for (const name of target.searchParams.keys()) {
      if (/^(?:key|_?token|ticket|omb_page_code|credential|owner_key)$/i.test(name)) return "/"
    }
    return target.pathname + target.search
  } catch { return "/" }
}

function loginTarget(url, form) {
  const values = url.searchParams.getAll("next").concat(form?.getAll("next") ?? [])
  return values.length === 1 ? returnPath(url.origin, values[0]) : "/"
}

const prompt = url => ownerPage(401, login_page(url.pathname === "/_omb/login" ? loginTarget(url) : returnPath(url.origin, url.pathname + url.search)))
function retryPath(req) {
  const url = new URL(req.url), current = url.pathname + url.search, path = returnPath(url.origin, current)
  return path === current ? path : ""
}
const unavailable = () => page(503, 'Home is unavailable. <a href="/">Try again</a>.', { "retry-after": "5" })
const powerUnavailable = (state = "asleep", extra) => Response.json({ error: state, ...extra }, {
  status: 503, headers: { "cache-control": "no-store", "x-omb-cloud-power": state },
})
const waiting = req => waitingPage(req.method, req.headers.has("upgrade"), req.headers.get("accept") || "")
  ? ownerPage(503, waking_page(retryPath(req)), { refresh: "5", "retry-after": "5" }) : unavailable()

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
  for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.length }
  return bytes
}

const settings = env => ({ setting: name => env[name] ?? "", now: () => Date.now() })
const homeStub = env => env.HOME.getByName("home")
const nextWarning = new Map()
function boundedWarning(event, stage) {
  const key = event + ":" + stage, now = Date.now()
  if (now < (nextWarning.get(key) ?? 0)) return
  nextWarning.set(key, now + 60_000)
  console.warn(JSON.stringify({ event, stage }))
}

function verifyWakeReceipt(cfg, body, meta) {
  const homeId = cfg.setting("OMB_CLOUD_MACHINE_ID"), ts = meta.timestamp, nonce = meta.nonce
  if (!/^\d+$/.test(ts)) return null
  const signedAt = Number(ts)
  if (String(signedAt) !== ts || !Number.isSafeInteger(meta.received_at) || meta.received_at < 1 || meta.received_at > MAX_SAFE_MS) return null
  if (Math.abs(Math.floor(meta.received_at / 1000) - signedAt) > 300 || !valid_signing(signedAt, nonce)) return null
  if (meta.machine !== homeId || meta.machine.length < 3 || meta.machine.length > 128 ||
      !/^[A-Za-z0-9][A-Za-z0-9_-]*$/.test(meta.machine) || nonce.length !== 24) return null
  if (!meta.signature.startsWith("v1=")) return null
  const tagStr = meta.signature.slice(3)
  const msg = `omb-power-woke-v1\n${meta.machine}\n${ts}\n${nonce}\n${sha256_hex(body)}`
  if (!hmac_verify_b64url(cfg.setting("OMB_CLOUD_BOOTSTRAP_SECRET"), msg, tagStr)) return null
  let text
  try { text = utf8(body) } catch { return { status: 400 } }
  const notice = parseStrictObject(text, new Set(["v", "wokeAt"]))
  if (!notice || notice.v !== 1 || !Number.isSafeInteger(notice.wokeAt) || notice.wokeAt < 1 || notice.wokeAt > MAX_SAFE_MS) {
    return { status: 400 }
  }
  return { status: 204, homeId, signedAt, wokeAt: notice.wokeAt, receivedAt: meta.received_at, tagBytes: b64url_decode(tagStr) }
}

async function receiveWake(req, env, io) {
  let body
  try { body = await bounded(req.body, 256) } catch { return wakeReply(400) }
  const receivedAt = io ? Number(req.headers.get(WAKE_ARRIVAL)) : Date.now()
  const h = name => req.headers.get("x-omb-cloud-" + name) || ""
  const checked = verifyWakeReceipt(io ?? settings(env), body, {
    machine: h("machine"), timestamp: h("timestamp"), nonce: h("nonce"), signature: h("signature"), received_at: receivedAt,
  })
  if (!checked) return wakeReply(401)
  if (io) return wakeReply(checked.status === 204 ? io.recordWake(checked) : checked.status)
  if (checked.status !== 204) return wakeReply(checked.status)
  const headers = new Headers(req.headers)
  headers.set(WAKE_ARRIVAL, String(receivedAt))
  const signal = AbortSignal.timeout(5000)
  for (let attempt = 0; attempt < 2 && !signal.aborted; attempt++) {
    try {
      const reply = await homeStub(env).fetch(req.url, { method: "POST", headers, body, signal })
      if (reply.status < 500) return reply
      await reply.body?.cancel()
    } catch {}
  }
  console.warn("Home wake receipt storage unavailable")
  return wakeReply(503)
}

function verifyExternalWake(cfg, body, ts, sig) {
  const secret = cfg.setting("CLOUD_GRANT_SECRET"), machine = cfg.setting("OMB_CLOUD_MACHINE_ID")
  if (!isValidSecret(secret) || !machine) return 403
  let payload = null
  if (body.length <= 4096) {
    try {
      const obj = parseStrictObject(utf8(body), new Set(["machineId"]))
      if (obj && typeof obj.machineId === "string") payload = obj
    } catch {}
  }
  if (payload && payload.machineId !== machine) return 403
  if (!/^\d+$/.test(ts)) return 403
  const at = Number(ts), nowSec = Math.trunc(cfg.now() / 1000)
  if (String(at) !== ts || at <= 0 || Math.abs(nowSec - at) > 300) return 403
  if (!sig.startsWith("v1=") || !hmac_verify_b64url(secret, `omb-cloud-wake:v1\n${ts}\n${machine}`, sig.slice(3))) return 403
  return payload ? 200 : 400
}

async function receiveExternalWake(req, env, io) {
  const cfg = io ?? settings(env)
  if (!isValidSecret(cfg.setting("CLOUD_GRANT_SECRET"))) return wakeReply(403)
  let body
  try { body = await bounded(req.body, 4096) } catch { body = new Uint8Array() }
  const timestamp = req.headers.get("x-omb-wake-timestamp") ?? ""
  const signature = req.headers.get("x-omb-wake-signature") ?? ""
  const status = verifyExternalWake(cfg, body, timestamp, signature)
  if (status !== 200) return wakeReply(status)
  if (io) {
    let result
    try { result = await io.externalWake(Number(timestamp)) }
    catch { boundedWarning("external_app_wake", "storage"); return wakeReply(503) }
    if (result !== 200 && result !== 202) return wakeReply(result)
    return Response.json({ ok: true, woke: result === 202 }, { headers: { "cache-control": "no-store" } })
  }
  try {
    return await homeStub(env).fetch(req.url, {
      method: "POST", body, headers: {
        "content-type": "application/json", "x-omb-wake-timestamp": timestamp, "x-omb-wake-signature": signature,
      },
    })
  } catch { boundedWarning("external_app_wake", "controller"); return wakeReply(503) }
}

export default {
  async fetch(req, env) {
    try {
      const url = new URL(req.url)
      if (!req.url.startsWith(url.origin + "/")) return denied()
      const route = classify(req, env, url)
      if (route === "Deny") return denied()
      if (route === "ExternalWake") return await receiveExternalWake(req, env)
      if (route === "Wake") return await receiveWake(req, env)
      if (route === "PairPage") return new Response(pair_page(), { headers: {
        "content-type": "text/html;charset=UTF-8", "cache-control": "private, no-store, no-transform",
        "referrer-policy": "same-origin", "x-content-type-options": "nosniff", "x-robots-tag": "noindex, nofollow",
        "content-security-policy": "default-src 'none'; script-src 'sha256-" + pair_script_hash() + "'; style-src 'sha256-" + android_style_hash() + "'; connect-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'",
      } })
      if (route === "Android") return await android(req, env, url.origin)
      if (route === "Identity") return Response.json({ app: "openmausbot" }, { headers: { "cache-control": "no-store" } })
      if (route === "McpClientMetadata") {
        const body = mcpClientMetadata(url.origin)
        return body ? new Response(body, { headers: {
          "content-type": "application/json; charset=utf-8", "cache-control": "no-store",
          "referrer-policy": "no-referrer", "x-content-type-options": "nosniff", "x-robots-tag": "noindex, nofollow",
        } }) : denied()
      }
      if (route === "Status") return await homeStub(env).fetch("https://status.invalid/")
      if (route === "Export") return await homeStub(env).fetch("https://export.invalid/" + url.pathname.split("/").at(-1))
      if (route === "Pause") return await homeStub(env).fetch("https://pause.invalid/")
      if (route === "Activate") return await homeStub(env).fetch("https://activate.invalid/", { method: "POST", body: await bounded(req.body, 512) })
      if (route === "Login") {
        const form = new URLSearchParams(utf8(await bounded(req.body, 64 * 1024)))
        const cookie = loginOwner(env.OWNER_KEY, url.origin, form.get("key") || "", Date.now() / 1000)
        return cookie ? page(303, "", { location: loginTarget(url, form), "set-cookie": cookie }) : denied()
      }
      if (route === "Prompt") return prompt(url)
      if (route === "Logout") return page(303, "", {
        location: "/", "set-cookie": "__Host-omb-edge=; Max-Age=0; HttpOnly; Secure; SameSite=Lax; Path=/",
      })
      if (route === "Manage") return ownerPage(200, manage_page(env.BOOKMARK_ORIGIN ?? "", url.origin))
      return await homeStub(env).fetch(req)
    } catch { return unavailable() }
  },
  async scheduled(_, env) { await homeStub(env).fetch("https://clock.invalid/") },
}

async function android(req, env, site) {
  let offer
  if (req.method === "POST") {
    try { if (utf8(await bounded(req.body, 32)) !== "create=1") return denied() } catch { return denied() }
    const reply = await homeStub(env).fetch(new Request(site + "/api/auth/pairing", {
      method: "POST", headers: { origin: site, cookie: req.headers.get("cookie"), "content-type": "application/json" },
      body: JSON.stringify({ scopes: ["admin", "client"], ttlMs: 120000, label: "Android" }),
    }))
    if (!reply.ok) return page(reply.status === 503 ? 503 : 403,
      'Open <a href="/">Home</a> and sign in as the owner, then return to create a QR.')
    offer = utf8(await bounded(reply.body, 65536))
  }
  const body = android_page(site, offer)
  if (!body) return unavailable()
  return new Response(body, { headers: {
    "content-type": "text/html;charset=UTF-8", "cache-control": "private, no-store, no-transform",
    "referrer-policy": "same-origin", "x-content-type-options": "nosniff", "x-robots-tag": "noindex, nofollow",
    "content-security-policy": "default-src 'none'; style-src 'sha256-" + android_style_hash() + "'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
  } })
}

function assetKey(req, url) {
  if (req.method !== "GET" || req.url !== url.origin + url.pathname || !immutableAssetPath(url.pathname) ||
      req.headers.has("upgrade") || req.headers.has("range") || req.headers.has("authorization") ||
      typeof caches === "undefined" || !caches.default) return
  return new Request(url.origin + url.pathname)
}

function staticType(key, response) {
  const type = response.headers.get("content-type")?.split(";")[0].trim().toLowerCase()
  return ASSET_TYPES[key.url.split(".").at(-1)].includes(type) ? type : null
}

async function cachedAsset(key) {
  try {
    const response = await caches.default.match(key)
    if (!response) return
    const type = staticType(key, response)
    if (!type || response.status !== 200 || response.headers.has("set-cookie") ||
        response.headers.get("x-omb-static") !== "1") {
      response.body?.cancel().catch(() => {})
      return
    }
    return new Response(response.body, { headers: {
      "content-type": type, "x-content-type-options": "nosniff", "x-robots-tag": "noindex, nofollow",
      "content-security-policy": "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; sandbox",
      "cache-control": "private, max-age=31536000, immutable", "x-omb-edge-cache": "hit",
    } })
  } catch { /* Cache outages must not prevent visits. */ }
}

async function storeAsset(key, response) {
  const h = response.headers, type = staticType(key, response)
  if (response.status !== 200 || !type || !response.body || h.has("set-cookie") ||
      h.has("content-range") || h.has("content-disposition") || h.has("location") ||
      h.has("content-encoding") || overLimit(h, ASSET_LIMIT) ||
      (h.has("vary") && h.get("vary").toLowerCase() !== "accept-encoding")) return
  const dirs = (h.get("cache-control") || "").toLowerCase().split(",").map(s => s.trim())
  if (dirs.some(s => /^(?:private|no-store|no-cache)(?:\s|=|$)/.test(s)) ||
      !dirs.some(s => s === "immutable" || (/^max-age\s*=\s*\d+$/.test(s) && Number(s.split("=")[1]) >= 86400))) return
  const bytes = await bounded(response.clone().body, ASSET_LIMIT)
  await caches.default.put(key, new Response(bytes, { headers: {
    "content-type": type, "cache-control": "public, max-age=31536000, immutable", "x-omb-static": "1",
  } }))
}

async function proxy(req, env, { asset, ctx, native = false, signal, background = false, computerSecret: csec, pageRead = false, botLink = false } = {}) {
  const url = new URL(req.url), headers = new Headers(req.headers)
  for (const key of [...headers.keys()]) {
    if (!forwardHeader(key) || (native && key.startsWith("x-openmausbot-"))) headers.delete(key)
  }
  const cookies = (headers.get("cookie") || "").split(";").filter(v => !privateCookie(v))
  headers.set("cookie", [...cookies, "_port_auth=" + env.BOAT_PORT_AUTH].join("; "))
  headers.set("x-omb-runtime", env.RUNTIME_TOKEN)
  if (background) headers.set("x-omb-background", "1")
  const level = req.headers.get("x-omb-bot-link")
  if (botLink && level && linkLevel(level)) headers.set("x-omb-bot-link", level)
  if (csec) headers.set("x-omb-computer-secret", csec)
  if (pageRead) headers.set(PAGE_ORIGIN_HEADER, url.origin)
  if (headers.has("origin") && !(pageRead && headers.get("origin") === "null")) headers.set("origin", env.BOAT_ORIGIN)
  if (url.origin === env.BOOKMARK_ORIGIN && url.pathname === "/" && req.method === "GET") {
    headers.delete("if-none-match")
    headers.delete("if-modified-since")
  }
  if (asset) headers.set("accept-encoding", "identity")
  const response = await fetch(env.BOAT_ORIGIN + url.pathname + url.search, {
    method: req.method, body: req.body, headers, redirect: "manual", cache: "no-store", signal,
  })
  if (asset) ctx.waitUntil(storeAsset(asset, response).catch(() => {}))
  const out = new Headers(response.headers)
  out.delete("x-omb-edge-cache")
  const location = out.get("location")
  if (botLink && (location || (response.status >= 300 && response.status < 400))) {
    response.body?.cancel().catch(() => {})
    return wakeReply(502)
  }
  if (location) {
    if (/[\u0000-\u0020\u007f\\]/.test(location)) return denied()
    const target = URL.parse(location, req.url)
    if (!target) return denied()
    const authority = /^(?:[a-z][a-z\d+.-]*:)?\/\/[^/?#]*/i.exec(location)?.[0]
    if (authority ? (authority !== target.origin && authority !== "//" + target.host) : /^[a-z][a-z\d+.-]*:/i.test(location)) return denied()
    if (target.searchParams.has("_token") ||
        (target.origin !== url.origin && target.origin !== env.PUBLIC_ORIGIN && target.origin !== env.BOAT_ORIGIN)) return denied()
    out.set("location", url.origin + target.pathname + target.search + target.hash)
  }
  out.delete("set-cookie")
  if (!native) for (const value of response.headers.getAll("set-cookie")) {
    if (!privateCookie(value)) out.append("set-cookie", value)
  }
  out.set("cache-control", "no-store, no-transform")
  return new Response(response.body, { status: response.status, headers: out, webSocket: response.webSocket })
}

async function passiveStream(io, req, streams, options) {
  const abort = new AbortController(), signal = AbortSignal.any([req.signal, abort.signal])
  const release = () => streams.delete(abort)
  streams.add(abort)
  try {
    const response = await proxy(req, io.env, { ...options, signal })
    if (abort.signal.aborted) { response.body?.cancel().catch(() => {}); release(); return powerUnavailable() }
    if (!response.body) { release(); return response }
    const { readable, writable } = new TransformStream()
    const reply = new Response(readable, response)
    response.body.pipeTo(writable, { signal, preventAbort: true })
      .catch(error => abort.signal.aborted ? writable.close() : writable.abort(error))
      .then(release, release)
    return reply
  } catch (error) {
    release()
    if (abort.signal.aborted) return powerUnavailable()
    throw error
  }
}

async function jsonBytes(response, limit) {
  const bytes = await bounded(response.body, limit)
  return response.headers.has("content-encoding") && gzip(bytes)
    ? bounded(new Response(bytes).body.pipeThrough(new DecompressionStream("gzip")), limit) : bytes
}

async function jsonReply(response, limit) {
  const bytes = await jsonBytes(response, limit), headers = new Headers(response.headers)
  if (headers.has("content-encoding")) {
    for (const k of ["content-encoding", "content-length", "etag", "last-modified"]) headers.delete(k)
  }
  return { response: new Response(response.body ? bytes : null, { status: response.status, headers }), bytes }
}

const overLimit = (headers, limit) => {
  const size = headers.get("content-length")
  return size !== null && (!/^\d+$/.test(size) || Number(size) > limit)
}

function capped(limit, onOverflow = () => {}) {
  let total = 0
  return new TransformStream({
    transform(chunk, controller) {
      total += chunk.byteLength
      if (total > limit) { onOverflow(); throw new RangeError("Link body too large") }
      controller.enqueue(chunk)
    },
  })
}

async function devicesShell(response) {
  const headers = new Headers(response.headers)
  let body = response.body
  if (headers.has("content-encoding")) {
    const bytes = await bounded(body, 1024 * 1024)
    body = gzip(bytes) ? new Response(bytes).body.pipeThrough(new DecompressionStream("gzip")) : bytes
  }
  for (const k of ["content-encoding", "content-length", "etag", "last-modified"]) headers.delete(k)
  return new HTMLRewriter().on("head", { element(head) { head.prepend("<script>" + devices_script() + "</script>", { html: true }) } })
    .transform(new Response(body, { headers }))
}

async function filesUsage(bucket, timeoutMs = 3000) {
  if (!bucket) return { available: false }
  let cursor, objectCount = 0, totalBytes = 0, fetched = false
  const deadline = Date.now() + timeoutMs
  try {
    for (let p = 0; p < 5; p++) {
      const remaining = deadline - Date.now()
      if (remaining <= 0) return fetched ? { available: true, objectCount, totalBytes, truncated: true } : { available: false }
      let timer
      const result = await Promise.race([
        bucket.list({ limit: 1000, cursor }),
        new Promise((_, rej) => { timer = setTimeout(() => rej(new Error("timeout")), remaining) }),
      ]).finally(() => clearTimeout(timer))
      fetched = true
      for (const obj of result.objects) { totalBytes += obj.size; objectCount++ }
      if (!result.truncated) return { available: true, objectCount, totalBytes, truncated: false }
      cursor = result.cursor
    }
    return { available: true, objectCount, totalBytes, truncated: true }
  } catch { return fetched ? { available: true, objectCount, totalBytes, truncated: true } : { available: false } }
}

const invalidPair = () => Response.json({ code: "pairing_code_wrong", error: "Open a fresh invitation in Home settings." },
  { status: 401, headers: { "cache-control": "no-store" } })
const linkReply = (status, error = "Link request refused.") => Response.json({ error }, { status, headers: { "cache-control": "no-store" } })
const fileTooLarge = () => linkReply(413, "a file may be at most 100 MB")
const reloadHint = `Reload Home to register this browser again. Home remembers up to ${BROWSER_LIMIT} browser sessions for background reads.`

function canStop(now, expires, alarm) {
  return now >= expires - 85_000 && now < expires - 15_000 && alarm > expires + 30_000
}

function fitsStorage(used, count) {
  const reserve = count * (CHUNK + 4096) + CHUNK
  return Number.isFinite(used) && used >= 0 && used <= STORAGE_LIMIT - reserve
}

function validLabel(value) {
  const name = (value ?? "").trim()
  if ([...name].length > 64 || !/^[\p{L}\p{N} ._()'-]*$/u.test(name)) return null
  return name || "Passkey"
}

function normalizeInvite(value) {
  const trimmed = value.trim()
  if (trimmed.startsWith("omb_pair_")) return key_shape(trimmed.slice(9)) ? trimmed : null
  const code = trimmed.toUpperCase().replace(/[^A-Z0-9]/g, "")
  return code.length === 12 && /^[23456789ABCDEFGHJKLMNPQRSTUVWXYZ]+$/.test(code) ? code : null
}

function parseLinkPairing(body) {
  const p = parseStrictObject(body, new Set(["computer", "name", "kind", "invite"]))
  if (!p || !p.computer || typeof p.computer !== "object" || Array.isArray(p.computer)) return null
  if (Object.keys(p.computer).some(k => k !== "id" && k !== "name")) return null
  const validName = v => typeof v === "string" && v.trim().length >= 1 && v.trim().length <= 120
  const validPeer = v => typeof v === "string" && v.length >= 1 && v.length <= 200
  if (!validPeer(p.computer.id) || !validName(p.computer.name) || !validName(p.name)) return null
  if (p.kind !== undefined && p.kind !== "computer" && p.kind !== "server") return null
  if (p.invite !== undefined && p.invite !== true) return null
  return p
}

function cookieNamespace(cookie, envId) {
  const suffix = envId.replace(/[^A-Za-z0-9]/g, "").slice(0, 12)
  const eq = cookie.indexOf("=")
  if (!cookie.startsWith("omb_session_") || eq <= 12) return false
  const rest = cookie.slice(12, eq), u = rest.indexOf("_")
  if (u <= 0) return false
  const portStr = rest.slice(0, u), port = Number(portStr)
  return /^\d+$/.test(portStr) && port >= 1 && port <= 65535 && String(port) === portStr && rest.slice(u + 1) === suffix
}

function pairedCookieSession(status, body) {
  if (status !== 200) return false
  try {
    const s = JSON.parse(utf8(body))
    return s && s.kind === "session" && s.via === "cookie" && typeof s.id === "string" && s.id.length > 0 &&
      s.owner == null && s.email == null && s.team == null && !s.hosted && s.cloudHome === true && !s.cloudGuest &&
      Array.isArray(s.scopes) && s.scopes.includes("admin") && s.scopes.includes("client")
  } catch { return false }
}

function personalBrowser(body) {
  try {
    const s = JSON.parse(utf8(body))
    return s && s.team == null && s.email == null && (s.hosted == null || s.hosted === false)
  } catch { return false }
}

export class Home {
  constructor(ctx, env) {
    this.ctx = ctx
    this.storage = ctx.storage
    this.env = env
    this.browserStreams = new Set()
    this.eventStreams = new Set()
    this.linkRequests = new Set()
    this.linkPairings = new Set()
    this.busy = false
    this.draining = false
    this.readyUntil = 0
    this.background = 0
    this.lastHumanActivityAt = this.now()
    this.limitResetsInFlight = false
  }

  now() { return Date.now() }
  ms() { return Math.trunc(this.now()) }
  nonce() { return crypto.randomUUID().replaceAll("-", "") }
  setting(name) { return this.env[name] ?? "" }
  read(key) { return this.storage.kv.get(key) }
  write(key, value) { this.storage.kv.put(key, value) }
  delay(ms) { return new Promise(resolve => setTimeout(resolve, ms)) }
  storage_bytes() { return this.storage.sql.databaseSize }
  chunk(key) { return this.storage.kv.get(key) }
  sync() { return this.storage.sync() }
  alarm_time() { return this.storage.getAlarm() }
  external_wake_failed() { console.warn(JSON.stringify({ event: "external_app_wake", status: 503 })) }

  stage(index, bytes) {
    if (index < Number(this.read("committed") ?? 0)) throw new Error("Immutable chunk")
    this.storage.kv.put("chunk/" + index, bytes)
  }

  publish(key, receipt, first, end) {
    this.storage.transactionSync(() => {
      if (this.read(key) !== undefined || first !== Number(this.read("committed") ?? 0)) throw new Error("Immutable pin")
      this.write("committed", String(end))
      this.write(key, receipt)
      this.write("head", receipt)
    })
  }

  confirm_resume(request, accepted) {
    this.storage.transactionSync(() => {
      this.write("lastConfirmedQuickResume", request)
      this.write("resumeAccepted", accepted)
    })
  }

  commit_activation(previous, id, receipt, initialState) {
    this.storage.transactionSync(() => {
      if (previous !== id) {
        this.write("retired/" + previous, "yes")
        this.write("state", initialState)
        this.write("machine", id)
      }
      this.write("activation", receipt)
      this.write("paused", "no")
    })
  }

  async arm(at) {
    await this.storage.setAlarm(at)
    if (await this.storage.getAlarm() !== at) throw new Error("Alarm not confirmed")
  }

  abort_browser_streams() {
    const active = this.browserStreams.size > 0
    for (const a of this.browserStreams) a.abort("asleep")
    this.browserStreams.clear()
    return active
  }

  abort_event_streams() {
    const active = this.eventStreams.size > 0
    for (const a of this.eventStreams) a.abort("asleep")
    this.eventStreams.clear()
    return active
  }

  abort_link_sync() {
    let cancelled = false
    for (const r of this.linkRequests) {
      if (r.sync && !r.abort.signal.aborted) { r.abort.abort("asleep"); cancelled = true }
    }
    return cancelled
  }

  abort_revoked_links() {
    for (const { live, abort } of this.linkRequests) {
      if (live && live() === undefined) abort.abort("revoked")
    }
  }

  async check_passkey(x, y, signature, message) {
    const key = await crypto.subtle.importKey("jwk", { kty: "EC", crv: "P-256", x, y },
      { name: "ECDSA", namedCurve: "P-256" }, false, ["verify"])
    if (signature === undefined && message === undefined) return true
    return crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, key, signature, message)
  }

  pairing_link(value) {
    const url = URL.parse(value)
    if (!url || !["https:", "openmausbot:"].includes(url.protocol)) return null
    return url.searchParams.get("token") ?? url.searchParams.get("code") ?? new URLSearchParams(url.hash.slice(1)).get("code")
  }

  async exchange(url, options, timeout, max) {
    const abort = new AbortController(), timer = setTimeout(() => abort.abort(), timeout)
    try {
      const r = await fetch(url, { ...options, signal: abort.signal, redirect: "manual", cache: "no-store" })
      if (max === 0) { r.body?.cancel().catch(() => {}); return [r.status, new Uint8Array(), []] }
      return [r.status, await bounded(r.body, max), r.headers.getAll("set-cookie")]
    } finally { clearTimeout(timer) }
  }

  async download(url, options, timeout, expected) {
    const abort = new AbortController(), timer = setTimeout(() => abort.abort(), timeout)
    const close = () => { clearTimeout(timer); abort.abort() }
    try {
      const r = await fetch(url, { ...options, signal: abort.signal, redirect: "manual", cache: "no-store" })
      const length = r.headers.get("content-length")
      if (r.status !== 200 || (length !== null && length !== String(expected))) throw new Error("Invalid archive")
      const reader = r.body.getReader({ mode: "byob" })
      return {
        close,
        async take(size) {
          const { value, done } = await reader.readAtLeast(size, new Uint8Array(size))
          return done ? new Uint8Array() : value
        },
      }
    } catch (error) { close(); throw error }
  }

  async call(url, options, until, max) {
    const start = this.ms()
    if (start >= until) throw new Error("deadline")
    const [status, body, cookies] = await this.exchange(url, options, until - start, max)
    const now = this.ms()
    if (now < start || now >= until || body.length > max) throw new Error("deadline")
    return { status, body, cookies }
  }

  async boat(method, path, body, until) {
    const target = path === "/limits" ? path : `/sandboxes/${this.setting("BOAT_MACHINE_ID")}${path}`
    const options = {
      method, headers: { authorization: `Bearer ${this.setting("BOAT_API_KEY")}`, "content-type": "application/json" },
      ...(body !== null ? { body: JSON.stringify(body) } : {}),
    }
    return this.call(`https://boat.dev/api/v1${target}`, options, Math.min(until, this.ms() + 6000),
      method === "POST" && path === "/resume" ? 0 : 256 * 1024)
  }

  async machine(until) {
    const r = await this.boat("GET", "", null, until)
    if (r.status !== 200) throw new Error("boat")
    const raw = boat_inspect(r.body, this.setting("BOAT_MACHINE_ID"), this.setting("BOAT_ORIGIN"))
    if (!raw) throw new Error("boat")
    return JSON.parse(raw)
  }

  async capacity(resume, until) {
    const r = await this.boat("GET", "/limits", null, Math.min(until, this.ms() + 3000))
    if (r.status !== 200 || !boat_included(r.body, this.ms(), resume)) throw new Error("capacity")
  }

  async appReq(reqObj, until) {
    const headers = { "x-omb-runtime": this.setting("RUNTIME_TOKEN") }
    let cookies = `_port_auth=${this.setting("BOAT_PORT_AUTH")}`
    for (const [k, v] of reqObj.headers) {
      if (k === "cookie") cookies += `; ${v}`
      else headers[k] = v
    }
    headers.cookie = cookies
    const options = { method: reqObj.method, headers, ...(reqObj.body ? { body: reqObj.body } : {}) }
    return this.call(`${this.setting("BOAT_ORIGIN")}${reqObj.target}`, options, Math.min(until, this.ms() + 3000), 65536)
  }

  signHome(kind, param) {
    const raw = home_sign(this.setting("OMB_CLOUD_BOOTSTRAP_SECRET"), Math.floor(this.ms() / 1000), this.nonce(), kind, param)
    if (!raw) throw new Error("sign")
    return JSON.parse(raw)
  }

  async healthy(until) {
    try {
      const r = await this.appReq({ method: "GET", target: "/api/health", headers: [["accept", "application/json"]] }, until)
      return home_parse_readiness(r.status, r.body) && this.ms() < until
    } catch { return false }
  }

  async powerWith(prefs, until) {
    const r = await this.appReq(this.signHome("power", String(prefs.idleMinutes)), until)
    const raw = home_parse_power(r.status, r.body)
    if (!raw) throw new Error("power")
    const report = JSON.parse(raw)
    if (Math.abs(report.at - this.ms()) > 30_000 || this.ms() >= until) throw new Error("power")
    return report
  }

  async power(until) { return this.powerWith(this.loadPrefs(), until) }

  async sleepNegotiate(until) {
    const r = await this.appReq(this.signHome("sleep", String(this.loadPrefs().idleMinutes)), until)
    if (r.status === 409 && r.body.length === 0) return null
    const raw = home_parse_sleep(r.status, r.body)
    if (!raw) throw new Error("sleep")
    return JSON.parse(raw)
  }

  counter(key) {
    const raw = this.read(key)
    if (raw === undefined) return 0
    if (!/^\d+$/.test(raw)) throw new Error("counter")
    return Number(raw)
  }

  increment(key) { this.write(key, String(this.counter(key) + 1)) }
  pauseMarker() { const v = this.read("paused"); return v !== undefined && v !== "no" ? v : null }
  paused() { return this.pauseMarker() !== null }

  loadState() {
    const raw = this.read("state")
    return raw ? JSON.parse(raw) : { phase: "Awake", lease: null, waiting_since: null, last_start: null, start_pending: false }
  }
  saveState(s) { this.write("state", JSON.stringify(s)) }
  sleepPlan(s) {
    if (s.phase && typeof s.phase === "object") {
      if (s.phase.Stopping) return [s.phase.Stopping.visits, s.phase.Stopping.wake_at]
      if (s.phase.Asleep) return [s.phase.Asleep.visits, s.phase.Asleep.wake_at]
    }
    return null
  }

  readDeadline(key) {
    const raw = this.read(key)
    if (raw === undefined) return null
    if (!/^-?\d+$/.test(raw)) throw new Error("deadline")
    const v = Number(raw)
    return v > 0 ? v : null
  }
  activeDeadline(until, now, maxMs) {
    if (until === null) return null
    const clamped = Math.min(until, now + maxMs)
    return clamped > now ? clamped : null
  }
  clearDeadline(key) { if (this.readDeadline(key) !== null) this.write(key, "0") }
  reconcileDeadline(key, maxMs) {
    const saved = this.readDeadline(key)
    if (saved === null) return null
    const clamped = this.activeDeadline(saved, this.ms(), maxMs)
    if (clamped !== null) {
      if (clamped !== saved) this.write(key, String(clamped))
      return clamped
    }
    this.write(key, "0")
    return null
  }

  normalizePrefs(p, now) {
    if (![5, 10, 30].includes(p.idleMinutes)) return null
    let hold = p.stayAwakeUntil ?? null
    if (hold !== null) hold = hold > now ? Math.min(hold, now + TWO_HOURS) : null
    return { idleMinutes: p.idleMinutes, stayAwakeUntil: hold }
  }
  storedPrefs() {
    const raw = this.read("powerPrefs/v1")
    return raw ? JSON.parse(raw) : { idleMinutes: 10, stayAwakeUntil: null }
  }
  loadPrefs() {
    const p = this.normalizePrefs(this.storedPrefs(), this.ms())
    if (!p) throw new Error("prefs")
    return p
  }
  reconcilePrefs() {
    const stored = this.storedPrefs(), prefs = this.normalizePrefs(stored, this.ms())
    if (!prefs) throw new Error("prefs")
    if (stored.idleMinutes !== prefs.idleMinutes || stored.stayAwakeUntil !== prefs.stayAwakeUntil) {
      this.write("powerPrefs/v1", JSON.stringify(prefs))
    }
    return prefs
  }

  loadLedger() {
    const raw = this.read("ledger/v1")
    return raw ? JSON.parse(raw) : { since: this.ms(), intervals: [] }
  }
  observeLedger(awake) {
    const ledger = this.loadLedger(), now = this.ms(), cutoff = now - 30 * DAY
    const count = ledger.intervals.length
    const wasOpen = count > 0 && ledger.intervals[count - 1].endMs == null
    while (ledger.intervals.length && ledger.intervals[0].endMs != null && ledger.intervals[0].endMs <= cutoff) {
      ledger.intervals.shift()
    }
    const last = ledger.intervals.at(-1)
    if (last && last.endMs == null) {
      if (!awake) last.endMs = Math.max(now, last.startMs)
    } else if (awake) {
      const prev = last?.endMs ?? ledger.since
      ledger.intervals.push({ startMs: Math.max(now, prev), endMs: null })
      if (ledger.intervals.length > 512) ledger.since = ledger.intervals.shift().endMs
    }
    if (wasOpen !== awake || count !== ledger.intervals.length) this.write("ledger/v1", JSON.stringify(ledger))
  }
  ledgerUsage() {
    const ledger = this.loadLedger(), now = this.ms()
    const dur = days => Math.max(0, Math.min(days * DAY, now - ledger.since))
    const awake = days => {
      const since = now - dur(days)
      return ledger.intervals.reduce((acc, i) => acc + Math.max(0, Math.min(i.endMs ?? now, now) - Math.max(i.startMs, since)), 0)
    }
    const tracked = dur(30), total = awake(30)
    return {
      awakeMs24h: awake(1), awakeMs7d: awake(7), awakeMs30d: total, trackedMs30d: tracked,
      sleepPercent30d: tracked > 0 ? 100 * (tracked - total) / tracked : 0,
      intervals: ledger.intervals.filter(i => i.startMs <= now && (i.endMs == null || i.endMs > now - 30 * DAY)).length,
    }
  }

  pin(key) { const raw = this.read(key); return raw ? JSON.parse(raw) : null }
  archiveUsage() {
    const day = Math.floor(this.ms() / DAY), raw = this.read("archiveBudget")
    const [last, used] = raw ? JSON.parse(raw) : [day, 0]
    return [Math.max(last, day), last < day ? 0 : used]
  }
  archiveBudget(count) {
    const [day, used] = this.archiveUsage()
    if (Math.floor(this.ms() / DAY) < day || used > DAILY_CHUNKS - count || !fitsStorage(this.storage_bytes(), count)) return null
    return [day, used + count]
  }
  runtimeOpts(method, lease, body) {
    const headers = { authorization: `Bearer ${this.setting("RUNTIME_TOKEN")}`, cookie: `_port_auth=${this.setting("BOAT_PORT_AUTH")}` }
    if (body !== null) { headers["content-type"] = "application/json"; return { method, headers, body: JSON.stringify(body) } }
    headers["x-omb-lease"] = lease
    return { method, headers }
  }
  async runtimeCall(method, path, lease, body, until, max) {
    const r = await this.call(`${this.setting("BOAT_ORIGIN")}/_omb/${path}`, this.runtimeOpts(method, lease, body), until, max)
    if (r.status !== 200) throw new Error("runtime")
    return r.body
  }
  readChunk(receipt, n) {
    const key = receipt.first != null ? `chunk/${receipt.first + n}` : `archive/${receipt.lease}/${n}`
    const bytes = this.chunk(key), expected = Math.min(CHUNK, receipt.bytes - n * CHUNK)
    if (!(bytes instanceof Uint8Array) || bytes.length !== expected) throw new Error("chunk")
    return bytes
  }
  verifyStored(receipt) {
    if (receipt.bytes < 1 || receipt.bytes > ARCHIVE_MAX) throw new Error("size")
    const count = Math.ceil(receipt.bytes / CHUNK), h = new Hasher()
    for (let n = 0; n < count; n++) h.update(this.readChunk(receipt, n))
    if (h.finish() !== receipt.sha256) throw new Error("hash")
  }
  async backup(lease, expires) {
    const head = this.pin("head"), generation = (head?.generation ?? 0) + 1
    const first = head?.first != null ? head.first + Math.ceil(head.bytes / CHUNK) : 0
    const resp = await this.runtimeCall("POST", "prepare", lease,
      { lease, generation, parentSha256: head?.sha256 ?? null, expiresAt: expires }, expires - 35_000, 65536)
    const receipt = JSON.parse(utf8(resp))
    if (receipt.lease !== lease || receipt.generation !== generation || receipt.expiresAt !== expires ||
        !Number.isSafeInteger(receipt.bytes) || receipt.bytes < 1 || receipt.bytes > ARCHIVE_MAX) throw new Error("receipt")
    const until = expires - 25_000, start = this.ms(), count = Math.ceil(receipt.bytes / CHUNK)
    if (start >= until) throw new Error("time")
    receipt.first = first
    const budget = this.archiveBudget(count)
    if (!budget) throw new Error("budget")
    this.write("archiveBudget", JSON.stringify(budget))
    const opts = this.runtimeOpts("GET", lease, null)
    opts.headers["accept-encoding"] = "identity"
    const stream = await this.download(`${this.setting("BOAT_ORIGIN")}/_omb/archive`, opts, until - start, receipt.bytes)
    try {
      const h = new Hasher()
      for (let n = 0; n < count; n++) {
        const size = Math.min(CHUNK, receipt.bytes - n * CHUNK), piece = await stream.take(size)
        if (!(piece instanceof Uint8Array) || piece.length !== size) throw new Error("eof")
        h.update(piece)
        this.stage(first + n, piece)
        if ((n + 1) % 16 === 0) {
          await this.sync()
          if (this.ms() >= until || this.storage_bytes() > STORAGE_LIMIT) throw new Error("limit")
        }
      }
      const extra = await stream.take(1)
      if (!(extra instanceof Uint8Array) || extra.length !== 0) throw new Error("trailing")
      if (h.finish() !== receipt.sha256) throw new Error("hash")
    } finally { stream.close() }
    if (this.ms() < start || this.ms() >= until) throw new Error("time")
    await this.sync()
    if (this.storage_bytes() > STORAGE_LIMIT) throw new Error("limit")
    this.verifyStored(receipt)
    await this.frozen(lease)
    const key = `pin/${receipt.generation}`
    if (this.read(key) !== undefined || this.ms() >= receipt.expiresAt) throw new Error("expired")
    const value = JSON.stringify(receipt)
    this.publish(key, value, first, first + count)
    await this.sync()
    if (this.read("head") !== value || this.read(key) !== value) throw new Error("publish")
  }
  async frozen(lease) { await this.runtimeCall("HEAD", "archive", lease, null, this.ms() + 3000, 0) }
  async thaw(lease) {
    const resp = await this.runtimeCall("POST", "thaw", lease, { lease }, this.ms() + 3000, 4096)
    if (JSON.parse(utf8(resp))?.ok !== true) throw new Error("thaw")
  }

  recordWake(w) {
    try {
      const boatId = this.setting("BOAT_MACHINE_ID")
      if (this.paused() || this.read("machine") !== boatId) return 409
      const fp = sha256_b64url(w.tagBytes), raw = this.read("lastHomeWake")
      let recent = []
      if (raw) {
        const prev = JSON.parse(raw)
        if (prev.home_id === w.homeId) {
          if (prev.boat_id === boatId && prev.signed_at >= w.signedAt) return 204
          recent = Array.isArray(prev.recent) ? prev.recent : []
          if (!recent.length) recent.push([prev.signed_at, { LegacyWakeTime: prev.woke_at }])
          if (recent.some(([at, id]) => at === w.signedAt &&
              (id?.SignatureHash ? id.SignatureHash === fp : id?.LegacyWakeTime === w.wokeAt))) return 204
          recent = recent.filter(([at]) => at + 300 >= Math.floor(w.receivedAt / 1000))
          if (recent.length >= 64) return 409
        }
      }
      recent.push([w.signedAt, { SignatureHash: fp }])
      this.write("lastHomeWake", JSON.stringify({
        home_id: w.homeId, boat_id: boatId, signed_at: w.signedAt, woke_at: w.wokeAt, received_at: w.receivedAt, recent,
      }))
      return 204
    } catch { return 503 }
  }

  wakeObservation(boatId) {
    const raw = this.read("lastHomeWake")
    if (!raw) return null
    const r = JSON.parse(raw)
    return r.boat_id === boatId && r.home_id === this.setting("OMB_CLOUD_MACHINE_ID")
      ? { wokeAt: r.woke_at, receivedAt: r.received_at } : null
  }

  async externalWake(signedAt) {
    for (let i = 0; i < 40; i++) {
      if (this.paused()) return 409
      if (!this.busy) break
      await this.delay(50)
    }
    const boatId = this.setting("BOAT_MACHINE_ID"), homeId = this.setting("OMB_CLOUD_MACHINE_ID")
    if (this.paused() || this.read("machine") !== boatId) return 409
    if (this.busy) return 503
    const attempt = { home_id: homeId, boat_id: boatId, signed_at: signedAt, at: this.ms(), accepted: false }
    const prevRaw = this.read("externalWake")
    if (prevRaw) {
      const prev = JSON.parse(prevRaw)
      if (prev.home_id === homeId) {
        const sameBoat = prev.boat_id === boatId
        if (signedAt <= prev.signed_at && prev.signed_at > 0 && Math.abs(Math.trunc(attempt.at / 1000) - prev.signed_at) <= 300) {
          return !sameBoat ? 409 : prev.accepted ? 200 : 503
        }
        if (sameBoat && attempt.at >= prev.at && attempt.at - prev.at < MINUTE) return prev.accepted ? 200 : 503
      }
    }
    this.write("externalWake", JSON.stringify(attempt))
    try {
      const progress = await this.runCycle("External")
      if (this.paused()) return 409
      attempt.accepted = true
      this.write("externalWake", JSON.stringify(attempt))
      return progress === "Started" ? 202 : 200
    } catch {
      if (this.paused()) return 409
      this.external_wake_failed()
      return 503
    }
  }

  async releaseLease(state) {
    if (state.lease) { await this.thaw(state.lease); state.lease = null; this.saveState(state) }
  }

  confirmQuickResume(state, expires) {
    if (!state.phase?.Resuming || expires <= this.ms() || this.counter("lastResumeHttpStatus") !== 200) return
    const req = this.counter("resumeRequests")
    if (req > this.counter("lastConfirmedQuickResume")) {
      this.confirm_resume(String(req), String(this.counter("resumeAccepted") + 1))
    }
  }

  async prepareStop(lease, expires, alarm, visits) {
    await this.backup(lease, expires)
    const m = await this.machine(expires - 20_000)
    if (m.kind !== "ready" || m.expires <= expires) throw new Error("ttl")
    await this.arm(alarm)
    await this.frozen(lease)
    const actual = await this.alarm_time(), current = this.loadState()
    if (current.phase !== "Awake" || actual !== alarm || !canStop(this.ms(), expires, alarm) ||
        visits !== this.counter("visits") || this.paused() || current.lease !== lease) throw new Error("abort")
  }

  async suspend(state, visits, until, cancelledStreams) {
    const start = this.ms()
    let decision = await this.sleepNegotiate(until)
    if (cancelledStreams) {
      for (const d of [100, 250, 500, 1000]) {
        if (decision) break
        await this.delay(d)
        if (this.ms() + 3000 >= until || visits !== this.counter("visits") || this.paused()) return
        decision = await this.sleepNegotiate(until)
      }
      if (!decision) return
    }
    if (!decision) throw new Error("sleep")
    if (!decision.consent) return
    const wakeAt = decision.nextDueAt != null ? decision.nextDueAt - COLD_WAKE_MS : null
    const alarm = wakeAt ?? start + DAY, expires = start + 85_000
    if (!canStop(this.ms(), expires, alarm) || visits !== this.counter("visits") || this.paused()) return
    const lease = this.nonce()
    state.lease = lease
    this.saveState(state)
    try { await this.prepareStop(lease, expires, alarm, visits) }
    catch {
      await this.releaseLease(state)
      await this.arm(this.ms() + MINUTE)
      return
    }
    this.observeLedger(false)
    this.clearDeadline("limitResetFence")
    state.phase = { Stopping: { visits, wake_at: wakeAt, issued: this.ms() } }
    this.saveState(state)
    this.increment("stopRequests")
    await this.boat("POST", "/stop", null, this.ms() + 6000).catch(() => {})
    await this.arm(this.ms() + 5000)
  }

  async check(state, until, trigger) {
    const visits = this.counter("visits"), m = await this.machine(until)
    let expiry
    if (m.kind === "off") {
      this.observeLedger(false)
      if (trigger === "Poll") return "Waiting"
      if (trigger !== "External") {
        const plan = this.sleepPlan(state)
        if (plan) {
          if (plan[0] === visits && (plan[1] === null || plan[1] > this.ms())) {
            state.phase = { Asleep: { visits, wake_at: plan[1] } }
            state.waiting_since = null
            this.saveState(state)
            await this.arm(plan[1] ?? this.ms() + DAY)
            return "Waiting"
          }
        } else if (trigger === "Scheduled" && !state.phase?.Resuming) return "Waiting"
      }
      if (state.phase?.Resuming) {
        const r = state.phase.Resuming
        if (m.stoppedAt < r.stopped_at) throw new Error("clock")
        if (m.stoppedAt === r.stopped_at) {
          let wait
          if (this.ms() - (r.attempted_at ?? 0) < 90_000) wait = true
          else {
            if (r.observed_at == null) r.observed_at = this.ms()
            this.saveState(state)
            wait = this.ms() - r.observed_at < 5000
          }
          if (wait) {
            if (trigger === "External" && ![200, 202].includes(this.counter("lastResumeHttpStatus"))) throw new Error("wait")
            return "Waiting"
          }
        }
      }
      await this.capacity(true, until)
      if (this.ms() + 1000 >= until || this.paused()) throw new Error("paused")
      state.last_start = null
      state.start_pending = false
      state.phase = { Resuming: { stopped_at: m.stoppedAt, attempted_at: this.ms(), observed_at: null } }
      this.saveState(state)
      this.write("lastResumeHttpStatus", "0")
      this.increment("resumeRequests")
      const r = await this.boat("POST", "/resume", { ttlSeconds: TTL_SECONDS }, until)
      this.write("lastResumeHttpStatus", String(r.status))
      if (r.status === 202) this.increment("resumeAccepted")
      else if (r.status === 200) {
        try {
          const check = await this.machine(until)
          if (check.kind === "ready") this.confirmQuickResume(state, check.expires)
        } catch {}
      }
      if ([400, 401, 402, 403, 404, 429].includes(r.status)) {
        state.phase = { Resuming: { stopped_at: m.stoppedAt, attempted_at: 0, observed_at: 0 } }
        this.saveState(state)
        throw new Error("refused")
      }
      if (r.status === 200 || r.status === 202) return "Started"
      if (trigger === "External") throw new Error("failed")
      return "Waiting"
    }
    if (m.kind === "stopping") {
      this.observeLedger(false)
      if (trigger === "External") throw new Error("stopping")
      return "Waiting"
    }
    if (m.kind === "starting") return "Waiting"
    this.confirmQuickResume(state, m.expires)
    expiry = m.expires
    if (state.phase?.Stopping && this.ms() - state.phase.Stopping.issued < 90_000) {
      if (trigger === "External") throw new Error("stopping")
      return "Waiting"
    }
    if (this.paused()) throw new Error("paused")
    if (expiry < this.ms() + 420_000) {
      await this.capacity(false, until)
      if (this.paused()) throw new Error("paused")
      await this.boat("PATCH", "", { ttlSeconds: TTL_SECONDS, extendOnly: true }, until).catch(() => {})
      const check = await this.machine(until)
      if (check.kind !== "ready" || check.expires < this.ms() + 780_000) throw new Error("extend")
    }
    let released = false
    try { await this.releaseLease(state); released = true } catch {}
    if (released && await this.healthy(until)) {
      const prefs = this.reconcilePrefs(), power = await this.powerWith(prefs, until)
      if (this.paused() || (trigger === "Poll" && power.sleeping)) return "Waiting"
      this.observeLedger(true)
      const active = state.phase === "Awake"
      state.phase = "Awake"
      state.waiting_since = null
      state.last_start = null
      state.start_pending = false
      this.saveState(state)
      if (!active) {
        this.lastHumanActivityAt = this.ms()
        this.clearDeadline("limitResetNext")
        this.clearDeadline("limitResetFence")
      }
      const curPrefs = this.loadPrefs()
      if (!active || trigger !== "Scheduled" || power.sleeping || visits !== this.counter("visits") ||
          this.paused() || this.ms() >= until || prefs.stayAwakeUntil !== null ||
          curPrefs.idleMinutes !== prefs.idleMinutes || curPrefs.stayAwakeUntil !== prefs.stayAwakeUntil) return "Ready"
      if (!this.limitResetsInFlight) {
        const fence = this.reconcileDeadline("limitResetFence", LIMIT_RESET_FENCE_MS)
        if (fence !== null) { await this.arm(fence); return "Ready" }
      }
      if (!power.idle && this.ms() - this.lastHumanActivityAt >= prefs.idleMinutes * MINUTE &&
          !power.busy.some(code => ACTIVE_WORK.includes(code)) && this.abort_browser_streams()) {
        this.write("browserStreamQuiesced", "yes")
        await this.arm(this.ms() + 130_000)
        return "Ready"
      }
      const bg = this.background !== 0
      if ((power.idle || (bg && power.busy.length === 1 && power.busy[0] === "maintenance")) && this.archiveBudget(1)) {
        this.draining = true
        const cSync = this.abort_link_sync(), cEvents = this.abort_event_streams()
        if (bg) {
          if (!await this.drainBackground(visits, until)) return "Ready"
          const fresh = await this.power(until)
          if (!fresh.idle || fresh.sleeping || visits !== this.counter("visits") || this.paused() || this.ms() >= until) return "Ready"
        }
        const fence = this.reconcileDeadline("limitResetFence", LIMIT_RESET_FENCE_MS)
        if (fence !== null) { await this.arm(fence); return "Ready" }
        await this.suspend(state, visits, until, cSync || cEvents)
        return "Waiting"
      }
      return "Ready"
    }
    const retryAfter = state.start_pending ? RUNTIME_START_MS : MINUTE
    if (!this.paused() && (state.last_start == null || this.ms() - state.last_start >= retryAfter)) {
      state.last_start = this.ms()
      state.start_pending = true
      this.saveState(state)
      await this.sync()
      if (this.paused()) { state.start_pending = false; state.last_start = null; this.saveState(state); throw new Error("paused") }
      let reply = null
      try { reply = await this.boat("POST", "/commands", { command: "/home/user/omb/bin/omb-runtime start", detached: true }, until) }
      catch { if (trigger === "External") throw new Error("cmd") }
      if (reply && [400, 401, 402, 403, 404, 409, 429].includes(reply.status)) {
        state.start_pending = false
        this.saveState(state)
      }
      if (trigger === "External") {
        if (reply && reply.status >= 200 && reply.status < 300) return "Started"
        throw new Error("cmd")
      }
    } else if (trigger === "External") throw new Error("throttled")
    return "Waiting"
  }

  async drainBackground(visits, until) {
    const end = Math.min(this.ms() + BACKGROUND_DRAIN_MS, until - 3000)
    while (true) {
      if (this.ms() >= end || this.paused() || visits !== this.counter("visits")) return false
      if (this.background === 0) return true
      await this.delay(100)
    }
  }

  async reconcile(trigger) {
    const state = this.loadState(), now = this.ms()
    if (trigger !== "External" && state.phase?.Asleep &&
        state.phase.Asleep.visits === this.counter("visits") &&
        (state.phase.Asleep.wake_at === null || state.phase.Asleep.wake_at > now)) {
      await this.arm(state.phase.Asleep.wake_at ?? now + DAY)
      return "Waiting"
    }
    if (state.waiting_since == null) state.waiting_since = now
    const since = state.waiting_since, expired = now < since || now >= since + COLD_WAKE_MS
    if (expired && trigger === "Poll") return "Waiting"
    if (expired && trigger !== "Scheduled") state.waiting_since = now
    if (trigger !== "Poll") { this.saveState(state); await this.arm(now + MINUTE) }
    if (expired && trigger === "Visit") throw new Error("expired")
    let until = expired ? now + 15_000 : Math.min(now + 15_000, since + COLD_WAKE_MS)
    if (trigger === "Scheduled" && this.background !== 0) until += BACKGROUND_DRAIN_MS
    const progress = await this.check(state, until, trigger), ready = progress === "Ready"
    if (!ready && (state.phase?.Asleep || state.waiting_since == null)) return progress
    if (this.ms() >= until || this.ms() < now) throw new Error("clock")
    if (trigger === "Poll" && ready) await this.arm(this.ms() + MINUTE)
    else if (!ready && !expired && (trigger !== "Poll" || await this.alarm_time() == null)) await this.arm(this.ms() + 5000)
    return progress
  }

  async runCycle(trigger) {
    this.busy = true
    this.readyUntil = 0
    try { return await this.reconcile(trigger) }
    finally { this.draining = false; this.busy = false }
  }

  humanActivity() {
    this.lastHumanActivityAt = this.ms()
    if (this.read("browserStreamQuiesced") === "yes") this.write("browserStreamQuiesced", "no")
  }

  ownerPhase(state) {
    if (this.paused()) return "paused"
    if (this.read("machine") === undefined) return "asleep"
    if (state.phase?.Asleep) return "asleep"
    if (state.phase?.Stopping) return "stopping"
    if (state.phase?.Resuming) return "starting"
    if (this.draining || state.lease != null) return "stopping"
    if (state.start_pending || state.waiting_since != null) return "starting"
    return "awake"
  }

  streamAvailable(browser) {
    return this.ownerPhase(this.loadState()) === "awake" &&
      this.read("machine") === this.setting("BOAT_MACHINE_ID") &&
      (!browser || this.read("browserStreamQuiesced") !== "yes")
  }

  async cycle(visit) {
    if (!configured(this)) throw new Error("config")
    const marker = this.read("paused")
    if (marker !== undefined && marker !== "no") {
      if (!visit && isPauseId(marker)) return false
      throw new Error("paused")
    }
    const id = this.setting("BOAT_MACHINE_ID"), saved = this.read("machine")
    if (saved !== undefined && saved !== id) throw new Error("machine")
    if (saved === undefined) { if (visit) this.write("machine", id); else return false }
    if (visit) {
      this.increment("visits")
      for (let i = 0; i < 40 && this.busy; i++) await this.delay(50)
      const rem = this.readyUntil - this.ms()
      if (!this.busy && rem >= 1 && rem <= 10_000) return true
    }
    if (this.paused() || this.busy) return false
    const result = await this.runCycle(visit ? "Visit" : "Scheduled")
    if (this.paused()) throw new Error("paused")
    const ready = result === "Ready"
    if (ready) this.readyUntil = this.ms() + 10_000
    return ready
  }

  backgroundAvailable(quietRead) {
    if (this.paused() || this.read("machine") !== this.setting("BOAT_MACHINE_ID")) return false
    const s = this.loadState(), awake = s.phase === "Awake" && s.lease == null && !s.start_pending
    if (awake && quietRead && this.busy) throw new Error("busy")
    return awake
  }

  beginPageRead() {
    if (this.busy || this.draining || !this.backgroundAvailable(false)) return false
    this.background++
    return true
  }

  async beginMcpCallback() {
    for (let i = 0; i < 40; i++) {
      if (this.draining || !this.backgroundAvailable(false)) return false
      if (!this.busy) { this.background++; return true }
      await this.delay(50)
    }
    if (this.busy || this.draining || !this.backgroundAvailable(false)) return false
    this.background++
    return true
  }

  async beginBackground(path, quietRead) {
    if (path.endsWith("/lease") || path.endsWith("/result")) {
      const until = this.ms() + 2000
      while (this.draining && this.backgroundAvailable(quietRead) && this.ms() < until) await this.delay(50)
    }
    if (this.draining || !this.backgroundAvailable(quietRead)) return false
    const until = this.ms() + 3000
    let m
    try { m = await this.machine(until) } catch { throw "provider" }
    if (m.kind !== "ready" || m.expires <= this.ms() || this.draining || !this.backgroundAvailable(quietRead)) return false
    let p
    try { p = await this.power(until) } catch { throw "power" }
    if (p.sleeping || this.draining || !this.backgroundAvailable(quietRead)) return false
    this.background++
    return true
  }

  linkAvailable() { return !this.draining && this.backgroundAvailable(false) }

  async beginLimitResets() {
    if (this.draining || !this.backgroundAvailable(true)) return "asleep"
    const now = this.ms()
    if (this.limitResetsInFlight ||
        this.activeDeadline(this.readDeadline("limitResetFence"), now, LIMIT_RESET_FENCE_MS) !== null ||
        this.reconcileDeadline("limitResetNext", LIMIT_RESET_POLL_MS) !== null) return "unconfirmed"
    this.limitResetsInFlight = true
    let handedOff = false
    try {
      const until = now + 3000
      let m
      try { m = await this.machine(until) } catch { throw "provider" }
      if (m.kind !== "ready" || m.expires <= this.ms() || this.draining || !this.backgroundAvailable(true)) return "asleep"
      let p
      try { p = await this.power(until) } catch { throw "power" }
      if (p.sleeping || this.draining || !this.backgroundAvailable(true)) return "asleep"
      const cur = this.ms()
      if (p.idle || this.activeDeadline(this.readDeadline("limitResetFence"), cur, LIMIT_RESET_FENCE_MS) !== null ||
          this.reconcileDeadline("limitResetNext", LIMIT_RESET_POLL_MS) !== null) return "unconfirmed"
      this.write("limitResetNext", String(cur + LIMIT_RESET_POLL_MS))
      this.write("limitResetFence", String(cur + LIMIT_RESET_FENCE_MS))
      handedOff = true
      this.background++
      return "ready"
    } finally { if (!handedOff) this.limitResetsInFlight = false }
  }

  finishLimitResets(completed) {
    this.limitResetsInFlight = false
    if (this.background > 0) this.background--
    if (completed) return this.clearDeadline("limitResetFence")
    if (!this.paused() && this.loadState().phase === "Awake") {
      this.write("limitResetFence", String(this.ms() + LIMIT_RESET_FENCE_MS))
    }
  }

  pauseController() {
    this.readyUntil = 0
    this.abort_link_sync()
    this.abort_event_streams()
    this.abort_browser_streams()
    this.observeLedger(false)
    if (this.busy || this.background !== 0) { this.write("paused", "draining"); return null }
    const id = this.nonce()
    this.write("paused", id)
    return id
  }

  validateActivation(req) {
    const head = this.pin("head")
    if (!head || !isPauseId(req.pauseId) || req.boatMachineId !== this.setting("BOAT_MACHINE_ID") ||
        this.read(`retired/${req.boatMachineId}`) !== undefined || head.generation !== req.generation ||
        head.sha256 !== req.sha256 || (req.bytes != null && req.bytes !== head.bytes) ||
        this.read("head") !== this.read(`pin/${req.generation}`)) throw new Error("invalid")
  }

  async activateController(body) {
    const req = parseStrictObject(body, new Set(["generation", "sha256", "boatMachineId", "bytes", "pauseId"]))
    if (!req || !Number.isSafeInteger(req.generation) || req.generation < 0 ||
        typeof req.sha256 !== "string" || typeof req.boatMachineId !== "string" || typeof req.pauseId !== "string" ||
        (req.bytes !== undefined && req.bytes !== null && (!Number.isSafeInteger(req.bytes) || req.bytes < 0))) {
      throw new Error("invalid")
    }
    const normalized = {
      generation: req.generation, sha256: req.sha256, boatMachineId: req.boatMachineId,
      bytes: req.bytes ?? null, pauseId: req.pauseId,
    }
    this.validateActivation(normalized)
    const id = normalized.boatMachineId, previous = this.read("machine"), pause = this.read("paused")
    if (!previous || !pause || this.busy) throw new Error("state")
    const receipt = JSON.stringify(normalized), last = this.read("activation")
    const reply = JSON.stringify({ paused: false, boatMachineId: id })
    if (pause === "no") {
      if (previous === id && last === receipt) return reply
      throw new Error("mismatch")
    }
    if (normalized.pauseId !== pause) throw new Error("pause")
    this.busy = true
    try { await this.arm(this.ms() + 1000) } finally { this.busy = false }
    this.validateActivation(normalized)
    if (this.read("paused") !== pause || this.read("machine") !== previous || this.read("activation") !== last) {
      throw new Error("raced")
    }
    const initial = JSON.stringify({ phase: "Awake", lease: null, waiting_since: null, last_start: null, start_pending: false })
    this.observeLedger(false)
    if (previous !== id) { this.clearDeadline("limitResetNext"); this.clearDeadline("limitResetFence") }
    this.commit_activation(previous, id, receipt, initial)
    return reply
  }

  async readinessCheck() {
    const state = this.loadState(), phase = this.ownerPhase(state)
    let ready = false
    if (!this.busy && !this.paused() && this.read("machine") === this.setting("BOAT_MACHINE_ID")) {
      if (phase === "starting" && state.waiting_since != null) {
        ready = (await this.runCycle("Poll")) === "Ready"
        if (ready && !this.paused()) this.readyUntil = this.ms() + 10_000
      } else if (phase === "awake") {
        const rem = this.readyUntil - this.ms()
        ready = rem >= 1 && rem <= 10_000
        if (!ready && await this.beginBackground("/_omb/ready", true)) {
          try { ready = await this.healthy(this.ms() + 3000) } finally { this.background-- }
        }
      }
    }
    const nowPhase = this.ownerPhase(this.loadState())
    return { ready: ready && nowPhase === "awake", phase: nowPhase }
  }

  updateSettings(body) {
    if (this.paused() || this.draining || this.loadState().phase?.Stopping ||
        (this.read("machine") !== undefined && this.read("machine") !== this.setting("BOAT_MACHINE_ID"))) return 409
    const up = parseStrictObject(body, new Set(["idleMinutes", "stayAwakeMinutes"]))
    if (!up || (up.idleMinutes === undefined && up.stayAwakeMinutes === undefined)) return 400
    const next = { ...this.loadPrefs() }, now = this.ms()
    if (up.idleMinutes !== undefined) {
      if (!Number.isSafeInteger(up.idleMinutes) || ![5, 10, 30].includes(up.idleMinutes)) return 400
      next.idleMinutes = up.idleMinutes
    }
    if (up.stayAwakeMinutes !== undefined) {
      if (!Number.isSafeInteger(up.stayAwakeMinutes) || ![0, 120].includes(up.stayAwakeMinutes)) return 400
      next.stayAwakeUntil = up.stayAwakeMinutes === 0 ? null : now + TWO_HOURS
    }
    const normalized = this.normalizePrefs(next, now)
    if (!normalized) return 400
    this.write("powerPrefs/v1", JSON.stringify(normalized))
    this.humanActivity()
    return 204
  }

  async liveHome() {
    if (!this.beginPageRead()) throw new Error("unavailable")
    try {
      const until = this.ms() + 4000
      const check = () => { if (this.ms() >= until || !this.linkAvailable()) throw new Error("closed") }
      const m = await this.machine(until)
      if (m.kind !== "ready" || m.expires <= this.ms()) return { status: "asleep" }
      check()
      const power = await this.power(until)
      if (power.sleeping) return { status: "asleep" }
      check()
      const hr = await this.appReq(this.signHome("health"), until)
      const hRaw = home_parse_health(hr.status, hr.body)
      if (!hRaw) throw new Error("health")
      const health = JSON.parse(hRaw)
      check()
      const br = await this.appReq(this.signHome("box"), until)
      const bRaw = home_parse_box(br.status, br.body)
      if (!bRaw) throw new Error("box")
      const iso = JSON.parse(bRaw)
      check()
      const reasons = [...ACTIVE_WORK, ...OTHER_REASONS].filter(code => power.busy.includes(code))
      return {
        status: "awake", disk: health.disk, clock: health.clock, box: iso.box, checks: iso.checks, seccomp: iso.seccomp,
        power: { idle: power.idle, busy: power.busy.length, reasons, nextDueAt: power.nextDueAt },
      }
    } finally { this.background-- }
  }

  report(owner) {
    const cfg = this.setting("BOAT_MACHINE_ID"), marker = this.pauseMarker(), paused = marker !== null
    const head = this.pin("head"), saved = this.read("machine")
    let machine
    if (saved !== undefined && (paused || saved === cfg)) machine = saved
    else if (saved === undefined && head === null) machine = cfg
    else throw new Error("machine")
    const state = this.loadState(), plan = this.sleepPlan(state)
    const status = {
      boatMachineId: machine, resumeRequests: this.counter("resumeRequests"),
      resumeAccepted: this.counter("resumeAccepted"), stopRequests: this.counter("stopRequests"),
      paused, generation: head?.generation ?? 0, wakeAt: plan ? plan[1] : null,
    }
    const homeWake = this.wakeObservation(machine)
    const extRaw = this.read("externalWake")
    let extWake = null
    if (extRaw) {
      const a = JSON.parse(extRaw)
      if (a.boat_id === machine && a.home_id === this.setting("OMB_CLOUD_MACHINE_ID")) extWake = a.at
    }
    if (owner || homeWake !== null) status.lastHomeWake = homeWake
    if (owner || extWake !== null) status.lastExternalWake = extWake
    if (owner) {
      status.powerPrefs = this.loadPrefs()
      status.usage = this.ledgerUsage()
      status.phase = this.ownerPhase(state)
      status.archiveBytes = head?.bytes ?? null
      status.storageBytes = this.storage_bytes()
      status.archiveBudget = { used: this.archiveUsage()[1], limit: DAILY_CHUNKS }
      status.grants = this.activeGrantCounts()
      return status
    }
    let lastActivation = null
    if (!paused && machine === cfg && head !== null) {
      const rawAct = this.read("activation")
      if (rawAct) {
        const a = JSON.parse(rawAct)
        if (a.boatMachineId === machine && a.pauseId != null) {
          lastActivation = { generation: a.generation, sha256: a.sha256, boatMachineId: a.boatMachineId, pauseId: a.pauseId }
        }
      }
    }
    const lastStatus = this.counter("lastResumeHttpStatus")
    status.lastActivation = lastActivation
    status.lastResumeHttpStatus = lastStatus !== 0 ? lastStatus : null
    if (marker && isPauseId(marker)) status.pauseId = marker
    return status
  }

  phoneTag(purpose, value) {
    return hmac_b64url(this.setting("OWNER_KEY"),
      ["omb-phone-v1", this.setting("BOOKMARK_ORIGIN"), this.setting("BOAT_MACHINE_ID"), purpose, value, ""].join("\0"))
  }
  readPhone() {
    const scope = this.phoneTag("scope", "v1"), raw = this.read("phone/v1")
    const r = raw ? JSON.parse(raw) : {}
    if (r.scope !== scope) {
      return { scope, invites: [], devices: [], retries: [], tickets: [], discovery: null, browsers: [], browser_revision: 0 }
    }
    const now = this.ms()
    for (const k of ["invites", "devices", "retries", "tickets", "browsers"]) {
      r[k] = (r[k] ?? []).filter(g => g.until > now)
    }
    r.browser_revision = r.browser_revision ?? 0
    return r
  }
  savePhone(r) { this.write("phone/v1", JSON.stringify(r)) }
  addGrant(list, limit, id, digest, until, desktop) {
    list.push({ id, digest, until, ...(desktop !== undefined ? { desktop } : {}) })
    if (list.length > limit) list.shift()
  }
  removePhoneDevice(r, id) {
    for (const k of ["devices", "retries", "tickets"]) r[k] = r[k].filter(g => g.id !== id)
  }

  desktopSession(cookies, revoke) {
    const pair = desktopCookie(cookies)
    if (!pair) return null
    const r = this.readPhone(), g = r.devices.find(x => x.digest === this.phoneTag("desktop", pair))
    if (!g) return null
    if (revoke) { this.removePhoneDevice(r, g.id); this.savePhone(r) }
    return pair
  }

  phoneOffer(response, descriptor) {
    const offer = JSON.parse(response)
    if (!isId(offer.id, 80) || !Number.isSafeInteger(offer.expiresAt) || offer.expiresAt <= this.ms()) throw new Error("offer")
    const r = this.readPhone()
    try {
      const d = JSON.parse(descriptor)
      if (d && isId(d.environmentId, 80) && typeof d.version === "string" && d.version.length <= 100 &&
          d.capabilities?.remoteSessions === true && d.capabilities?.cloudHome === true &&
          typeof d.capabilities?.jobs === "boolean" && d.capabilities?.selfUpdate === "operator") {
        r.discovery = {
          environmentId: d.environmentId, version: d.version,
          capabilities: { remoteSessions: true, jobs: d.capabilities.jobs, cloudHome: true, selfUpdate: "operator" },
        }
      }
    } catch {}
    const until = Math.min(offer.expiresAt, this.ms() + DAY)
    for (const val of [offer.code, offer.credential]) {
      const norm = normalizeInvite(String(val ?? ""))
      if (!norm) throw new Error("invite")
      this.addGrant(r.invites, 32, offer.id, this.phoneTag("offer", norm), until)
    }
    this.savePhone(r)
  }

  phonePair(path, body, response, cookie) {
    const desktop = cookie !== undefined
    let input
    try { input = JSON.parse(body) } catch { return false }
    if (!input || input.browser === true || Boolean(input.cookie) !== desktop || (desktop && path !== "/api/auth/pair")) return false
    let secret = path === "/api/pair" ? (input.credential ?? input.code) : path === "/api/auth/pair" ? input.code : null
    const rawRetry = path === "/api/pair" ? input.pairRequestId : input.attemptId
    if (typeof secret !== "string") return false
    if (secret.includes("://")) { secret = this.pairing_link(secret.trim()); if (!secret) return false }
    const code = normalizeInvite(secret)
    if (!code) return false
    const attempt = typeof rawRetry === "string" && rawRetry.length >= 8 && rawRetry.length <= 64 && isId(rawRetry, 64) ? rawRetry : null
    const r = this.readPhone(), inviteKey = this.phoneTag("offer", code)
    const retryKey = attempt ? this.phoneTag(desktop ? "desktop-retry" : "retry", `${path}\n${code}\n${attempt}`) : null
    const original = r.invites.find(g => g.digest === inviteKey)?.id ?? null
    const replay = retryKey ? r.retries.find(g => g.digest === retryKey)?.id ?? null : null
    if (!original && !replay) return false
    if (response === undefined) return true
    const pair = JSON.parse(response), device = path === "/api/pair" ? pair.device : pair.session
    if (!device || !isId(device.id, 80)) return false
    let digest
    if (desktop && !pair.token && Number.isSafeInteger(device.expiresAt)) {
      const reqCookie = home_parse_session_cookie(cookie)
      const dc = reqCookie && desktopCookie(reqCookie)
      if (!dc) return false
      digest = this.phoneTag("desktop", dc)
    } else if (!desktop && typeof pair.token === "string" && pair.token.startsWith("omb_sess_") && key_shape(pair.token.slice(9))) {
      digest = this.phoneTag("device", pair.token.slice(9))
    } else return false
    const until = Math.min(device.expiresAt ?? this.ms() + 30 * DAY, this.ms() + 30 * DAY)
    if (until <= this.ms()) return false
    if (original) {
      r.invites = r.invites.filter(g => g.id !== original)
      this.addGrant(r.devices, 32, device.id, digest, until, desktop)
      if (retryKey) this.addGrant(r.retries, 32, device.id, retryKey, this.ms() + MINUTE)
      this.savePhone(r)
      return true
    }
    return replay === device.id && r.devices.find(g => g.digest === digest)?.id === replay
  }

  phoneDevice(auth, ticket) {
    const r = this.readPhone(), secret = phoneBearer(auth)
    if (secret) return ticket === undefined && r.devices.some(g => g.digest === this.phoneTag("device", secret))
    if (!ticket || auth || ticket.length !== 41 || !ticket.startsWith("omb_tick_")) return false
    const key = this.phoneTag("ticket", ticket), found = r.tickets.find(g => g.digest === key)
    if (!found || !r.devices.some(g => g.id === found.id)) return false
    r.tickets = r.tickets.filter(g => g.digest !== key)
    this.savePhone(r)
    return true
  }

  phoneTicket(auth, response) {
    const r = this.readPhone(), token = phoneBearer(auth)
    const dev = token && r.devices.find(g => g.digest === this.phoneTag("device", token))
    if (!dev) throw new Error("device")
    const t = JSON.parse(response)
    this.addGrant(r.tickets, 64, dev.id, this.phoneTag("ticket", t.ticket), Math.min(t.expiresAt, this.ms() + 5 * MINUTE))
    this.savePhone(r)
  }

  phoneRevoke(path, auth) {
    const r = this.readPhone()
    if (path.startsWith("/api/auth/pairing/")) {
      const id = path.slice(18); r.invites = r.invites.filter(g => g.id !== id)
    } else if (path.startsWith("/api/auth/sessions/")) {
      const id = path.slice(19)
      this.removePhoneDevice(r, id)
      r.browsers = r.browsers.filter(g => g.id !== id)
      r.browser_revision++
    } else {
      const secret = phoneBearer(auth), dev = secret && r.devices.find(g => g.digest === this.phoneTag("device", secret))
      if (dev) this.removePhoneDevice(r, dev.id)
    }
    this.savePhone(r)
  }

  phoneDiscovery() {
    const r = this.readPhone()
    if ((!r.invites.length && !r.devices.length) || this.paused() || !r.discovery) return null
    return { ...r.discovery, label: this.setting("BOOKMARK_ORIGIN").replace(/^https:\/\//, "") }
  }

  browserGrant(site, cookie) {
    return this.readPhone().browsers.some(g => g.digest === this.phoneTag("browser", `${site}\n${cookie}`))
  }

  rememberBrowser(site, cookie, id, expiresAt, revision) {
    const r = this.readPhone()
    if (r.browser_revision !== revision || !isId(id, 80)) return
    const digest = this.phoneTag("browser", `${site}\n${cookie}`)
    if (r.browsers.some(g => g.digest === digest && g.id === id && g.until === expiresAt)) return
    r.browsers = r.browsers.filter(g => g.digest !== digest)
    this.addGrant(r.browsers, BROWSER_LIMIT, id, digest, expiresAt)
    this.savePhone(r)
  }

  revokeBrowser(site, cookies) {
    const cookie = desktopCookie(cookies)
    if (!cookie) return
    const r = this.readPhone(), digest = this.phoneTag("browser", `${site}\n${cookie}`)
    r.browsers = r.browsers.filter(g => g.digest !== digest)
    r.browser_revision++
    this.savePhone(r)
  }

  desktopLendingView(cookies, sessionText, descText) {
    const cookie = desktopCookie(cookies)
    if (!cookie) return null
    const r = this.readPhone(), dev = r.devices.find(g => g.digest === this.phoneTag("desktop", cookie))
    if (!dev || !r.discovery) return null
    const allowed = new Set(["kind", "via", "id", "environmentId", "label", "scopes", "expiresAt", "cloudHome", "speechApproval"])
    const s = parseStrictObject(sessionText, allowed)
    let d
    try { d = JSON.parse(descText) } catch { return null }
    const c = d?.capabilities
    if (!s || s.kind !== "session" || s.via !== "cookie" || s.id !== dev.id || !isUuid(dev.id) ||
        s.environmentId !== r.discovery.environmentId || d.environmentId !== r.discovery.environmentId ||
        !isUuid(r.discovery.environmentId) || !cookieNamespace(cookie, r.discovery.environmentId) ||
        !Number.isSafeInteger(s.expiresAt) || s.expiresAt <= this.ms() || s.cloudHome !== true ||
        !Array.isArray(s.scopes) || s.scopes.length !== 2 || !s.scopes.includes("admin") || !s.scopes.includes("client") ||
        (s.speechApproval !== "mac" && s.speechApproval !== "none") || typeof s.label !== "string" ||
        !d.platform || r.discovery.version !== "0.1.227" || d.version !== "0.1.227" ||
        !c?.remoteSessions || !c?.cloudHome || c?.cloudTeam || c?.botMove !== 1 || !c?.sharedComputers || c?.selfUpdate !== "operator") {
      return null
    }
    const { cloudHome: _, ...rest } = s
    return JSON.stringify({ ...rest, own: true })
  }

  quietCredential(site, cookies, bearer) {
    const bookmark = site === this.setting("BOOKMARK_ORIGIN")
    if (!bookmark && site !== this.setting("PUBLIC_ORIGIN")) return null
    if (bearer) return bookmark && !cookies && this.phoneDevice(bearer) ? "" : null
    const cookie = desktopCookie(cookies)
    if (!cookie) return null
    if (bookmark && this.desktopSession(cookie, false)) return cookie
    return authorize(this.setting("OWNER_KEY"), site, cookies, this.now() / 1000) && this.browserGrant(site, cookie) ? cookie : null
  }

  quietOwnerCanDefer(site, cookies) {
    if (!authorize(this.setting("OWNER_KEY"), site, cookies, this.now() / 1000)) return false
    const primary = this.setting("PUBLIC_ORIGIN"), bookmark = this.setting("BOOKMARK_ORIGIN")
    const cookie = desktopCookie(cookies)
    if (!cookie) return (site === primary || site === bookmark) && sessionCookies(cookies).length === 0
    if (!home_valid_session_cookie(cookie)) return false
    if (site === primary) return !this.browserGrant(bookmark, cookie) && !this.desktopSession(cookie, false)
    return site === bookmark && !this.browserGrant(primary, cookie)
  }

  linkDigest(purpose, values) {
    return hmac_b64url(this.setting("OWNER_KEY"), ["omb-bot-link-v1", purpose, ...values, ""].join("\0"))
  }
  readLinks(resetStale = true) {
    const machine = this.setting("BOAT_MACHINE_ID")
    if (this.read("machine") !== machine) {
      if (resetStale && this.read("bot-link/v1") !== undefined) {
        this.write("bot-link/v1", JSON.stringify({ scope: "", revision: 0, grants: [] }))
      }
      return null
    }
    const scope = this.linkDigest("scope", [
      machine, this.setting("BOAT_ORIGIN"), this.setting("OMB_CLOUD_MACHINE_ID"),
      this.setting("PUBLIC_ORIGIN"), this.setting("BOOKMARK_ORIGIN"), this.read("activation") ?? "",
    ])
    const raw = this.read("bot-link/v1"), r = raw ? JSON.parse(raw) : { scope: "", revision: 0, grants: [] }
    if (r.scope !== scope) {
      const fresh = { scope, revision: 0, grants: [] }
      if (resetStale && (r.grants?.length || r.scope)) this.write("bot-link/v1", JSON.stringify(fresh))
      return fresh
    }
    const now = this.ms()
    r.grants = (r.grants ?? []).filter(g => g.until > now)
    return r
  }
  saveLinks(r) { this.write("bot-link/v1", JSON.stringify(r)) }
  findLink(r, site, auth, invite) {
    const secret = phoneBearer(auth)
    if (!secret) return -1
    const tag = this.linkDigest("bearer", [secret])
    return r.grants.findIndex(g => g.site === site && ct_eq(g.digest, tag) && g.invite === invite)
  }
  linkOwner(site, cookies) {
    const cookie = desktopCookie(cookies)
    if (!cookie) return null
    const owner = authorize(this.setting("OWNER_KEY"), site, cookies, this.now() / 1000)
    return owner || (site === this.setting("BOOKMARK_ORIGIN") && this.desktopSession(cookie, false)) ? cookie : null
  }
  linkLive(site, auth, invite) {
    const r = this.readLinks()
    if (!r) return undefined
    const i = this.findLink(r, site, auth, invite)
    return i >= 0 ? r.grants[i].until - this.ms() : undefined
  }
  linkSpend(site, auth) {
    const r = this.readLinks()
    if (!r) return undefined
    const i = this.findLink(r, site, auth, true)
    if (i < 0) return undefined
    const [spent] = r.grants.splice(i, 1)
    this.saveLinks(r)
    return spent
  }
  linkCapture(site, ownerCookieStr, body, replyText, revision, spent) {
    const r = this.readLinks()
    if (!r || `${r.scope}:${r.revision}` !== revision) return false
    const pair = parseLinkPairing(body)
    if (!pair) return false
    const issued = parseStrictObject(replyText, new Set(["token", "invite", "expiresInMs", "place"]))
    if (!issued || !issued.place || typeof issued.place !== "object" || Array.isArray(issued.place) ||
        Object.keys(issued.place).some(k => k !== "id" && k !== "name") ||
        typeof issued.place.id !== "string" || !issued.place.id || issued.place.id.length > 200 ||
        typeof issued.place.name !== "string" || !issued.place.name.trim() || issued.place.name.trim().length > 120) return false
    const now = this.ms(), invite = pair.invite === true
    let secret, term
    if (!invite && typeof issued.token === "string" && issued.invite === undefined && issued.expiresInMs === undefined) {
      secret = issued.token; term = LINK_TERM_MS
    } else if (invite && pair.kind === "server" && typeof issued.invite === "string" && issued.token === undefined &&
        Number.isSafeInteger(issued.expiresInMs) && issued.expiresInMs >= 1 && issued.expiresInMs <= LINK_INVITE_MS) {
      secret = issued.invite; term = issued.expiresInMs
    } else return false
    let issuer
    if (spent) {
      if (spent.site !== site || spent.until <= now || pair.computer.id !== spent.peer || pair.invite !== undefined || pair.kind !== "server") return false
      issuer = spent.issuer
    } else {
      const dc = desktopCookie(ownerCookieStr)
      if (!dc) return false
      issuer = this.linkDigest("issuer", [dc])
    }
    if (!secret.startsWith("omb_sess_") || !key_shape(secret.slice(9))) return false
    const grant = {
      digest: this.linkDigest("bearer", [secret.slice(9)]), site, peer: pair.computer.id, issuer, invite,
      until: now + term, max_until: now + (invite ? term : LINK_MAX_AGE_MS),
    }
    if (r.grants.some(g => ct_eq(g.digest, grant.digest))) return false
    r.grants = r.grants.filter(g => grant.invite || g.invite || g.peer !== grant.peer)
    r.grants.push(grant)
    if (r.grants.length > LINK_CAPACITY) r.grants.shift()
    this.saveLinks(r)
    return true
  }
  linkFinish(site, auth, revoke) {
    const r = this.readLinks()
    if (!r) return false
    const i = this.findLink(r, site, auth, false)
    if (i < 0) return false
    if (revoke) { r.grants.splice(i, 1); this.saveLinks(r) }
    else {
      const g = r.grants[i], now = this.ms()
      if (!g.invite && g.until > now && g.until - now <= LINK_TERM_MS / 2) {
        const next = Math.min(g.max_until, now + LINK_TERM_MS)
        if (next > g.until) { g.until = next; this.saveLinks(r) }
      }
    }
    return true
  }
  linkUnlink(peer) {
    const r = this.readLinks()
    if (!r) return
    if (peer !== undefined) {
      if (!peer || peer.length > 200) return
      r.grants = r.grants.filter(g => g.peer !== peer)
    } else r.grants = []
    r.revision++
    this.saveLinks(r)
  }
  linkRevokeOwner(cookies) {
    const r = this.readLinks(), dc = desktopCookie(cookies)
    if (!r || !dc) return
    const issuer = this.linkDigest("issuer", [dc])
    r.grants = r.grants.filter(g => g.issuer !== issuer)
    r.revision++
    this.saveLinks(r)
  }
  activeGrantCounts() {
    const r = this.readPhone(), links = this.readLinks(false)
    return {
      browsers: r.browsers.length,
      phones: r.devices.filter(g => g.desktop === false).length,
      desktops: r.devices.filter(g => g.desktop === true).length,
      unclassified: r.devices.filter(g => g.desktop == null).length,
      botLinks: links ? links.grants.filter(g => !g.invite).length : 0,
    }
  }

  readList(key) { const raw = this.read(key); return raw ? JSON.parse(raw) : [] }
  passkeyUserId(site) { return sha256_b64url(utf8Bytes(`omb-edge-owner-v1\n${site}`)) }
  passkeyList(site) {
    return this.readList("passkeys/v1").filter(k => k.origin === site)
      .map(({ id, label, createdAt, lastUsedAt }) => ({ id, label, createdAt, lastUsedAt }))
  }
  passkeyRemove(site, id) {
    const keys = this.readList("passkeys/v1"), i = keys.findIndex(k => k.origin === site && k.id === id)
    if (i < 0) return false
    keys.splice(i, 1)
    this.write("passkeys/v1", JSON.stringify(keys))
    return true
  }
  passkeyOptions(site, register, random) {
    const keys = this.readList("passkeys/v1"), ids = keys.filter(k => k.origin === site).map(k => ({ type: "public-key", id: k.id }))
    if (!register && !ids.length) return { available: false }
    if (random.length !== 32 || (register && keys.length >= PASSKEY_LIMIT)) throw new Error("limit")
    const challenge = btoa(String.fromCharCode(...random)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "")
    const now = this.ms()
    const pending = this.readList("passkey-challenges/v1").filter(c => now >= c.issued && now - c.issued < PASSKEY_TTL)
    if (pending.length >= 16) {
      const idx = pending.findIndex(c => !c.register)
      pending.splice(idx >= 0 ? idx : 0, 1)
    }
    pending.push({ value: challenge, origin: site, register, issued: now })
    this.write("passkey-challenges/v1", JSON.stringify(pending))
    const host = site.slice(8)
    return register ? {
      challenge, timeout: PASSKEY_TTL, attestation: "none",
      rp: { id: host, name: "OpenMausBot" }, user: { id: this.passkeyUserId(site), name: "owner", displayName: "Home owner" },
      pubKeyCredParams: [{ type: "public-key", alg: -7 }],
      authenticatorSelection: { residentKey: "preferred", userVerification: "required" }, excludeCredentials: ids,
    } : { available: true, challenge, rpId: host, allowCredentials: ids, timeout: PASSKEY_TTL, userVerification: "required" }
  }
  async passkeyVerify(site, register, body, cookies) {
    const env = JSON.parse(body), raw = b64url_decode(env.clientDataJSON)
    if (!raw) throw new Error("b64")
    const client = JSON.parse(utf8(raw)), pending = this.readList("passkey-challenges/v1")
    if (typeof client?.challenge !== "string") throw new Error("challenge")
    const ci = pending.findIndex(c => c.value === client.challenge)
    if (ci < 0) throw new Error("challenge")
    const [ch] = pending.splice(ci, 1), now = this.ms()
    this.write("passkey-challenges/v1", JSON.stringify(pending))
    if (now < ch.issued || now - ch.issued >= PASSKEY_TTL) throw new Error("expired")
    if (ch.origin !== site || ch.register !== register || client.origin !== site ||
        (client.crossOrigin !== undefined && client.crossOrigin !== false) ||
        client.type !== (register ? "webauthn.create" : "webauthn.get") || !valid_passkey_id(env.id)) throw new Error("client")
    const owner = this.setting("OWNER_KEY")
    if (register) {
      const name = validLabel(env.label ?? "")
      const parsed = name && typeof env.attestationObject === "string" && passkey_parse_registration(env.attestationObject, site, env.id)
      if (!parsed) throw new Error("att")
      const { x, y, count } = JSON.parse(parsed)
      if (!await this.check_passkey(x, y, undefined, undefined)) throw new Error("key")
      const keys = this.readList("passkeys/v1"), cur = this.ms()
      if (cur < ch.issued || cur - ch.issued >= PASSKEY_TTL || !authorize(owner, site, cookies, this.now() / 1000) ||
          keys.length >= PASSKEY_LIMIT || keys.some(k => k.origin === site && k.id === env.id)) throw new Error("state")
      keys.push({ id: env.id, origin: site, label: name, x, y, signCount: count, createdAt: cur, lastUsedAt: null })
      this.write("passkeys/v1", JSON.stringify(keys))
      return null
    }
    if (env.userHandle != null && env.userHandle !== this.passkeyUserId(site)) throw new Error("handle")
    const key = this.readList("passkeys/v1").find(k => k.origin === site && k.id === env.id)
    if (!key || typeof env.authenticatorData !== "string" || typeof env.signature !== "string") throw new Error("key")
    const aRaw = passkey_parse_assertion(env.authenticatorData, env.signature, raw, site)
    if (!aRaw) throw new Error("assert")
    const { count, sig, msg } = JSON.parse(aRaw)
    const advances = (stored, inc) => (stored === 0 && inc === 0) || inc > stored
    if (!advances(key.signCount, count)) throw new Error("count")
    if (!await this.check_passkey(key.x, key.y, b64url_decode(sig), b64url_decode(msg))) throw new Error("sig")
    const keys = this.readList("passkeys/v1")
    const current = keys.find(k => k.origin === site && k.id === key.id && k.x === key.x && k.y === key.y && k.createdAt === key.createdAt)
    const cur = this.ms()
    if (!current || cur < ch.issued || cur - ch.issued >= PASSKEY_TTL || !advances(current.signCount, count)) throw new Error("race")
    current.signCount = count
    current.lastUsedAt = cur
    this.write("passkeys/v1", JSON.stringify(keys))
    return ownerCookie(owner, site, this.now() / 1000)
  }

  async ensureSession(method, appDoc, cookies, upgrade, site, bookmarkCookieVisit) {
    if (method !== "GET" || !appDoc || upgrade) return null
    if (bookmarkCookieVisit && this.desktopSession(cookies, false)) return null
    const until = this.ms() + 10_000, ownerEmail = this.setting("OWNER_EMAIL")
    const sessCookies = sessionCookies(cookies).join("; "), rev = this.readPhone().browser_revision
    if (sessCookies) {
      const r = await this.call(`${this.setting("BOAT_ORIGIN")}${SESSION_PATH}`, {
        method: "GET", headers: { "x-omb-runtime": this.setting("RUNTIME_TOKEN"), cookie: `_port_auth=${this.setting("BOAT_PORT_AUTH")}; ${sessCookies}` },
      }, this.ms() + 2500, 65536)
      if (!authRefused(r.status)) {
        const parsed = home_parse_session(r.status, r.body, ownerEmail)
        if (parsed) {
          const existing = JSON.parse(parsed)
          if (existing.expiresAt > this.ms()) {
            const dc = desktopCookie(cookies)
            if (dc && personalBrowser(r.body)) this.rememberBrowser(site, dc, existing.id, existing.expiresAt, rev)
            return null
          }
        } else if (!(bookmarkCookieVisit && pairedCookieSession(r.status, r.body))) throw new Error("session")
      }
    }
    const pr = await this.appReq(this.signHome("pairing", ownerEmail), until)
    const redeemRaw = home_redeem_pairing(pr.status, pr.body, this.ms())
    if (!redeemRaw) throw new Error("pair")
    const rr = await this.appReq(JSON.parse(redeemRaw), until)
    const redRaw = home_parse_redemption(rr.status, rr.body, JSON.stringify(rr.cookies), ownerEmail)
    if (!redRaw) throw new Error("redeem")
    const red = JSON.parse(redRaw)
    const sr = await this.appReq({ method: "GET", target: SESSION_PATH, headers: [["accept", "application/json"], ["cookie", red.requestCookie]] }, until)
    const actRaw = home_parse_session(sr.status, sr.body, ownerEmail)
    if (!actRaw) throw new Error("verify")
    const active = JSON.parse(actRaw)
    if (active.id !== red.id || active.expiresAt <= this.ms() || this.ms() >= until) throw new Error("verify")
    if (personalBrowser(sr.body)) this.rememberBrowser(site, red.requestCookie, active.id, active.expiresAt, rev)
    return red.setCookie
  }

  async alarm() { await this.cycle(false) }

  async fetch(req) {
    const origin = new URL(req.url).origin
    const json = (body, status = 200) => new Response(body, { status, headers: { "content-type": "application/json", "cache-control": "no-store" } })
    if (origin === "https://pause.invalid") {
      const pauseId = this.pauseController()
      return json(JSON.stringify({ paused: true, pauseId }), pauseId ? 200 : 409)
    }
    if (origin === "https://activate.invalid") return json(await this.activateController(await req.text()))
    if (origin === "https://export.invalid") {
      const target = new URL(req.url).pathname.slice(1)
      const head = this.pin("head")
      if (!head) throw new Error("no head")
      if (target === "head") return json(JSON.stringify({ generation: head.generation, sha256: head.sha256, bytes: head.bytes }))
      if (!/^\d+$/.test(target)) throw new Error("gen")
      const gen = Number(target)
      if (gen < 1 || gen > head.generation) throw new Error("gen")
      const receipt = this.pin(`pin/${gen}`)
      if (!receipt || receipt.generation !== gen) throw new Error("pin")
      this.verifyStored(receipt)
      const count = Math.ceil(receipt.bytes / CHUNK)
      let next = 0
      const { readable, writable } = new FixedLengthStream(receipt.bytes)
      new ReadableStream({
        pull: c => { if (next < count) c.enqueue(this.readChunk(receipt, next++)); else c.close() },
      }).pipeTo(writable).catch(() => {})
      return new Response(readable, { headers: { "content-type": "application/octet-stream", "cache-control": "no-store, no-transform" } })
    }
    if (origin === "https://status.invalid") return json(JSON.stringify(this.report(false)))
    if (origin === "https://clock.invalid") { await this.alarm(); return new Response(null, { status: 204 }) }
    return this.visit(req)
  }

  async pageRead(req, url, file) {
    const privateHeaders = { "cache-control": "private, no-store, no-transform", "referrer-policy": "no-referrer" }
    const empty = status => new Response(null, { status, headers: privateHeaders })
    let admitted = false
    try { admitted = this.beginPageRead() } catch { boundedWarning("page_read_failed", "admission"); return empty(503) }
    if (!admitted) return empty(503)
    const abort = new AbortController(), signal = AbortSignal.any([req.signal, abort.signal])
    const timer = setTimeout(() => abort.abort(), 6000)
    let released = false, streaming = false, stage = "home"
    const release = () => { if (released) return; released = true; clearTimeout(timer); signal.removeEventListener("abort", release); this.background-- }
    signal.addEventListener("abort", release, { once: true })
    try {
      const headers = new Headers()
      for (const n of ["origin", "sec-fetch-mode", "sec-fetch-dest"]) if (req.headers.has(n)) headers.set(n, req.headers.get(n))
      const cookie = file ? null : pageCookie(req.headers.get("cookie") || "")
      if (cookie) headers.set("cookie", cookie)
      const response = await proxy(new Request(req.url, { method: req.method, headers }), this.env, { signal, pageRead: true })
      stage = "admission"
      const discard = st => { response.body?.cancel().catch(() => {}); return empty(st) }
      if (signal.aborted || !this.backgroundAvailable(false)) { if (abort.signal.aborted) boundedWarning("page_read_failed", "timeout"); return discard(503) }
      if (response.headers.get(PAGE_ORIGIN_HEADER) !== url.origin) return discard(403)
      const out = new Headers(privateHeaders), status = response.status, location = response.headers.get("location")
      if (location) {
        const target = new URL(location, url)
        if (target.origin !== url.origin || target.hash || target.searchParams.has("omb_page_code") ||
            !pageRedirect(url.pathname, target.pathname, status)) return discard(403)
        const cookies = response.headers.getAll("set-cookie")
        if (!file && status === 303) {
          if (!url.searchParams.has("omb_page_code") || cookies.length !== 1 || !pageSetCookie(cookies[0], url.pathname)) return discard(403)
          out.set("set-cookie", cookies[0])
        }
        out.set("location", location)
        response.body?.cancel().catch(() => {})
        return new Response(null, { status, headers: out })
      }
      if (status !== 200) return discard(status >= 400 ? status : 403)
      const csp = response.headers.get("content-security-policy") || ""
      if (!pageSandbox(csp, url.origin)) return discard(403)
      for (const n of ["content-type", "content-encoding", "content-length", "vary"]) if (response.headers.has(n)) out.set(n, response.headers.get(n))
      out.set("content-security-policy", csp)
      out.set("x-content-type-options", "nosniff")
      if (file && headers.get("origin") === "null" && response.headers.get("access-control-allow-origin") === "null") out.set("access-control-allow-origin", "null")
      if (!response.body) return new Response(null, { status, headers: out })
      const { readable, writable } = new TransformStream()
      const reply = new Response(readable, { status, headers: out })
      response.body.pipeTo(writable, { signal }).then(release, () => { if (abort.signal.aborted) boundedWarning("page_read_failed", "timeout"); release() })
      streaming = true
      return reply
    } catch {
      if (!req.signal.aborted) boundedWarning("page_read_failed", abort.signal.aborted ? "timeout" : stage)
      return empty(503)
    } finally { if (!streaming) release() }
  }

  async mcpOAuthCallback(req) {
    const headers = {
      "content-type": "text/plain; charset=utf-8", "cache-control": "private, no-store, no-transform",
      "referrer-policy": "no-referrer", "x-content-type-options": "nosniff", "x-robots-tag": "noindex, nofollow",
      "content-security-policy": "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; sandbox",
    }
    const reply = (status, text) => new Response(text, { status, headers })
    let admitted = false
    try { admitted = await this.beginMcpCallback() } catch { return reply(503, "Home is not ready for sign-in. Return to OpenMausBot and try again.") }
    if (!admitted) return reply(503, "Home is not ready for sign-in. Return to OpenMausBot and try again.")
    const signal = AbortSignal.any([req.signal, AbortSignal.timeout(10_000)])
    try {
      const response = await proxy(new Request(req.url, { method: "GET", headers: { accept: "text/plain" } }), this.env, { native: true, signal })
      const discard = st => { response.body?.cancel().catch(() => {}); return reply(st, "Sign-in callback failed. Return to OpenMausBot and try again.") }
      if (signal.aborted || !this.backgroundAvailable(false)) return discard(503)
      const type = response.headers.get("content-type")?.split(";")[0].trim().toLowerCase()
      if (response.headers.has("location") || (response.status >= 300 && response.status < 400) || response.status >= 500 || type !== "text/plain") return discard(502)
      return reply(response.status, utf8(await bounded(response.body, 4096)))
    } catch { return reply(502, "Sign-in callback failed. Return to OpenMausBot and try again.") }
    finally { this.background-- }
  }

  async quietRead(req, url) {
    const { origin, pathname } = url, auth = req.headers.get("authorization") || "", cookies = req.headers.get("cookie") || ""
    const cred = () => this.quietCredential(origin, cookies, auth), cookie = cred()
    if (cookie === null) return !auth && this.quietOwnerCanDefer(origin, cookies)
      ? powerUnavailable("unconfirmed", { action: "reload_home", message: reloadHint }) : denied()
    const lost = () => auth ? denied() : powerUnavailable("unconfirmed")
    const limitReset = pathname === "/api/limit-resets"
    const signal = AbortSignal.any([req.signal, AbortSignal.timeout(limitReset || pathname.endsWith("/job") ? 30_000 : 10_000)])
    if (signal.aborted) return powerUnavailable("unconfirmed")
    const ready = limitReset
      ? await this.beginLimitResets().catch(st => { if (!req.signal.aborted && (st === "provider" || st === "power")) boundedWarning("quiet_read_failed", st); return "unconfirmed" })
      : await this.beginBackground(pathname, true).catch(st => { if (!req.signal.aborted && (st === "provider" || st === "power")) boundedWarning("quiet_read_failed", st); return null })
    if (limitReset ? ready !== "ready" : !ready) return powerUnavailable(limitReset ? ready : ready === null ? "unconfirmed" : "asleep")
    let stage, started = false, completed = false
    try {
      if (cred() === null) return lost()
      if (!this.backgroundAvailable(true)) return powerUnavailable()
      signal.throwIfAborted()
      const headers = new Headers({ accept: "application/json", "accept-encoding": "gzip" })
      if (cookie) headers.set("cookie", cookie)
      if (auth) headers.set("authorization", auth)
      if (req.headers.has("origin")) headers.set("origin", origin)
      stage = "home"
      started = true
      const upstream = await proxy(new Request(limitReset ? origin + "/api/limit-resets?refresh=1" : req.url, { headers }),
        this.env, { native: true, signal, background: true })
      stage = "response"
      const { response } = await jsonReply(upstream, 4 * 1024 * 1024)
      signal.throwIfAborted()
      completed = response.status !== 502 && response.status !== 504
      stage = undefined
      if (cred() === null) return lost()
      if (!this.backgroundAvailable(false)) return powerUnavailable()
      if (response.status >= 500 && response.headers.get("x-omb-cloud-power") !== "asleep") boundedWarning("quiet_read_failed", "home")
      if (response.headers.has("location") || (!auth && authRefused(response.status))) return powerUnavailable("unconfirmed")
      return response
    } catch {
      if (!req.signal.aborted && (stage || signal.aborted)) boundedWarning("quiet_read_failed", signal.aborted ? "timeout" : stage)
      return powerUnavailable("unconfirmed")
    } finally {
      if (limitReset) this.finishLimitResets(!started || completed)
      else this.background--
    }
  }

  async desktopBackground(req, route) {
    const cookie = this.desktopSession(req.headers.get("cookie") || "", false)
    if (!cookie) return denied()
    const { origin, pathname } = new URL(req.url)
    const ready = await this.beginBackground(pathname, false).catch(() => null)
    if (!ready) return powerUnavailable(ready === null ? "unconfirmed" : "asleep")
    try {
      const live = () => this.desktopSession(cookie, false), post = req.method === "POST"
      const readSignal = AbortSignal.any([req.signal, AbortSignal.timeout(6000)])
      const call = async (path, method, signal, limit) => {
        if (!live()) return { response: denied() }
        if (!this.backgroundAvailable(false)) return { response: powerUnavailable() }
        const sending = method === "POST"
        const request = new Request(origin + path, {
          method, body: sending ? req.body : undefined, headers: {
            ...(req.headers.has("origin") ? { origin } : {}), cookie, "accept-encoding": "gzip",
            ...(sending ? { "content-type": "application/json" } : {}),
          },
        })
        return jsonReply(await proxy(request, this.env, { signal, background: true, computerSecret: sending ? req.headers.get("x-omb-computer-secret") : "" }), limit)
      }
      const plain = pathname === DISCOVERY_PATH || route === "DesktopStatus"
      const descriptor = plain ? null : await call(DISCOVERY_PATH, "GET", readSignal, 16384)
      const answer = await call(plain ? pathname : SESSION_PATH, "GET", readSignal, 65536)
      if (!live()) return denied()
      if ((post || pathname === SESSION_PATH) && answer.response.status === 401) this.desktopSession(cookie, true)
      if (plain || !answer.response.ok) return answer.response
      if (descriptor.response.headers.get("x-omb-cloud-power") === "asleep") return descriptor.response
      const view = descriptor.response.ok &&
        answer.response.headers.get("content-type")?.split(";")[0] === "application/json" &&
        descriptor.response.headers.get("content-type")?.split(";")[0] === "application/json" &&
        this.desktopLendingView(cookie, utf8(answer.bytes), utf8(descriptor.bytes))
      if (!post) return view ? new Response(view, { headers: { "content-type": "application/json", "cache-control": "private, no-store, no-transform" } }) : answer.response
      if (!view) return denied()
      const result = await call(pathname, "POST", AbortSignal.any([req.signal, AbortSignal.timeout(25_000)]), 4_000_000)
      if (!live()) return denied()
      if (result.response.status === 401) this.desktopSession(cookie, true)
      return result.response
    } finally { this.background-- }
  }

  async botLink(req, url, route) {
    const owner = route === "LinkOwner", invite = route === "LinkInvite", sync = route === "LinkSync"
    const file = route === "LinkFile", discovery = route === "LinkDiscovery"
    const sending = req.method === "POST", upload = file && req.method === "PUT", unlink = owner && req.method === "DELETE"
    const auth = req.headers.get("authorization") || "", cookies = req.headers.get("cookie") || ""
    const cookie = () => this.linkOwner(url.origin, cookies), live = () => this.linkLive(url.origin, auth, invite)
    if (owner ? !cookie() : !discovery && live() === undefined) return linkReply(403)
    if (upload && overLimit(req.headers, LINK_FILE_LIMIT)) return fileTooLarge()
    const background = !owner || req.headers.get("x-omb-background") === "1"
    let ready
    try {
      if (background) {
        ready = await this.beginBackground(url.pathname, true)
        if (ready && sync) this.background--
      } else {
        ready = (await this.cycle(true)) && this.beginPageRead()
      }
    } catch (st) {
      if (!req.signal.aborted) boundedWarning("bot_link_failed", st === "provider" || st === "power" ? st : "provider")
      return powerUnavailable("unconfirmed")
    }
    if (!ready) return powerUnavailable()
    const abort = new AbortController(), signal = AbortSignal.any([req.signal, abort.signal])
    const active = { sync, abort, live: auth && !invite ? live : null }
    let streaming = false, tooLarge = false, pairingPeer, timer, stage = "storage"
    const release = () => {
      clearTimeout(timer)
      this.linkRequests.delete(active)
      if (pairingPeer) this.linkPairings.delete(pairingPeer)
      if (!sync) this.background--
    }
    try {
      if (!this.linkAvailable()) return powerUnavailable()
      const lifetime = auth ? live() : Infinity, approvedCookie = owner ? cookie() : ""
      if (lifetime === undefined || (owner && !approvedCookie)) return linkReply(403)
      this.linkRequests.add(active)
      const timeout = file ? 600_000 : sync ? 40_000 : 30_000
      timer = setTimeout(() => abort.abort(lifetime <= timeout ? "expired" : "timeout"), Math.min(lifetime, timeout))
      const revRec = sending && !sync ? this.readLinks() : null
      const revision = revRec ? `${revRec.scope}:${revRec.revision}` : undefined
      const spent = invite ? this.linkSpend(url.origin, auth) : undefined
      if (invite && spent === undefined) return linkReply(403)
      const headers = new Headers({ "accept-encoding": file ? "identity" : "gzip" })
      for (const n of ["accept", "content-type", "origin", "x-omb-bot-link"]) if (req.headers.has(n)) headers.set(n, req.headers.get(n))
      if (owner) headers.set("cookie", approvedCookie)
      if (auth) headers.set("authorization", auth)
      let body
      if (sending) {
        stage = "body"
        const limit = sync ? 4 * 1024 * 1024 : 16 * 1024
        if (overLimit(req.headers, limit)) return linkReply(413)
        try { body = await bounded(req.body?.pipeThrough(capped(limit, () => { tooLarge = true }), { signal }), limit) }
        catch (err) { if (tooLarge) return linkReply(413); if (!signal.aborted) return linkReply(400); throw err }
      } else if (upload) {
        stage = "body"
        body = req.body?.pipeThrough(capped(LINK_FILE_LIMIT, () => { tooLarge = true; abort.abort("too large") }), { signal })
      }
      signal.throwIfAborted()
      stage = "storage"
      if (owner ? !cookie() : auth && !invite && live() === undefined) return linkReply(403)
      if (!this.linkAvailable()) return powerUnavailable()
      let pairingBody
      if (sending && !sync) {
        const curRec = this.readLinks()
        if (!revision || !curRec || `${curRec.scope}:${curRec.revision}` !== revision) return linkReply(403)
        pairingBody = utf8(body)
        const pair = parseLinkPairing(pairingBody)
        if (!pair || (spent && (pair.computer.id !== spent.peer || pair.invite !== undefined || pair.kind !== "server"))) {
          return linkReply(invite ? 403 : 400)
        }
        if (this.linkPairings.has(pair.computer.id)) return linkReply(409)
        this.linkPairings.add(pair.computer.id)
        pairingPeer = pair.computer.id
      }
      stage = "home"
      const response = await proxy(new Request(req.url, { method: req.method, headers, body }), this.env, { native: !owner, signal, background, botLink: true })
      stage = "response"
      const discard = rep => { response.body?.cancel().catch(() => {}); return rep }
      if (tooLarge) return discard(fileTooLarge())
      if (signal.aborted) return discard(auth && !invite && live() === undefined ? linkReply(403) : powerUnavailable())
      if (auth && !invite) {
        if (live() === undefined) return discard(linkReply(403))
        if (authRefused(response.status) || response.ok) {
          let bye = false
          if (sync) {
            try {
              const s = JSON.parse(utf8(body))
              bye = Array.isArray(s?.frames) && s.frames.some(f => f && typeof f === "object" && !Array.isArray(f) && Object.keys(f).length === 1 && f.t === "bye")
            } catch {}
          }
          const revoke = authRefused(response.status) || bye
          if (!this.linkFinish(url.origin, auth, revoke)) return discard(linkReply(403))
          if (revoke) { active.live = null; this.abort_revoked_links() }
        }
      }
      if (sending && !sync && response.ok) {
        if (response.status !== 200 || response.headers.get("content-type")?.split(";")[0] !== "application/json") return discard(linkReply(502))
        const rep = await jsonReply(response, 16 * 1024)
        signal.throwIfAborted()
        if ((owner && !cookie()) || !this.linkCapture(url.origin, approvedCookie, pairingBody, utf8(rep.bytes), revision, spent)) return linkReply(502)
        this.abort_revoked_links()
        return rep.response
      }
      if (unlink && response.ok) {
        stage = "storage"
        const peer = url.searchParams.get("computer")
        this.linkUnlink(peer ? peer : undefined)
        this.abort_revoked_links()
      }
      if (discovery) {
        if (response.status !== 200) return discard(powerUnavailable())
        let desc = null
        try {
          const d = JSON.parse(utf8(await jsonBytes(response, 16384))), c = d?.capabilities
          if (c?.cloudHome === true && !c?.cloudTeam && c?.botLink === 3 && c?.botLinkInvite === 1 &&
              typeof d.environmentId === "string" && d.environmentId.length >= 1 && d.environmentId.length <= 200) {
            desc = JSON.stringify({ environmentId: d.environmentId, capabilities: { botLink: 3, botLinkInvite: 1 } })
          }
        } catch {}
        if (!this.linkAvailable()) return powerUnavailable()
        return desc ? new Response(desc, { headers: { "content-type": "application/json", "cache-control": "no-store" } }) : linkReply(404)
      }
      if (!response.body) return response
      if (file && !upload && response.ok && overLimit(response.headers, LINK_FILE_LIMIT)) return discard(fileTooLarge())
      const { readable, writable } = file && !upload && response.ok ? capped(LINK_FILE_LIMIT) : new TransformStream()
      const reply = new Response(readable, { status: response.status, headers: response.headers })
      response.body.pipeTo(writable, { signal }).then(release, release)
      streaming = true
      return reply
    } catch {
      if (tooLarge) return upload ? fileTooLarge() : linkReply(413)
      if (abort.signal.reason === "revoked" || abort.signal.reason === "expired") return linkReply(403)
      if (abort.signal.reason !== "asleep" && !req.signal.aborted) boundedWarning("bot_link_failed", abort.signal.reason === "timeout" ? "timeout" : stage)
      return powerUnavailable(abort.signal.reason === "asleep" ? "asleep" : "unconfirmed")
    } finally { if (!streaming) { abort.abort(); release() } }
  }

  async passkeysRoute(req, url, route) {
    const site = url.origin, register = url.pathname.startsWith("/_omb/passkeys/register/")
    const reply = (data, headers = {}) => Response.json(data, { headers: { ...OWNER_HEADERS, ...headers } })
    try {
      if (route === "PasskeyOptions") return reply(this.passkeyOptions(site, register, crypto.getRandomValues(new Uint8Array(32))))
      if (route === "PasskeyRemove") return this.passkeyRemove(site, url.pathname.split("/").at(-1)) ? reply({ ok: true }) : denied()
      const body = utf8(await bounded(req.body, register ? 16384 : 8192))
      if (classify(req, this.env, url, this) !== route) return denied()
      const cookie = await this.passkeyVerify(site, register, body, req.headers.get("cookie") || "")
      if (register) return reply({ ok: true })
      if (!cookie) return denied()
      const { next } = JSON.parse(body)
      return reply({ ok: true, redirect: returnPath(site, typeof next === "string" ? next : "/") }, { "set-cookie": cookie })
    } catch { return denied() }
  }

  async dashboard(site) {
    const initial = this.report(true)
    const live = initial.phase === "awake" ? this.liveHome().catch(() => ({ status: "unavailable" })) : { status: "asleep" }
    const [report, r2, wakeAt] = await Promise.all([live, filesUsage(this.env.FILES_BUCKET), Promise.resolve().then(() => this.alarm_time()).catch(() => null)])
    const data = this.report(true)
    const home = data.phase === "awake" && initial.boatMachineId === data.boatMachineId ? report : { status: "asleep" }
    return Response.json({ ...data, wakeAt, home, r2, passkeys: this.passkeyList(site) }, { headers: OWNER_HEADERS })
  }

  async visit(req) {
    const url = new URL(req.url), path = url.pathname, route = classify(req, this.env, url, this)
    if (route === "ExternalWake") return receiveExternalWake(req, this.env, this)
    if (route === "Wake") return receiveWake(req, this.env, this)
    if (route === "DesktopBackground" || route === "DesktopStatus") {
      const response = await this.desktopBackground(req, route)
      if (route === "DesktopBackground" && req.method === "GET" && authRefused(response.status) &&
          this.quietOwnerCanDefer(url.origin, req.headers.get("cookie") || "")) return powerUnavailable("unconfirmed")
      return response
    }
    if (route === "Ready") return Response.json(await this.readinessCheck(), { headers: OWNER_HEADERS })
    if (route === "ManageSettings") {
      let body
      try { body = utf8(await bounded(req.body, 256)) } catch { return new Response(null, { status: 400, headers: OWNER_HEADERS }) }
      if (classify(req, this.env, url, this) !== "ManageSettings") return denied()
      return new Response(null, { status: this.updateSettings(body), headers: OWNER_HEADERS })
    }
    if (route === "ManageData") return this.dashboard(url.origin)
    if (route === "PasskeyOptions" || route === "PasskeyVerify" || route === "PasskeyRemove") return this.passkeysRoute(req, url, route)
    if (route === "ManageWake") {
      try {
        if (this.paused()) return wakeReply(409)
        this.humanActivity()
        return wakeReply(await this.cycle(true) ? 200 : 202)
      } catch { return wakeReply(503) }
    }
    if (route === "QuietRead") return this.quietRead(req, url)
    if (["LinkOwner", "LinkInvite", "LinkSync", "LinkFile", "LinkDiscovery"].includes(route)) return this.botLink(req, url, route)
    if (route === "PageFile" || route === "PageGrant") return this.pageRead(req, url, route === "PageFile")
    if (route === "McpOAuthCallback") return this.mcpOAuthCallback(req)
    const redeem = route === "DesktopPair", desktop = route === "Desktop", pairing = route === "Pair" || redeem, device = route === "Device"
    const auth = req.headers.get("authorization") || "", bookmarkCookieVisit = route === "Visit" && url.origin === this.env.BOOKMARK_ORIGIN && !auth
    if (route === "Discovery") {
      const body = this.phoneDiscovery()
      return body ? Response.json(body, { headers: { "cache-control": "no-store" } }) : denied()
    }
    let payload
    if (pairing) {
      if (req.headers.has("content-encoding")) return denied()
      try { payload = utf8(await bounded(req.body, 8192)) } catch { return denied() }
      if (!this.phonePair(path, payload, undefined, redeem ? "" : undefined)) return invalidPair()
      const headers = new Headers({ "content-type": "application/json" })
      if (redeem) headers.set("origin", url.origin)
      const agent = req.headers.get("user-agent")
      if (agent) headers.set("user-agent", agent)
      req = new Request(req.url, { method: "POST", body: payload, headers })
    } else if (desktop) {
      const cookie = this.desktopSession(req.headers.get("cookie") || "", false)
      if (!cookie) return req.method === "GET" && !req.headers.has("upgrade") &&
        ((path === "/" && !url.search) || (!path.startsWith("/api/") && req.headers.get("sec-fetch-mode") === "navigate")) ? prompt(url) : denied()
      req = new Request(req.url, req)
      req.headers.set("cookie", cookie)
    } else if (device) {
      const tickets = url.searchParams.getAll("ticket")
      if (tickets.length && (tickets.length !== 1 || path !== "/api/events" || req.method !== "GET")) return denied()
      if (!this.phoneDevice(auth, tickets[0])) return denied()
    } else if (route !== "Visit") return denied()
    const decoded = decodeURIComponent(path)
    const isEventStream = req.method === "GET" && !req.headers.has("upgrade") && decoded.toLowerCase() === "/api/events"
    if (desktop || route === "Visit") {
      const browser = req.method === "GET" && !req.headers.has("upgrade") && isBrowserStream(decoded)
      if (browser || isEventStream) {
        if (!this.streamAvailable(browser)) return powerUnavailable()
        return passiveStream(this, req, browser ? this.browserStreams : this.eventStreams)
      }
      this.humanActivity()
    }
    const asset = (desktop || route === "Visit") && assetKey(req, url)
    if (asset) {
      const hit = await cachedAsset(asset)
      if (classify(req, this.env, url, this) !== route || (desktop && !this.desktopSession(req.headers.get("cookie") || "", false))) {
        hit?.body?.cancel().catch(() => {})
        return denied()
      }
      if (hit) return hit
    }
    if (!await this.cycle(true)) return waiting(req)
    if (route === "Visit") {
      const appDoc = path === "/" || (req.headers.get("sec-fetch-mode") === "navigate" &&
        req.headers.get("sec-fetch-dest") === "document" && !decoded.toLowerCase().startsWith("/api/"))
      const cookie = await this.ensureSession(req.method, appDoc, req.headers.get("cookie") || "", req.headers.has("upgrade"), url.origin, bookmarkCookieVisit)
      if (cookie) return page(303, "", { location: retryPath(req) || "/", "set-cookie": cookie })
    }
    const response = device && isEventStream
      ? await passiveStream(this, req, this.eventStreams, { native: true })
      : await proxy(req, this.env, { asset, ctx: this.ctx, native: device || (pairing && !redeem) })
    if ((desktop || route === "Visit") && url.origin === this.env.BOOKMARK_ORIGIN && path === "/" &&
        req.method === "GET" && response.status === 200 && response.headers.get("content-type")?.split(";")[0] === "text/html") {
      return devicesShell(response)
    }
    if (req.method === "DELETE" && (response.ok || response.status === 404) && /^\/api\/auth\/(pairing|sessions)\/[\w-]+$/.test(path)) {
      this.phoneRevoke(path, "")
    }
    const isLogout = req.method === "POST" && path === "/api/auth/logout" && response.ok
    if ((desktop || route === "Visit") && !auth && (isLogout || (path === SESSION_PATH && authRefused(response.status)))) {
      this.linkRevokeOwner(req.headers.get("cookie") || "")
      this.abort_revoked_links()
    }
    if (device && (isLogout || (path === SESSION_PATH && response.status === 401))) this.phoneRevoke(path, auth)
    if ((desktop || bookmarkCookieVisit) && (isLogout || (path === SESSION_PATH && response.status === 401))) {
      this.desktopSession(req.headers.get("cookie") || "", true)
    }
    if (route === "Visit" && !auth && (isLogout || (path === SESSION_PATH && response.status === 401))) {
      this.revokeBrowser(url.origin, req.headers.get("cookie") || "")
    }
    if (redeem && !response.ok) return response.status >= 500 ? unavailable() : invalidPair()
    if (!response.ok || req.method !== "POST") return response
    const offering = (route === "Visit" || desktop) && url.origin === this.env.BOOKMARK_ORIGIN && path === "/api/auth/pairing"
    const ticket = device && path === "/api/auth/stream-ticket"
    if (!pairing && !offering && !ticket) return response
    const reply = utf8(await bounded(response.body, 65536))
    if (offering) {
      let descriptor = ""
      try {
        const info = await proxy(new Request(url.origin + DISCOVERY_PATH), this.env, { native: true, signal: AbortSignal.timeout(3000) })
        if (info.ok) descriptor = utf8(await jsonBytes(info, 16384))
      } catch { /* Older Homes can pair without discovery. */ }
      this.phoneOffer(reply, descriptor)
      const geometry = phone_geometry(url.origin, reply)
      if (geometry) return Response.json({ ...JSON.parse(reply), bookmarkQr: JSON.parse(geometry) },
        { headers: { "cache-control": "private, no-store, no-transform" } })
    }
    if (redeem) {
      const cookies = response.headers.getAll("set-cookie")
      if (cookies.length !== 1 || !this.phonePair(path, payload, reply, cookies[0])) return invalidPair()
      return Response.json(JSON.parse(reply), { headers: { "cache-control": "no-store", "set-cookie": cookies[0] } })
    }
    if (pairing && !this.phonePair(path, payload, reply)) return invalidPair()
    if (ticket) this.phoneTicket(auth, reply)
    return Response.json(JSON.parse(reply), { status: response.status, headers: { "cache-control": "no-store" } })
  }
}
