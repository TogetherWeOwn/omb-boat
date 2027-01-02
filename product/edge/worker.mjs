import { initSync, export_head, export_archive, session, Controller, Route, ingress, login, waiting_page, private_cookie, forward_header, allow_redirect,
  passkey_list, passkey_options, passkey_verify, passkey_remove, immutable_asset_path, is_browser_stream,
  owner_csp, login_page, waking_page, manage_page,
  android_page, android_style_hash, desktop_session, pair_page, pair_script_hash, devices_script, phone_geometry,
  page_cookie, page_redirect, page_sandbox, page_set_cookie,
  phone_offer, phone_pair, phone_device, phone_ticket, phone_revoke, phone_discovery, desktop_lending_view,
  quiet_credential, quiet_owner_can_defer, browser_reload_hint, revoke_browser, wake_receipt,
  external_wake_enabled, verify_external_wake, mcp_client_metadata,
  link_capture, link_discovery, link_file_limit, link_finish, link_goodbye, link_level, link_live,
  link_owner, link_pair_peer, link_revision, link_revoke_owner, link_spend, link_unlink } from "./pkg/omb_edge.js"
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
const wakeReply = status => new Response(null,{status,headers:{"cache-control":"no-store"}})
function ownerPage(status, body, extra={}) {
  return new Response(body,{status,headers:{
    "content-type":"text/html;charset=UTF-8","cache-control":"private, no-store, no-transform",
    // A no-referrer document sends Origin: null on a form POST.
    "referrer-policy":status===503 ? "no-referrer" : "same-origin",
    "x-content-type-options":"nosniff","x-robots-tag":"noindex, nofollow",
    "content-security-policy":owner_csp(status===200,status===503), ...extra,
  }})
}

// Validate again on POST. URL parsing alone would silently normalize
// backslashes, controls and dot segments before checking the destination.
function returnPath(site, value) {
  if (!value?.startsWith("/") || /^\/(?:\/|_omb\/login)/i.test(value) || value.includes("#")) return "/"
  try {
    const target=URL.parse(value,site)
    if (!target || target.origin!==site || target.pathname.startsWith("//")) return "/"
    const path=decodeURIComponent(target.pathname)
    if (/^\/(?:\/|_omb\/login)/i.test(path) || /[\p{Cc}\\]/u.test(decodeURIComponent(value))) return "/"
    if (path.includes("%") || path.startsWith("/api/owner-page-files/")) return "/"
    for (const name of target.searchParams.keys()) {
      if (/^(?:key|_?token|ticket|omb_page_code|credential|owner_key)$/i.test(name)) return "/"
    }
    return target.pathname+target.search
  } catch { return "/" }
}

function loginTarget(url, form) {
  const values=url.searchParams.getAll("next").concat(form?.getAll("next") ?? [])
  return values.length===1 ? returnPath(url.origin,values[0]) : "/"
}

function prompt(url) {
  const next=url.pathname==="/_omb/login" ? loginTarget(url) : returnPath(url.origin,url.pathname+url.search)
  return ownerPage(401,login_page(next))
}

// An empty href retries the current document without echoing a private query.
function retryPath(req) {
  const url=new URL(req.url)
  const current=url.pathname+url.search
  const path=returnPath(url.origin,current)
  return path===current ? path : ""
}
const unavailable = () => page(503, 'Home is unavailable. <a href="/">Try again</a>.', {"retry-after":"5"})
const powerUnavailable = (state="asleep",extra) => Response.json({error:state,...extra},{status:503,headers:{
  "cache-control":"no-store", "x-omb-cloud-power":state,
}})
const waiting = req => waiting_page(req.method, req.headers.has("upgrade"), req.headers.get("accept") || "")
  ? ownerPage(503,waking_page(retryPath(req)),{refresh:"5","retry-after":"5"})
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

const settings = env => ({ setting:name=>env[name] ?? "", now:()=>Date.now() })
const home = env => env.HOME.getByName("home")
const wakeArrival = "x-omb-edge-received-at"

async function receiveWake(req,env,io) {
  let body
  try { body = await bounded(req.body,256) } catch { return wakeReply(400) }
  // Only the Worker can dispatch to the object. Replace any client value
  // with the time this complete request was admitted, including on retry.
  const receivedAt = io ? Number(req.headers.get(wakeArrival)) : Date.now()
  const header = name => req.headers.get("x-omb-cloud-"+name) || ""
  const metadata = JSON.stringify({
    machine:header("machine"),timestamp:header("timestamp"),nonce:header("nonce"),
    signature:header("signature"),received_at:receivedAt,
  })
  const status = wake_receipt(io ?? settings(env),body,metadata,!!io)
  if (io || status!==204) return wakeReply(status)

  const headers = new Headers(req.headers)
  headers.set(wakeArrival,String(receivedAt))
  const signal = AbortSignal.timeout(5000)
  for (let attempt=0;attempt<2 && !signal.aborted;attempt++) {
    try {
      const reply = await home(env).fetch(req.url,{method:"POST",headers,body,signal})
      if (reply.status<500) return reply
      await reply.body?.cancel()
    } catch { /* Retry once with a fresh stub and the same authenticated bytes. */ }
  }
  console.warn("Home wake receipt storage unavailable")
  return wakeReply(503)
}

async function receiveExternalWake(req,env,io) {
  const config = io ?? settings(env)
  if (!external_wake_enabled(config)) return wakeReply(403)
  let body
  try { body = await bounded(req.body,4096) } catch { body = new Uint8Array() }
  const timestamp = req.headers.get("x-omb-wake-timestamp") ?? ""
  const signature = req.headers.get("x-omb-wake-signature") ?? ""
  const status = verify_external_wake(config,body,timestamp,signature)
  if (status!==200) return wakeReply(status)
  if (io) {
    let result
    try {
      result = await io.controller.external_wake(io,timestamp)
    } catch {
      boundedWarning("external_app_wake","storage")
      return wakeReply(503)
    }
    if (result!==200 && result!==202) return wakeReply(result)
    return Response.json({ok:true,woke:result===202},{headers:{"cache-control":"no-store"}})
  }
  try {
    return await home(env).fetch(req.url,{method:"POST",body,headers:{
      "content-type":"application/json","x-omb-wake-timestamp":timestamp,"x-omb-wake-signature":signature,
    }})
  } catch {
    boundedWarning("external_app_wake","controller")
    return wakeReply(503)
  }
}

function classify(req,env,url,io) {
  const h=req.headers
  const path=decodeURIComponent(url.pathname)
  return ingress(io ?? settings(env),JSON.stringify({
    site:url.origin, path, raw_path:url.pathname, query:!!url.search, search:url.search,
    canonical:req.url===url.origin+path, canonical_path:req.url===url.origin+path+url.search,
    token:url.searchParams.has("_token"), method:req.method, origin:h.get("origin"),
    page_codes:url.searchParams.getAll("omb_page_code"),
    mcp_oauth_states:url.searchParams.getAll("state"),
    cross_site:h.get("sec-fetch-site")==="cross-site", upgrade:h.has("upgrade"),
    html:waiting_page(req.method,h.has("upgrade"),h.get("accept") || ""),
    content_type:h.get("content-type") || "", cookies:h.get("cookie") || "",
    authorization:h.get("authorization") || "",
    has_cookie:h.has("cookie"), has_authorization:h.has("authorization"),
    fetch_site:h.get("sec-fetch-site"), fetch_mode:h.get("sec-fetch-mode"), fetch_dest:h.get("sec-fetch-dest"),
    background:h.get("x-omb-background"),
    computer_secret:h.get("x-omb-computer-secret"), content_encoding:h.has("content-encoding"),
  }),!!io)
}
export default {
  async fetch(req, env) {
    try {
      const url = new URL(req.url)
      if (!req.url.startsWith(url.origin + "/")) return denied()
      const route = classify(req,env,url)
      if (route === Route.Deny) return denied()
      if (route === Route.ExternalWake) return await receiveExternalWake(req,env)
      if (route === Route.Wake) return await receiveWake(req,env)
      if (route === Route.PairPage) return new Response(pair_page(),{headers:{
        "content-type":"text/html;charset=UTF-8","cache-control":"private, no-store, no-transform",
        "referrer-policy":"same-origin","x-content-type-options":"nosniff","x-robots-tag":"noindex, nofollow",
        "content-security-policy":"default-src 'none'; script-src 'sha256-"+pair_script_hash()+"'; style-src 'sha256-"+android_style_hash()+"'; connect-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'",
      }})
      if (route === Route.Android) return await android(req,env,url.origin)
      // The public phone reachability probe identifies the service only.
      if (route === Route.Identity) return Response.json({app:"openmausbot"},{headers:{"cache-control":"no-store"}})
      if (route === Route.McpClientMetadata) {
        const body = mcp_client_metadata(url.origin)
        return body ? new Response(body,{headers:{
          "content-type":"application/json; charset=utf-8","cache-control":"no-store",
          "referrer-policy":"no-referrer","x-content-type-options":"nosniff",
          "x-robots-tag":"noindex, nofollow",
        }}) : denied()
      }
      if (route === Route.Status) return await home(env).fetch("https://status.invalid/")
      if (route === Route.Export) return await home(env).fetch("https://export.invalid/"+url.pathname.split("/").at(-1))
      if (route === Route.Pause) return await home(env).fetch("https://pause.invalid/")
      if (route === Route.Activate) return await home(env).fetch("https://activate.invalid/",{method:"POST",body:await bounded(req.body,512)})
      if (route === Route.Login) {
        const form = new URLSearchParams(utf8(await bounded(req.body, 64*1024)))
        const cookie = login(env.OWNER_KEY, url.origin, form.get("key") || "", Date.now()/1000)
        return cookie ? page(303, "", {location:loginTarget(url,form), "set-cookie":cookie}) : denied()
      }
      if (route === Route.Prompt) return prompt(url)
      if (route === Route.Logout) return page(303,"",{location:"/",
        "set-cookie":"__Host-omb-edge=; Max-Age=0; HttpOnly; Secure; SameSite=Lax; Path=/",
      })
      if (route === Route.Manage) return ownerPage(200,manage_page(env.BOOKMARK_ORIGIN ?? "",url.origin))
      return await home(env).fetch(req)
    } catch { return unavailable() }
  },
  async scheduled(_, env) {
    await home(env).fetch("https://clock.invalid/")
  },
}

async function android(req,env,site) {
  let offer
  if (req.method==="POST") {
    try { if (utf8(await bounded(req.body,32))!=="create=1") return denied() }
    catch { return denied() }
    // Use the ordinary authenticated Home offer path. Only this fixed
    // request can be sent by the form. Home checks the admin session.
    const reply=await home(env).fetch(new Request(site+"/api/auth/pairing",{
      method:"POST",headers:{origin:site,cookie:req.headers.get("cookie"),"content-type":"application/json"},
      body:JSON.stringify({scopes:["admin","client"],ttlMs:120000,label:"Android"}),
    }))
    if (!reply.ok) return page(reply.status===503 ? 503 : 403,
      'Open <a href="/">Home</a> and sign in as the owner, then return to create a QR.')
    offer=utf8(await bounded(reply.body,65536))
  }
  const body=android_page(site,offer)
  if (!body) return unavailable()
  return new Response(body,{headers:{
    "content-type":"text/html;charset=UTF-8","cache-control":"private, no-store, no-transform",
    "referrer-policy":"same-origin","x-content-type-options":"nosniff","x-robots-tag":"noindex, nofollow",
    "content-security-policy":"default-src 'none'; style-src 'sha256-"+android_style_hash()+"'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
  }})
}

const pageOriginHeader="x-omb-page-origin"

const assetLimit=10*1024*1024
const assetTypes={
  js:["text/javascript","application/javascript"],css:["text/css"],woff2:["font/woff2"],
  svg:["image/svg+xml"],png:["image/png"],webp:["image/webp"],ico:["image/x-icon","image/vnd.microsoft.icon"],
}

function assetKey(req,url) {
  if (req.method!=="GET" || req.url!==url.origin+url.pathname || !immutable_asset_path(url.pathname) ||
      req.headers.has("upgrade") || req.headers.has("range") || req.headers.has("authorization") ||
      typeof caches==="undefined" || !caches.default) return
  return new Request(url.origin+url.pathname)
}

function staticType(key,response) {
  const type=response.headers.get("content-type")?.split(";")[0].trim().toLowerCase()
  return assetTypes[key.url.split(".").at(-1)].includes(type) ? type : null
}

async function cachedAsset(key) {
  try {
    const response=await caches.default.match(key)
    if (!response) return
    const type=staticType(key,response)
    if (!type || response.status!==200 || response.headers.has("set-cookie") ||
        response.headers.get("x-omb-static")!=="1") {
      response.body?.cancel().catch(()=>{})
      return
    }
    return new Response(response.body,{headers:{
      "content-type":type,"x-content-type-options":"nosniff","x-robots-tag":"noindex, nofollow",
      "content-security-policy":"default-src 'none'; frame-ancestors 'none'; base-uri 'none'; sandbox",
      "cache-control":"private, max-age=31536000, immutable","x-omb-edge-cache":"hit",
    }})
  } catch { /* Cache outages must not prevent ordinary visits. */ }
}

async function storeAsset(key,response) {
  // Inspect the original headers before proxy filtering hides private
  // cookies or replaces the upstream cache policy. Copy no session headers.
  const h=response.headers
  const type=staticType(key,response)
  if (response.status!==200 || !type || !response.body || h.has("set-cookie") ||
      h.has("content-range") || h.has("content-disposition") || h.has("location") ||
      h.has("content-encoding") || overLimit(h,assetLimit) ||
      (h.has("vary") && h.get("vary").toLowerCase()!=="accept-encoding")) return
  const directives=(h.get("cache-control") || "").toLowerCase().split(",").map(s=>s.trim())
  if (directives.some(s=>/^(?:private|no-store|no-cache)(?:\s|=|$)/.test(s)) ||
      !directives.some(s=>s==="immutable" || (/^max-age\s*=\s*\d+$/.test(s) && Number(s.split("=")[1])>=86400))) return
  const bytes=await bounded(response.clone().body,assetLimit)
  await caches.default.put(key,new Response(bytes,{headers:{
    "content-type":type,"cache-control":"public, max-age=31536000, immutable","x-omb-static":"1",
  }}))
}

async function proxy(req, env, {asset,ctx,native=false,signal,background=false,computerSecret,pageRead=false,botLink=false}={}) {
  const url = new URL(req.url)
  const headers = new Headers(req.headers)
  for (const key of [...headers.keys()]) {
    if (!forward_header(key) || (native && key.startsWith("x-openmausbot-"))) headers.delete(key)
  }
  const cookies = (headers.get("cookie") || "").split(";").filter(v => !private_cookie(v))
  headers.set("cookie", [...cookies, "_port_auth="+env.BOAT_PORT_AUTH].join("; "))
  headers.set("x-omb-runtime", env.RUNTIME_TOKEN)
  if (background) headers.set("x-omb-background","1")
  const level=req.headers.get("x-omb-bot-link")
  if (botLink && level && link_level(level)) headers.set("x-omb-bot-link",level)
  if (computerSecret) headers.set("x-omb-computer-secret",computerSecret)
  if (pageRead) headers.set(pageOriginHeader,url.origin)
  if (headers.has("origin") && !(pageRead && headers.get("origin")==="null")) {
    headers.set("origin",env.BOAT_ORIGIN)
  }
  // Home's own validators describe the original HTML, before the Devices
  // adapter. A 304 would leave a previously cached browser without it.
  if (url.origin===env.BOOKMARK_ORIGIN && url.pathname==="/" && req.method==="GET") {
    headers.delete("if-none-match")
    headers.delete("if-modified-since")
  }
  // Store only identity bytes, independent of the requesting browser's
  // encoding support. Encoded responses still stream through uncached.
  if (asset) headers.set("accept-encoding","identity")
  const response = await fetch(env.BOAT_ORIGIN + url.pathname + url.search, {
    method:req.method, body:req.body, headers, redirect:"manual", cache:"no-store", signal,
  })
  if (asset) ctx.waitUntil(storeAsset(asset,response).catch(()=>{}))
  const out = new Headers(response.headers)
  out.delete("x-omb-edge-cache")
  const location = out.get("location")
  if (botLink && (location || (response.status>=300 && response.status<400))) {
    response.body?.cancel().catch(()=>{})
    return wakeReply(502)
  }
  if (location) {
    if (/[\u0000-\u0020\u007f\\]/.test(location)) return denied()
    const target = URL.parse(location, req.url)
    if (!target) return denied()
    // Compare the written authority before URL parsing can hide credentials, ports or host aliases.
    const authority = /^(?:[a-z][a-z\d+.-]*:)?\/\/[^/?#]*/i.exec(location)?.[0]
    if (authority
      ? authority !== target.origin && authority !== "//" + target.host
      : /^[a-z][a-z\d+.-]*:/i.test(location)) return denied()
    if (!allow_redirect(settings(env),url.origin,target.origin,target.searchParams.has("_token"))) return denied()
    out.set("location", url.origin + target.pathname + target.search + target.hash)
  }
  out.delete("set-cookie")
  if (!native) for (const value of response.headers.getAll("set-cookie")) {
    if (!private_cookie(value)) out.append("set-cookie", value)
  }
  out.set("cache-control", "no-store, no-transform")
  return new Response(response.body, {status:response.status, headers:out, webSocket:response.webSocket})
}

// Keep the handle through the response body, including downstream backpressure.
async function passiveStream(io,req,streams,options) {
  const abort=new AbortController()
  const signal=AbortSignal.any([req.signal,abort.signal])
  const release=()=>streams.delete(abort)
  streams.add(abort)
  try {
    const response=await proxy(req,io.env,{...options,signal})
    if (abort.signal.aborted) {
      response.body?.cancel().catch(()=>{})
      release()
      return powerUnavailable()
    }
    if (!response.body) {
      release()
      return response
    }
    const {readable,writable}=new TransformStream()
    const reply=new Response(readable,response)
    // Sleep or idle cutoff is an orderly EOF for the renderer. Preserve unexpected
    // upstream failures and let downstream cancellation propagate normally.
    response.body.pipeTo(writable,{signal,preventAbort:true}).catch(error=>
      abort.signal.aborted ? writable.close() : writable.abort(error)
    ).then(release,release)
    return reply
  } catch (error) {
    release()
    if (abort.signal.aborted) return powerUnavailable()
    throw error
  }
}

const browserStream=(io,req)=>passiveStream(io,req,io.browserStreams)
const eventStream=(io,req,options)=>passiveStream(io,req,io.eventStreams,options)

async function pageRead(io, req, url, file) {
  const privateHeaders={
    "cache-control":"private, no-store, no-transform","referrer-policy":"no-referrer",
  }
  const empty=status=>new Response(null,{status,headers:privateHeaders})
  let admitted=false
  try {
    admitted=io.controller.begin_page_read(io)
  } catch {
    pageWarning("admission")
    return empty(503)
  }
  if (!admitted) return empty(503)
  const abort=new AbortController()
  const signal=AbortSignal.any([req.signal,abort.signal])
  const timer=setTimeout(()=>abort.abort(),6000)
  let released=false
  let streaming=false
  const release=()=>{
    if (released) return
    released=true
    clearTimeout(timer)
    signal.removeEventListener("abort",release)
    io.controller.end_background()
  }
  signal.addEventListener("abort",release,{once:true})
  let stage="home"
  try {
    const headers=new Headers()
    for (const name of ["origin","sec-fetch-mode","sec-fetch-dest"]) {
      if (req.headers.has(name)) headers.set(name,req.headers.get(name))
    }
    const cookie=file ? null : page_cookie(req.headers.get("cookie") || "")
    if (cookie) headers.set("cookie",cookie)
    const clean=new Request(req.url,{method:req.method,headers})
    const response=await proxy(clean,io.env,{signal,pageRead:true})
    stage="admission"
    const discard=status=>{
      response.body?.cancel().catch(()=>{})
      return empty(status)
    }
    if (signal.aborted || !io.controller.background_available(io,false)) {
      if (abort.signal.aborted) pageWarning("timeout")
      return discard(503)
    }
    if (response.headers.get(pageOriginHeader)!==url.origin) return discard(403)

    const out=new Headers(privateHeaders)
    const status=response.status
    const location=response.headers.get("location")
    if (location) {
      const target=new URL(location,url)
      if (target.origin!==url.origin || target.hash || target.searchParams.has("omb_page_code") ||
          !page_redirect(url.pathname,target.pathname,status)) return discard(403)
      const cookies=response.headers.getAll("set-cookie")
      if (!file && status===303) {
        if (!url.searchParams.has("omb_page_code") || cookies.length!==1 ||
            !page_set_cookie(cookies[0],url.pathname)) return discard(403)
        out.set("set-cookie",cookies[0])
      }
      out.set("location",location)
      response.body?.cancel().catch(()=>{})
      return new Response(null,{status,headers:out})
    }
    if (status!==200) return discard(status>=400 ? status : 403)
    const csp=response.headers.get("content-security-policy") || ""
    if (!page_sandbox(csp,url.origin)) return discard(403)
    for (const name of ["content-type","content-encoding","content-length","vary"]) {
      if (response.headers.has(name)) out.set(name,response.headers.get(name))
    }
    out.set("content-security-policy",csp)
    out.set("x-content-type-options","nosniff")
    if (file && headers.get("origin")==="null" && response.headers.get("access-control-allow-origin")==="null") {
      out.set("access-control-allow-origin","null")
    }
    if (!response.body) return new Response(null,{status,headers:out})
    // Keep power admission held while the stream is open, including
    // backpressure from the caller. Cancel upstream when the pipe ends.
    const {readable,writable}=new TransformStream()
    const reply=new Response(readable,{status,headers:out})
    response.body.pipeTo(writable,{signal}).then(release,()=>{
      if (abort.signal.aborted) pageWarning("timeout")
      release()
    })
    streaming=true
    return reply
  } catch {
    if (!req.signal.aborted) pageWarning(abort.signal.aborted ? "timeout" : stage)
    return empty(503)
  } finally {
    if (!streaming) release()
  }
}

async function mcpOAuthCallback(io, req) {
  const headers={
    "content-type":"text/plain; charset=utf-8",
    "cache-control":"private, no-store, no-transform",
    "referrer-policy":"no-referrer",
    "x-content-type-options":"nosniff",
    "x-robots-tag":"noindex, nofollow",
    "content-security-policy":"default-src 'none'; frame-ancestors 'none'; base-uri 'none'; sandbox",
  }
  const reply=(status,text)=>new Response(text,{status,headers})
  let admitted=false
  try {
    admitted=await io.controller.begin_mcp_callback(io)
  } catch {
    return reply(503,"Home is not ready for sign-in. Return to OpenMausBot and try again.")
  }
  if (!admitted) return reply(503,"Home is not ready for sign-in. Return to OpenMausBot and try again.")
  const signal=AbortSignal.any([req.signal,AbortSignal.timeout(10_000)])
  try {
    // Strip all client cookies and auth headers; stock Home authenticates
    // the public callback strictly by its single-use state secret.
    const clean=new Request(req.url,{method:"GET",headers:{accept:"text/plain"}})
    const response=await proxy(clean,io.env,{native:true,signal})
    const discard=status=>{
      response.body?.cancel().catch(()=>{})
      return reply(status,"Sign-in callback failed. Return to OpenMausBot and try again.")
    }
    if (signal.aborted || !io.controller.background_available(io,false)) return discard(503)
    const status=response.status
    const type=response.headers.get("content-type")?.split(";")[0].trim().toLowerCase()
    if (response.headers.has("location") || (status>=300 && status<400) || status>=500 || type!=="text/plain") {
      return discard(502)
    }
    const text=utf8(await bounded(response.body,4096))
    return reply(status,text)
  } catch {
    return reply(502,"Sign-in callback failed. Return to OpenMausBot and try again.")
  } finally {
    io.controller.end_background()
  }
}

const invalidPair = () => Response.json({code:"pairing_code_wrong",error:"Open a fresh invitation in Home settings."},
  {status:401,headers:{"cache-control":"no-store"}})
const utf8 = body => new TextDecoder("utf-8",{fatal:true}).decode(body)
const gzip = bytes => bytes[0]===0x1f && bytes[1]===0x8b

async function jsonBytes(response, limit) {
  const bytes=await bounded(response.body,limit)
  return response.headers.has("content-encoding") && gzip(bytes)
    ? bounded(new Response(bytes).body.pipeThrough(new DecompressionStream("gzip")),limit)
    : bytes
}

async function jsonReply(response,limit) {
  const bytes=await jsonBytes(response,limit)
  const headers=new Headers(response.headers)
  if (headers.has("content-encoding")) {
    for (const key of ["content-encoding","content-length","etag","last-modified"]) headers.delete(key)
  }
  return {response:new Response(response.body ? bytes : null,{status:response.status,headers}),bytes}
}

const sessionPath="/api/auth/session"
const discoveryPath="/.well-known/openmausbot/environment"
const authRefused = status => status===401 || status===403

// Fixed labels only. Bound noisy failures without writing anything to storage.
const nextWarning=new Map()
function boundedWarning(event,stage) {
  const key=event+":"+stage
  const now=Date.now()
  if (now < (nextWarning.get(key) ?? 0)) return
  nextWarning.set(key,now+60_000)
  console.warn(JSON.stringify({event,stage}))
}
const quietWarning=stage=>boundedWarning("quiet_read_failed",stage)
const pageWarning=stage=>boundedWarning("page_read_failed",stage)
const linkWarning=stage=>boundedWarning("bot_link_failed",stage)

async function quietRead(io,req,url) {
  const {origin,pathname}=url
  const authorization=req.headers.get("authorization") || ""
  const cookies=req.headers.get("cookie") || ""
  const credential=()=>quiet_credential(io,origin,cookies,authorization)
  const cookie=credential()
  if (cookie===undefined) return !authorization && quiet_owner_can_defer(io,origin,cookies)
    ? powerUnavailable("unconfirmed",{action:"reload_home",message:browser_reload_hint()}) : denied()
  // The renderer follows a cookie-auth refusal with an unmarked session
  // probe. Defer an admitted cookie read if its credential stops working.
  const lostCredential=()=>authorization ? denied() : powerUnavailable("unconfirmed")
  const limitReset=pathname==="/api/limit-resets"
  const signal=AbortSignal.any([req.signal,AbortSignal.timeout(
    limitReset || pathname.endsWith("/job") ? 30_000 : 10_000)])
  if (signal.aborted) return powerUnavailable("unconfirmed")
  const ready=limitReset
    ? await io.controller.begin_limit_resets(io).catch(stage=>{
      if (!req.signal.aborted && (stage==="provider" || stage==="power")) quietWarning(stage)
      return "unconfirmed"
    })
    : await io.controller.begin_background(io,pathname,true).catch(stage=>{
      if (!req.signal.aborted && (stage==="provider" || stage==="power")) quietWarning(stage)
      return null
    })
  if (limitReset ? ready!=="ready" : !ready) {
    return powerUnavailable(limitReset ? ready : ready===null ? "unconfirmed" : "asleep")
  }
  let stage
  let started=false
  let completed=false
  try {
    if (credential()===undefined) return lostCredential()
    if (!io.controller.background_available(io,true)) return powerUnavailable()
    signal.throwIfAborted()
    const headers=new Headers({accept:"application/json","accept-encoding":"gzip"})
    if (cookie) headers.set("cookie",cookie)
    if (authorization) headers.set("authorization",authorization)
    if (req.headers.has("origin")) headers.set("origin",origin)
    stage="home"
    // Stock Home starts an unawaited refresh on queryless /api/limit-resets.
    // Force refresh=1 on this gated quiet path so Home awaits completion while
    // the edge drain and runtime read guard remain held.
    const target=limitReset ? origin+"/api/limit-resets?refresh=1" : req.url
    started=true
    const upstream=await proxy(new Request(target,{headers}),io.env,{native:true,signal,background:true})
    stage="response"
    const {response}=await jsonReply(upstream,4*1024*1024)
    signal.throwIfAborted()
    completed=response.status!==502 && response.status!==504
    stage=undefined
    if (credential()===undefined) return lostCredential()
    if (!io.controller.background_available(io,false)) return powerUnavailable()
    if (response.status>=500 && response.headers.get("x-omb-cloud-power")!=="asleep") quietWarning("home")
    // A redirect could turn a poll into a fresh unmarked request.
    if (response.headers.has("location") || (!authorization && authRefused(response.status))) {
      return powerUnavailable("unconfirmed")
    }
    return response
  } catch {
    if (!req.signal.aborted && (stage || signal.aborted)) quietWarning(signal.aborted ? "timeout" : stage)
    return powerUnavailable("unconfirmed")
  } finally {
    if (limitReset) io.controller.finish_limit_resets(io,!started || completed)
    else io.controller.end_background()
  }
}

async function desktopBackground(io,req,route) {
  const cookie=desktop_session(io,req.headers.get("cookie"),false)
  if (!cookie) return denied()
  const {origin,pathname}=new URL(req.url)
  const ready=await io.controller.begin_background(io,pathname,false).catch(()=>null)
  if (!ready) return powerUnavailable(ready===null ? "unconfirmed" : "asleep")
  try {
    const live=()=>desktop_session(io,cookie,false)
    const post=req.method==="POST"
    const readSignal=AbortSignal.any([req.signal,AbortSignal.timeout(6000)])
    const call=async(path,method,signal,limit)=>{
      if (!live()) return {response:denied()}
      if (!io.controller.background_available(io,false)) return {response:powerUnavailable()}
      const sending=method==="POST"
      const request=new Request(origin+path,{
        method, body:sending ? req.body : undefined, headers:{
          ...(req.headers.has("origin") ? {origin} : {}),cookie,"accept-encoding":"gzip",...(sending ? {"content-type":"application/json"} : {}),
        },
      })
      const response=await proxy(request,io.env,{signal,background:true,
        computerSecret:sending ? req.headers.get("x-omb-computer-secret") : ""})
      return jsonReply(response,limit)
    }

    // Relay saved-server checks without changing the
    // stock reply or letting these background reads wake Home.
    const plain=pathname===discoveryPath || route===Route.DesktopStatus
    const descriptor=plain ? null : await call(discoveryPath,"GET",readSignal,16384)
    const answer=await call(plain ? pathname : sessionPath,"GET",readSignal,65536)
    if (!live()) return denied()
    if ((post || pathname===sessionPath) && answer.response.status===401) desktop_session(io,cookie,true)
    if (plain || !answer.response.ok) return answer.response

    if (descriptor.response.headers.get("x-omb-cloud-power")==="asleep") return descriptor.response
    const view=descriptor.response.ok
      && answer.response.headers.get("content-type")?.split(";")[0]==="application/json"
      && descriptor.response.headers.get("content-type")?.split(";")[0]==="application/json"
      && desktop_lending_view(io,cookie,utf8(answer.bytes),utf8(descriptor.bytes))
    if (!post) return view ? new Response(view,{headers:{
      "content-type":"application/json", "cache-control":"private, no-store, no-transform",
    }}) : answer.response
    if (!view) return denied()

    const result=await call(pathname,"POST",AbortSignal.any([req.signal,AbortSignal.timeout(25_000)]),4_000_000)
    if (!live()) return denied()
    if (result.response.status===401) desktop_session(io,cookie,true)
    return result.response
  } finally { io.controller.end_background() }
}

const linkFileLimit=link_file_limit()
const linkReply=(status,error="Link request refused.")=>Response.json({error},
  {status,headers:{"cache-control":"no-store"}})
const fileTooLarge=()=>linkReply(413,"a file may be at most 100 MB")

function overLimit(headers, limit) {
  const size=headers.get("content-length")
  return size!==null && (!/^\d+$/.test(size) || Number(size)>limit)
}

function capped(limit, onOverflow=()=>{}) {
  let total=0
  return new TransformStream({
    transform(chunk, controller) {
      total+=chunk.byteLength
      if (total>limit) {
        onOverflow()
        throw new RangeError("Link body too large")
      }
      controller.enqueue(chunk)
    },
  })
}

async function botLink(io,req,url,route) {
  const owner=route===Route.LinkOwner
  const invite=route===Route.LinkInvite
  const sync=route===Route.LinkSync
  const file=route===Route.LinkFile
  const discovery=route===Route.LinkDiscovery
  const sending=req.method==="POST"
  const upload=file && req.method==="PUT"
  const unlink=owner && req.method==="DELETE"
  const auth=req.headers.get("authorization") || ""
  const cookies=req.headers.get("cookie") || ""
  const cookie=()=>link_owner(io,url.origin,cookies)
  const live=()=>link_live(io,url.origin,auth,invite)
  if (owner ? !cookie() : !discovery && live()===undefined) return linkReply(403)
  if (upload && overLimit(req.headers,linkFileLimit)) return fileTooLarge()

  // Stock marks automatic owner pairing and unlink requests as background too.
  const background=!owner || req.headers.get("x-omb-background")==="1"
  let ready
  try {
    ready=background
      ? await (sync ? io.controller.begin_link_sync(io,url.pathname)
        : io.controller.begin_background(io,url.pathname,true))
      : await io.controller.cycle(io,true) && io.controller.begin_page_read(io)
  } catch (stage) {
    if (!req.signal.aborted) {
      linkWarning(stage==="provider" || stage==="power" ? stage : "provider")
    }
    return powerUnavailable("unconfirmed")
  }
  if (!ready) return powerUnavailable()

  const abort=new AbortController()
  const signal=AbortSignal.any([req.signal,abort.signal])
  const active={sync, abort, live:auth && !invite ? live : null}
  let streaming=false
  let tooLarge=false
  let pairingPeer
  let timer
  let stage="storage"
  const release=()=>{
    clearTimeout(timer)
    io.linkRequests.delete(active)
    if (pairingPeer) io.linkPairings.delete(pairingPeer)
    if (!sync) io.controller.end_background()
  }
  try {
    if (!io.controller.link_available(io)) return powerUnavailable()
    const lifetime=auth ? live() : Infinity
    const approvedCookie=owner ? cookie() : ""
    if (lifetime===undefined || (owner && !approvedCookie)) return linkReply(403)
    io.linkRequests.add(active)
    const timeout=file ? 600_000 : sync ? 40_000 : 30_000
    timer=setTimeout(()=>abort.abort(lifetime<=timeout ? "expired" : "timeout"),Math.min(lifetime,timeout))
    const revision=sending && !sync ? link_revision(io) : undefined
    const spent=invite ? link_spend(io,url.origin,auth) : undefined
    if (invite && spent===undefined) return linkReply(403)
    const headers=new Headers({"accept-encoding":file ? "identity" : "gzip"})
    for (const name of ["accept","content-type","origin","x-omb-bot-link"]) {
      if (req.headers.has(name)) headers.set(name,req.headers.get(name))
    }
    if (owner) headers.set("cookie",approvedCookie)
    if (auth) headers.set("authorization",auth)
    let body
    if (sending) {
      stage="body"
      const limit=sync ? 4*1024*1024 : 16*1024
      if (overLimit(req.headers,limit)) return linkReply(413)
      try { body=await bounded(req.body?.pipeThrough(capped(limit,()=>{tooLarge=true}),{signal}),limit) }
      catch (error) {
        if (tooLarge) return linkReply(413)
        if (!signal.aborted) return linkReply(400)
        throw error
      }
    } else if (upload) {
      stage="body"
      body=req.body?.pipeThrough(capped(linkFileLimit,()=>{
        tooLarge=true
        abort.abort("too large")
      }),{signal})
    }
    signal.throwIfAborted()
    stage="storage"
    if (owner ? !cookie() : auth && !invite && live()===undefined) return linkReply(403)
    if (!io.controller.link_available(io)) return powerUnavailable()
    let pairingBody
    if (sending && !sync) {
      if (!revision || link_revision(io)!==revision) return linkReply(403)
      pairingBody=utf8(body)
      const peer=link_pair_peer(pairingBody,spent)
      if (!peer) return linkReply(invite ? 403 : 400)
      // Home retains one session per peer. Keep concurrent pair replies
      // from overwriting the current grant in the order they arrive.
      if (io.linkPairings.has(peer)) return linkReply(409)
      io.linkPairings.add(peer)
      pairingPeer=peer
    }
    stage="home"
    const request=new Request(req.url,{method:req.method,headers,body})
    const response=await proxy(request,io.env,{native:!owner,signal,background,botLink:true})
    stage="response"
    const discard=reply=>{
      response.body?.cancel().catch(()=>{})
      return reply
    }
    if (tooLarge) return discard(fileTooLarge())
    if (signal.aborted) return discard(auth && !invite && live()===undefined ? linkReply(403) : powerUnavailable())
    if (auth && !invite) {
      if (live()===undefined) return discard(linkReply(403))
      if (authRefused(response.status) || response.ok) {
        const revoke=authRefused(response.status) || (sync && link_goodbye(body))
        if (!link_finish(io,url.origin,auth,revoke)) return discard(linkReply(403))
        if (revoke) {
          active.live=null
          io.abort_revoked_links()
        }
      }
    }

    if (sending && !sync && response.ok) {
      if (response.status!==200 || response.headers.get("content-type")?.split(";")[0]!=="application/json") {
        return discard(linkReply(502))
      }
      const reply=await jsonReply(response,16*1024)
      signal.throwIfAborted()
      if ((owner && !cookie()) ||
          !link_capture(io,url.origin,approvedCookie,pairingBody,utf8(reply.bytes),revision,spent)) {
        return linkReply(502)
      }
      io.abort_revoked_links()
      return reply.response
    }
    if (unlink && response.ok) {
      stage="storage"
      const peer=url.searchParams.get("computer")
      link_unlink(io,peer ? peer : undefined)
      io.abort_revoked_links()
    }
    if (discovery) {
      if (response.status!==200) return discard(powerUnavailable())
      const descriptor=link_discovery(utf8(await jsonBytes(response,16384)))
      if (!io.controller.link_available(io)) return powerUnavailable()
      return descriptor ? new Response(descriptor,{headers:{
        "content-type":"application/json","cache-control":"no-store",
      }}) : linkReply(404)
    }
    if (!response.body) return response
    if (file && !upload && response.ok && overLimit(response.headers,linkFileLimit)) {
      return discard(fileTooLarge())
    }
    // A held sync is cancellable even after headers. File transfers hold
    // admission through upload, download, and downstream backpressure.
    const {readable,writable}=file && !upload && response.ok ? capped(linkFileLimit) : new TransformStream()
    const reply=new Response(readable,{status:response.status,headers:response.headers})
    response.body.pipeTo(writable,{signal}).then(release,release)
    streaming=true
    return reply
  } catch {
    if (tooLarge) return upload ? fileTooLarge() : linkReply(413)
    if (abort.signal.reason==="revoked" || abort.signal.reason==="expired") return linkReply(403)
    if (abort.signal.reason!=="asleep" && !req.signal.aborted) {
      linkWarning(abort.signal.reason==="timeout" ? "timeout" : stage)
    }
    return powerUnavailable(abort.signal.reason==="asleep" ? "asleep" : "unconfirmed")
  } finally {
    if (!streaming) {
      abort.abort()
      release()
    }
  }
}

async function devicesShell(response) {
  const headers=new Headers(response.headers)
  let body=response.body
  if (headers.has("content-encoding")) {
    // Stock Home may gzip its proxied index. Fetch can also expose decoded
    // bytes with the original header. Never decompress plain HTML twice.
    const bytes=await bounded(body,1024*1024)
    body=gzip(bytes)
      ? new Response(bytes).body.pipeThrough(new DecompressionStream("gzip"))
      : bytes
  }
  for (const key of ["content-encoding","content-length","etag","last-modified"]) headers.delete(key)
  return new HTMLRewriter().on("head",{element(head) {
    head.prepend("<script>"+devices_script()+"</script>",{html:true})
  }}).transform(new Response(body,{headers}))
}

async function filesUsage(bucket, timeoutMs = 3000) {
  if (!bucket) return {available:false}
  let cursor, objectCount=0, totalBytes=0, fetched=false
  const deadline=Date.now()+timeoutMs
  try {
    for (let page=0;page<5;page++) {
      const remaining=deadline-Date.now()
      if (remaining<=0) return fetched ? {available:true,objectCount,totalBytes,truncated:true} : {available:false}
      let timer
      const result=await Promise.race([
        bucket.list({limit:1000,cursor}),
        new Promise((_,reject)=>{ timer=setTimeout(()=>reject(new Error("timeout")),remaining) }),
      ]).finally(()=>clearTimeout(timer))
      fetched=true
      for (const object of result.objects) {
        totalBytes+=object.size
        objectCount++
      }
      if (!result.truncated) return {available:true,objectCount,totalBytes,truncated:false}
      cursor=result.cursor
    }
    return {available:true,objectCount,totalBytes,truncated:true}
  } catch { return fetched ? {available:true,objectCount,totalBytes,truncated:true} : {available:false} }
}

const ownerHeaders = {
  "cache-control":"private, no-store", "x-content-type-options":"nosniff",
  "x-robots-tag":"noindex, nofollow",
}

async function passkeys(io,req,url,route) {
  const site=url.origin
  const register=url.pathname.startsWith("/_omb/passkeys/register/")
  const reply=(data,headers={})=>Response.json(data,{headers:{...ownerHeaders,...headers}})
  try {
    if (route===Route.PasskeyOptions) {
      const random=crypto.getRandomValues(new Uint8Array(32))
      return reply(JSON.parse(passkey_options(io,site,register,random)))
    }
    if (route===Route.PasskeyRemove) {
      return passkey_remove(io,site,url.pathname.split("/").at(-1)) ? reply({ok:true}) : denied()
    }
    const body=utf8(await bounded(req.body,register ? 16384 : 8192))
    if (classify(req,io.env,url,io)!==route) return denied()
    const cookie=await passkey_verify(io,site,register,body,req.headers.get("cookie") || "")
    if (register) return reply({ok:true})
    if (!cookie) return denied()
    const {next}=JSON.parse(body)
    const redirect=returnPath(site,typeof next==="string" ? next : "/")
    return reply({ok:true,redirect},{"set-cookie":cookie})
  } catch { return denied() }
}

async function dashboard(io,site) {
  const snapshot=()=>JSON.parse(io.controller.dashboard(io))
  const initial=snapshot()
  const live=initial.phase==="awake"
    ? io.controller.live_home(io).then(JSON.parse).catch(()=>({status:"unavailable"}))
    : {status:"asleep"}
  const [report,r2,wakeAt]=await Promise.all([
    live,
    filesUsage(io.env.FILES_BUCKET),
    Promise.resolve().then(()=>io.alarm_time()).catch(()=>null),
  ])
  const data=snapshot()
  // A pause, drain or replacement may have overtaken the reads.
  const home=data.phase==="awake" && initial.boatMachineId===data.boatMachineId
    ? report : {status:"asleep"}
  return Response.json({...data,wakeAt,home,r2,passkeys:JSON.parse(passkey_list(io,site))},{headers:ownerHeaders})
}

async function manualWake(io) {
  try { return wakeReply(await io.controller.manual_wake(io)) }
  catch { return wakeReply(503) }
}

// Read only small JSON replies involved in admission. Leave all other
// responses, including the live event stream, on the streaming path.
async function visit(io, req) {
  const url = new URL(req.url)
  const path = url.pathname
  const route = classify(req,io.env,url,io)
  if (route===Route.ExternalWake) return receiveExternalWake(req,io.env,io)
  if (route===Route.Wake) return receiveWake(req,io.env,io)
  if (route===Route.DesktopBackground || route===Route.DesktopStatus) {
    const response=await desktopBackground(io,req,route)
    if (route===Route.DesktopBackground && req.method==="GET" && authRefused(response.status) &&
        quiet_owner_can_defer(io,url.origin,req.headers.get("cookie") || "")) {
      return powerUnavailable("unconfirmed")
    }
    return response
  }
  if (route===Route.Ready) {
    return Response.json(JSON.parse(await io.controller.readiness(io)),{headers:ownerHeaders})
  }
  if (route===Route.ManageSettings) {
    let body
    try { body=utf8(await bounded(req.body,256)) }
    catch { return new Response(null,{status:400,headers:ownerHeaders}) }
    if (classify(req,io.env,url,io)!==Route.ManageSettings) return denied()
    return new Response(null,{status:io.controller.settings(io,body),headers:ownerHeaders})
  }
  if (route===Route.ManageData) return dashboard(io,url.origin)
  if ([Route.PasskeyOptions,Route.PasskeyVerify,Route.PasskeyRemove].includes(route)) {
    return passkeys(io,req,url,route)
  }
  if (route===Route.ManageWake) return manualWake(io)
  if (route===Route.QuietRead) return quietRead(io,req,url)
  if ([Route.LinkOwner,Route.LinkInvite,Route.LinkSync,Route.LinkFile,Route.LinkDiscovery].includes(route)) {
    return botLink(io,req,url,route)
  }
  if (route===Route.PageFile || route===Route.PageGrant) return pageRead(io,req,url,route===Route.PageFile)
  if (route===Route.McpOAuthCallback) return mcpOAuthCallback(io,req)
  const redeem = route === Route.DesktopPair
  const desktop = route === Route.Desktop
  const pairing = route === Route.Pair || redeem
  const device = route === Route.Device
  const auth = req.headers.get("authorization") || ""
  const bookmarkCookieVisit = route===Route.Visit && url.origin===io.env.BOOKMARK_ORIGIN && !auth
  if (route===Route.Discovery) {
    const body=phone_discovery(io)
    return body ? Response.json(JSON.parse(body),{headers:{"cache-control":"no-store"}}) : denied()
  }
  let payload
  if (pairing) {
    if (req.headers.has("content-encoding")) return denied()
    try { payload = utf8(await bounded(req.body,8192)) } catch { return denied() }
    if (!phone_pair(io,path,payload,undefined,redeem ? "" : undefined)) return invalidPair()
    const headers=new Headers({"content-type":"application/json"})
    if (redeem) headers.set("origin",url.origin)
    const agent=req.headers.get("user-agent")
    if (agent) headers.set("user-agent",agent)
    req = new Request(req.url,{method:"POST",body:payload,headers})
  } else if (desktop) {
    const cookie=desktop_session(io,req.headers.get("cookie"),false)
    // The owner key expires before the stock browser session. Keep its
    // ordinary sign-in prompt available when that cookie remains.
    if (!cookie) return req.method==="GET" && !req.headers.has("upgrade") &&
      ((path==="/" && !url.search) || (!path.startsWith("/api/") &&
        req.headers.get("sec-fetch-mode")==="navigate")) ? prompt(url) : denied()
    req = new Request(req.url,req)
    req.headers.set("cookie",cookie)
  } else if (device) {
    const tickets = url.searchParams.getAll("ticket")
    if (tickets.length && (tickets.length!==1 || path!=="/api/events" || req.method!=="GET")) return denied()
    if (!phone_device(io,auth,tickets[0])) return denied()
  } else if (route !== Route.Visit) return denied()
  const decoded = decodeURIComponent(path)
  const isEventStream = req.method==="GET" && !req.headers.has("upgrade") && decoded.toLowerCase()==="/api/events"
  if (desktop || route===Route.Visit) {
    const browser=req.method==="GET" && !req.headers.has("upgrade") && is_browser_stream(decoded)
    if (browser || isEventStream) {
      // Only authenticated cookie routes reach here. Phone tickets retain
      // their single-use admission and ordinary wake path below.
      if (!io.controller.stream_available(io,browser)) return powerUnavailable()
      return browser ? browserStream(io,req) : eventStream(io,req)
    }
    io.controller.human_activity(io)
  }
  // A desktop route alone is only a candidate. The exact grant check
  // above must succeed before touching the shared static cache.
  const asset=(desktop || route===Route.Visit) && assetKey(req,url)
  if (asset) {
    const hit=await cachedAsset(asset)
    if (classify(req,io.env,url,io)!==route ||
        (desktop && !desktop_session(io,req.headers.get("cookie"),false))) {
      hit?.body?.cancel().catch(()=>{})
      return denied()
    }
    if (hit) return hit
  }
  if (!await io.controller.cycle(io,true)) return waiting(req)
  if (route===Route.Visit) {
    // A deep-linked app document needs the same verified stock session as /.
    const appDocument=path==="/" || (req.headers.get("sec-fetch-mode")==="navigate" &&
      req.headers.get("sec-fetch-dest")==="document" && !decoded.toLowerCase().startsWith("/api/"))
    const cookie = await session(io,req.method,appDocument,req.headers.get("cookie") || "",req.headers.has("upgrade"),url.origin,bookmarkCookieVisit)
    if (cookie) return page(303,"",{location:retryPath(req) || "/", "set-cookie":cookie})
  }
  const response = device && isEventStream
    ? await eventStream(io,req,{native:true})
    : await proxy(req,io.env,{asset,ctx:io.ctx,native:device || (pairing && !redeem)})
  // Only extend the signed-in app shell. Never rewrite a JS bundle, user
  // document, iframe, error page, or the operator origin.
  if ((desktop || route===Route.Visit) && url.origin===io.env.BOOKMARK_ORIGIN &&
      path==="/" && req.method==="GET" && response.status===200 &&
      response.headers.get("content-type")?.split(";")[0]==="text/html") {
    return devicesShell(response)
  }
  if (req.method==="DELETE" && (response.ok || response.status===404) && /^\/api\/auth\/(pairing|sessions)\/[\w-]+$/.test(path)) {
    phone_revoke(io,path,"")
  }
  if ((desktop || route===Route.Visit) && !auth &&
      ((req.method==="POST" && path==="/api/auth/logout" && response.ok) ||
       (path===sessionPath && authRefused(response.status)))) {
    link_revoke_owner(io,req.headers.get("cookie") || "")
    io.abort_revoked_links()
  }
  if (device && ((req.method==="POST" && path==="/api/auth/logout" && response.ok) ||
      (path==="/api/auth/session" && response.status===401))) phone_revoke(io,path,auth)
  if ((desktop || bookmarkCookieVisit) && ((req.method==="POST" && path==="/api/auth/logout" && response.ok) ||
      (path==="/api/auth/session" && response.status===401))) desktop_session(io,req.headers.get("cookie") || "",true)
  if (route===Route.Visit && !auth && ((req.method==="POST" && path==="/api/auth/logout" && response.ok) ||
      (path===sessionPath && response.status===401))) revoke_browser(io,url.origin,req.headers.get("cookie") || "")
  if (redeem && !response.ok) return response.status>=500 ? unavailable() : invalidPair()
  if (!response.ok || req.method!=="POST") return response
  const offering = (route===Route.Visit || desktop) && url.origin===io.env.BOOKMARK_ORIGIN && path==="/api/auth/pairing"
  const ticket = device && path==="/api/auth/stream-ticket"
  if (!pairing && !offering && !ticket) return response
  const bytes = await bounded(response.body,65536)
  const reply = utf8(bytes)
  if (offering) {
    // Never wake or query Boat for anonymous discovery. Snapshot the public
    // metadata without any owner headers when an owner opens an invitation.
    let descriptor=""
    try {
      const request=new Request(url.origin+"/.well-known/openmausbot/environment")
      const info=await proxy(request,io.env,{native:true,signal:AbortSignal.timeout(3000)})
      if (info.ok) descriptor=utf8(await jsonBytes(info,16384))
    } catch { /* Older Homes can pair without discovery. */ }
    phone_offer(io,reply,descriptor)
    const geometry=phone_geometry(url.origin,reply)
    if (geometry) return Response.json({...JSON.parse(reply),bookmarkQr:JSON.parse(geometry)},
      {headers:{"cache-control":"private, no-store, no-transform"}})
  }
  if (redeem) {
    const cookies=response.headers.getAll("set-cookie")
    if (cookies.length!==1 || !phone_pair(io,path,payload,reply,cookies[0])) return invalidPair()
    return Response.json(JSON.parse(reply),{headers:{"cache-control":"no-store","set-cookie":cookies[0]}})
  }
  if (pairing && !phone_pair(io,path,payload,reply)) return invalidPair()
  if (ticket) phone_ticket(io,auth,reply)
  return Response.json(JSON.parse(reply),{status:response.status,headers:{"cache-control":"no-store"}})
}

export class Home {
  constructor(ctx, env) {
    this.ctx = ctx
    this.storage = ctx.storage
    this.env = env
    this.controller = new Controller(this)
    this.browserStreams = new Set()
    this.eventStreams = new Set()
    this.linkRequests = new Set()
    this.linkPairings = new Set()
  }

  abort_browser_streams() {
    const active=this.browserStreams.size>0
    for (const abort of this.browserStreams) abort.abort("asleep")
    this.browserStreams.clear()
    return active
  }

  abort_event_streams() {
    const active=this.eventStreams.size>0
    for (const abort of this.eventStreams) abort.abort("asleep")
    this.eventStreams.clear()
    return active
  }

  abort_link_sync() {
    let cancelled=false
    for (const request of this.linkRequests) {
      if (request.sync && !request.abort.signal.aborted) {
        request.abort.abort("asleep")
        cancelled=true
      }
    }
    return cancelled
  }

  abort_revoked_links() {
    for (const {live,abort} of this.linkRequests) {
      if (live && live()===undefined) abort.abort("revoked")
    }
  }

  async check_passkey(x,y,signature,message) {
    const key=await crypto.subtle.importKey("jwk",{kty:"EC",crv:"P-256",x,y},
      {name:"ECDSA",namedCurve:"P-256"},false,["verify"])
    // Enrollment validates the public point only. Assertions always
    // include both a DER-decoded signature and the signed bytes.
    if (signature===undefined && message===undefined) return true
    return crypto.subtle.verify({name:"ECDSA",hash:"SHA-256"},key,signature,message)
  }

  nonce() { return crypto.randomUUID().replaceAll("-","") }
  pairing_link(value) {
    // Parse the stock invite locally. Never fetch the URL.
    const url=URL.parse(value)
    if (!url || !["https:","openmausbot:"].includes(url.protocol)) return
    return url.searchParams.get("token") ?? url.searchParams.get("code") ??
      new URLSearchParams(url.hash.slice(1)).get("code")
  }
  now() { return Date.now() }
  external_wake_failed() { console.warn(JSON.stringify({event:"external_app_wake",status:503})) }
  setting(name) { return this.env[name] ?? "" }
  read(key) { return this.storage.kv.get(key) }
  write(key, value) { this.storage.kv.put(key, value) }
  delay(ms) { return new Promise(resolve=>setTimeout(resolve,ms)) }
  storage_bytes() { return this.storage.sql.databaseSize }
  chunk(key) { return this.storage.kv.get(key) }
  stage(index, bytes) {
    if (index < Number(this.read("committed") ?? 0)) throw new Error("Immutable chunk")
    this.storage.kv.put("chunk/"+index, bytes)
  }
  publish(key, receipt, first, end) {
    this.storage.transactionSync(()=>{
      if (this.read(key) !== undefined || first !== Number(this.read("committed") ?? 0)) throw new Error("Immutable pin")
      this.write("committed",String(end))
      this.write(key,receipt)
      this.write("head",receipt)
    })
  }
  confirm_resume(request, accepted) {
    this.storage.transactionSync(()=>{
      this.write("lastConfirmedQuickResume",request)
      this.write("resumeAccepted",accepted)
    })
  }
  commit_activation(previous, id, receipt, initialState) {
    this.storage.transactionSync(()=>{
      if (previous !== id) {
        this.write("retired/"+previous,"yes")
        this.write("state",initialState)
        this.write("machine",id)
      }
      this.write("activation",receipt)
      this.write("paused","no")
    })
  }
  alarm_time() { return this.storage.getAlarm() }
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
      if (max === 0) {
        r.body?.cancel().catch(()=>{})
        return [r.status, new Uint8Array(), []]
      }
      return [r.status, await bounded(r.body, max), r.headers.getAll("set-cookie")]
    } finally { clearTimeout(timer) }
  }

  async download(url, options, timeout, expected) {
    const abort = new AbortController()
    const timer = setTimeout(()=>abort.abort(), timeout)
    const close = () => { clearTimeout(timer); abort.abort() }
    try {
      const r = await fetch(url, {...JSON.parse(options), signal:abort.signal, redirect:"manual", cache:"no-store"})
      const length = r.headers.get("content-length")
      if (r.status !== 200 || (length !== null && length !== String(expected))) throw new Error("Invalid archive")
      const reader = r.body.getReader({mode:"byob"})
      return {
        close,
        async take(size) {
          const {value,done} = await reader.readAtLeast(size,new Uint8Array(size))
          return done ? new Uint8Array() : value
        },
      }
    } catch (error) {
      close()
      throw error
    }
  }

  async alarm() { await this.controller.cycle(this,false) }

  async fetch(req) {
    const origin = new URL(req.url).origin
    const json = (body,status=200)=>new Response(body,{status,headers:{"content-type":"application/json","cache-control":"no-store"}})
    if (origin === "https://pause.invalid") {
      const pauseId = this.controller.pause(this)
      return json(JSON.stringify({paused:true,pauseId}),pauseId ? 200 : 409)
    }
    if (origin === "https://activate.invalid") return json(await this.controller.activate(this,await req.text()))
    if (origin === "https://export.invalid") {
      const target = new URL(req.url).pathname.slice(1)
      if (target==="head") return json(export_head(this))
      const archive = export_archive(this,target)
      const {readable,writable} = new FixedLengthStream(archive.bytes)
      const source = new ReadableStream({
        pull(controller) {
          const chunk = archive.next_chunk()
          if (chunk) controller.enqueue(chunk)
          else controller.close()
        },
      })
      source.pipeTo(writable).finally(()=>archive.free()).catch(()=>{})
      return new Response(readable,{headers:{"content-type":"application/octet-stream","cache-control":"no-store, no-transform"}})
    }
    if (origin === "https://status.invalid") {
      return new Response(this.controller.status(this), {headers:{"content-type":"application/json","cache-control":"no-store"}})
    }
    if (origin === "https://clock.invalid") {
      await this.alarm()
      return new Response(null, {status:204})
    }
    return visit(this,req)
  }
}
