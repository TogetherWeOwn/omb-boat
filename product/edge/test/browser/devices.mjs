// Optional isolated Chromium check, only the synthetic workerd fixture.
import assert from "node:assert/strict"
import {Response} from "miniflare"

export async function deviceBrowser(t,{phoneFixture,windows,invitation,key,bookmark}) {
  const {chromium}=await import("playwright")
  const {PNG}=await import("pngjs")
  const {default:decode}=await import("jsqr")
  const browser=await chromium.launch()
  t.after(()=>browser.close())
  const lab=await phoneFixture(t)
  const stock=lab.phone
  let opens=0
  lab.phone=async(req,path,body)=>{
    if (path==="/api/auth/pairing" && req.method==="POST") opens++
    if (path==="/api/auth/pair" && req.method==="POST") {
      const parsed=JSON.parse(body)
      assert.equal(parsed.cookie,true)
      assert.equal(parsed.code,windows.code)
      assert.match(parsed.attemptId,/^[\da-f-]{36}$/)
      lab.expectedPair=parsed
    }
    if(path==="/" && req.headers.get("cookie").includes("app=active")) {
      return new Response("<!doctype html><html><head><title>Home</title></head><body><main></main></body></html>",{headers:{"content-type":"text/html; charset=utf-8","content-security-policy":"frame-ancestors 'none'","referrer-policy":"no-referrer"}})
    }
    return stock(req,path,body)
  }
  const login=await lab.login(bookmark)
  const loggedIn=async(path,opts)=> {
    if(path==="/") {
      const session=await lab.send("/_omb/login",{method:"POST",body:"key="+key,headers:{origin:bookmark,"content-type":"application/x-www-form-urlencoded"},redirect:"manual"},bookmark)
      return lab.mobile(path,{...opts,headers:{...opts.headers,cookie:session.headers.get("set-cookie").split(";")[0]+"; app=active; "+lab.session}})
    }
    return login(path,opts)
  }
  async function tab(owner) {
    const page=await browser.newPage()
    page.setDefaultTimeout(7500)
    page.on("pageerror",error=>console.error(error.name,error.message.slice(0,100)))
    await page.route("**/*",async route=>{
      const req=route.request()
      const url=new URL(req.url())
      if(url.origin!==bookmark) return route.abort()
      const headers=await req.allHeaders()
      delete headers["content-length"]
      delete headers.host
      if(owner) delete headers.cookie
      const result=await (owner ? loggedIn : lab.mobile)(url.pathname+url.search,{method:req.method(),headers,body:req.postData()??undefined,redirect:"manual"})
      const out=Object.fromEntries(result.headers)
      delete out["content-length"]
      await route.fulfill({status:result.status,headers:out,body:Buffer.from(await result.arrayBuffer())})
    })
    return page
  }
  const owner=await tab(true)
  await owner.goto(bookmark)
  await owner.evaluate(async()=>{
    // Stock AddDevicePanel and CodeCard markers. The card mounts after its request.
    const host=document.createElement("section")
    host.dataset.addPanel=""
    host.dataset.addStep="phone"
    document.querySelector("main").append(host)
    const result=await fetch("/api/auth/pairing",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({scopes:["admin","client"]})})
    const offer=await result.json()
    host.innerHTML='<div data-pair-panel="phone"><div style="width:196px;background:white" data-pair-qr><svg></svg></div><span data-pairing-code></span><button data-copy-link>Copy link</button></div>'
    host.querySelector("span").textContent=offer.code
  })
  await owner.locator("[data-pair-qr] svg path").waitFor()
  const pixels=PNG.sync.read(await owner.locator("[data-pair-qr]").screenshot())
  const qr=decode(new Uint8ClampedArray(pixels.data),pixels.width,pixels.height)
  assert.ok(qr)
  const native=new URL(qr.data)
  assert.equal(native.protocol,"openmausbot:")
  assert.equal(native.searchParams.get("address"),bookmark)
  assert.equal(native.searchParams.get("token"),invitation.credential)
  await owner.context().grantPermissions(["clipboard-read","clipboard-write"],{origin:bookmark})
  await owner.locator("[data-copy-link]").click()
  assert.equal(await owner.evaluate(()=>navigator.clipboard.readText()),qr.data)
  assert.equal(opens,1)
  await owner.evaluate(()=>{
    const host=document.querySelector("[data-add-panel]")
    host.dataset.addStep="computer"
    host.innerHTML='<div data-add-card><p>Cloud sign in</p></div>'
  })
  await owner.getByRole("button",{name:"Create computer link"}).click()
  const link=await owner.getByLabel("Private pairing link").inputValue()
  assert.equal(link,bookmark+"/pair#code="+invitation.code)
  assert.equal(opens,2)
  const desktop=await tab(false)
  await desktop.addInitScript(()=>{window.ogb={workspaces:{}}})
  await desktop.goto(link)
  await desktop.waitForURL(bookmark+"/")
  assert.equal(await desktop.title(),"Home")
  await desktop.reload()
  assert.equal(await desktop.title(),"Home")
  const cookies=await desktop.context().cookies()
  assert.equal(cookies.length,1)
  assert.ok(cookies[0].httpOnly && cookies[0].secure)
  const browserTab=await tab(false)
  await browserTab.goto(link)
  assert.equal(browserTab.url(),bookmark+"/pair")
  await browserTab.getByRole("button",{name:"Connect"}).click()
  await browserTab.getByText(/already used/).waitFor()
}
