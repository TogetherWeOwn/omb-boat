// Bookmark-only DOM bridge for the stock Cloud Home Devices panels.
// No global session state, storage, external resources or bundle edits.
(() => {
  const request = window.fetch.bind(window)
  const offers = "/api/auth/pairing"
  const phone = '[data-pair-panel="phone"]'
  const computer = '[data-add-panel][data-add-step="computer"] [data-add-card]'
  const linkFor = code => location.origin + "/pair#code=" + code
  let pending, active

  // The phone and computer cards request identical offers. Match the exact
  // displayed code before using the QR. Never put secrets into HTML strings.
  function showPhone({code, url, inviteUrl, bookmarkQr, expiresAt}) {
    if (!bookmarkQr || url !== linkFor(code) || !(expiresAt > Date.now())) return
    const {side, path} = bookmarkQr
    if (!Number.isInteger(side) || side < 21 || side > 185 || !/^[0-9 Mhvz-]+$/.test(path)) return
    const end = Date.now() + 5000
    function render() {
      const panel = document.querySelector(phone)
      if (!panel || panel.querySelector("[data-pairing-code]")?.textContent !== code) return false
      const slot = panel.querySelector("div[data-pair-qr]")
      if (!slot) return false
      const ns = "http://www.w3.org/2000/svg"
      const svg = document.createElementNS(ns,"svg")
      svg.setAttribute("viewBox","0 0 "+side+" "+side)
      svg.setAttribute("width","196")
      svg.setAttribute("height","196")
      svg.setAttribute("shape-rendering","crispEdges")
      const ink = document.createElementNS(ns,"path")
      ink.setAttribute("d",path)
      ink.setAttribute("fill","#111")
      svg.append(ink)
      // React retains ownership of its original SVG and removes the entire
      // plate when the panel closes. No second invitation is needed.
      const root = slot.shadowRoot || slot.attachShadow({mode:"open"})
      root.replaceChildren(svg)
      // The app scanner and the phone's Copy link action must agree.
      // Only a Worker-validated direct invitation has bookmarkQr.
      const copy = panel.querySelector("button[data-copy-link]")
      if (copy) {
        const label = copy.textContent
        copy.onclick = async event => {
          if (panel.querySelector("[data-pairing-code]")?.textContent !== code || Date.now() >= expiresAt) return
          event.preventDefault()
          event.stopPropagation()
          try {
            await navigator.clipboard.writeText(inviteUrl)
            copy.textContent = "Copied"
          } catch { copy.textContent = "Scan the QR instead" }
          setTimeout(() => { copy.textContent = label }, 2000)
        }
      }
      return true
    }
    function ready() {
      if (!render() && Date.now() < end) setTimeout(ready,80)
    }
    ready()
  }

  window.fetch = function(input, init) {
    const reply = request(input, init)
    const target = input instanceof Request ? input.url : String(input)
    if ((init?.method || input?.method) === "POST" &&
        (target === offers || target === location.origin + offers) &&
        document.querySelector('[data-add-step="phone"]')) {
      reply.then(r => { if (r.ok) return r.clone().json().then(showPhone) }).catch(() => {})
    }
    return reply
  }

  // Cloud Home normally assumes the vendor account will discover the
  // computer. Give a personal self-hosted Home its own stock invitation.
  function close() {
    const previous = active
    active = null
    if (!previous) return
    clearTimeout(previous.timer)
    previous.box.remove()
    previous.hint.hidden = false
    if (previous.id) cancel(previous.id)
  }
  function cancel(id) {
    request(offers + "/" + encodeURIComponent(id), {method:"DELETE", redirect:"error"}).catch(() => {})
  }
  async function check(item) {
    if (active !== item) return
    if (Date.now() >= item.expiresAt) return finish(item,"Code expired. Create a fresh link.")
    if (!document.hidden) {
      try {
        const response = await request(offers,{cache:"no-store",redirect:"error"})
        const data = response.ok && await response.json()
        if (active !== item) return
        if (Array.isArray(data.pairings) && !data.pairings.some(p => p.id === item.id)) {
          return finish(item,"Link closed. Check Devices for your computer.")
        }
      } catch { /* Leave the time limit in force during a transient outage. */ }
    }
    if (active === item) item.timer = setTimeout(() => check(item),3000)
  }
  function finish(item,message) {
    item.id = null
    item.box.replaceChildren(item.start,item.state)
    item.start.disabled = false
    item.state.textContent = message
  }
  async function create(item) {
    item.start.disabled = true
    item.state.textContent = "Creating a private link…"
    try {
      const response = await request(offers,{method:"POST",redirect:"error",headers:{"content-type":"application/json"},
        body:JSON.stringify({scopes:["admin","client"],ttlMs:120000})})
      if (!response.ok) throw Error()
      const {id,code,url,expiresAt} = await response.json()
      if (!/^[\w-]{1,80}$/.test(id) || !/^[A-Z2-9]{4}(-[A-Z2-9]{4}){2}$/.test(code) ||
          url !== linkFor(code) || !(expiresAt > Date.now())) throw Error()
      if (active !== item || !item.box.isConnected) return cancel(id)
      Object.assign(item,{id,expiresAt})
      const link = document.createElement("input")
      link.readOnly = true
      link.setAttribute("aria-label","Private pairing link")
      link.value = url
      link.onfocus = () => link.select()
      const copy = document.createElement("button")
      copy.type = "button"
      copy.className = "ui-button ui-button-sm"
      copy.textContent = "Copy pairing link"
      copy.onclick = async () => {
        try {
          await navigator.clipboard.writeText(url)
          copy.textContent = "Copied"
        } catch { link.focus(); link.select(); copy.textContent = "Select and copy the link" }
      }
      item.state.textContent = "In the desktop app, choose ＋ → Connect to another computer and paste this link. Or enter " +
        location.host + " and " + code + ". Keep this panel open. The link expires in two minutes."
      item.box.replaceChildren(item.state,link,copy)
      item.timer = setTimeout(() => check(item),3000)
    } catch { finish(item,"Could not create a link. Check that you are signed in as the owner and try again.") }
  }
  function update() {
    pending = false
    const card = document.querySelector(computer)
    if (active && active.box.isConnected && active.box.parentNode === card) return
    close()
    // Leave the native non-cloud form and connected state untouched.
    if (!card || card.childElementCount !== 1 || card.firstElementChild.tagName !== "P") return
    const hint = card.firstElementChild
    const box = document.createElement("section")
    box.className = "flex flex-col gap-3 text-[13px]"
    const start = document.createElement("button")
    start.type = "button"
    start.className = "ui-button ui-button-sm"
    start.textContent = "Create computer link"
    const state = document.createElement("p")
    state.setAttribute("role","status")
    state.textContent = "Only connect computers you control. This link grants owner access."
    const item = {box,hint,state,start}
    start.onclick = () => create(item)
    box.append(state,start)
    hint.hidden = true
    card.append(box)
    active = item
  }
  new MutationObserver(changes => {
    if (pending) return
    if (!active && !changes.some(m => m.type === "attributes" ||
        Array.from(m.addedNodes).some(n => n.nodeType === 1 &&
          (n.matches("[data-add-panel],[data-add-card]") || n.querySelector("[data-add-panel]"))))) return
    pending = true
    queueMicrotask(update)
  }).observe(document.documentElement,{childList:true,subtree:true,attributes:true,attributeFilter:["data-add-step"]})
})()
