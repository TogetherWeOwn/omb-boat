import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"

function loadTabs(runDir) {
  const path = join(runDir, "tabs.json")
  if (!existsSync(path)) return { tabs: {} }
  return JSON.parse(readFileSync(path, "utf8"))
}

function saveTabs(runDir, data) {
  const path = join(runDir, "tabs.json")
  const tmp = `${path}.tmp`
  writeFileSync(tmp, JSON.stringify(data, null, 2) + "\n", { mode: 0o600 })
  renameSync(tmp, path)
}

async function cdpCall(state, payload) {
  const res = await fetch(`http://127.0.0.1:${state.controlPort}/cdp`, {
    method: "POST",
    headers: {
      authorization: `Bearer ${state.controlToken}`,
      "content-type": "application/json",
    },
    body: JSON.stringify(payload),
  })
  const data = await res.json()
  if (!res.ok) throw new Error(data.error || `CDP call failed (${res.status})`)
  return data
}

async function resolveTab(state, tabName = "default") {
  const store = loadTabs(state.runDir)
  const targets = await (await fetch(`${state.cdpOrigin}/json/list`)).json()
  let targetId = store.tabs[tabName]?.targetId
  let target = targetId && targets.find(t => t.id === targetId && t.type === "page")
  if (!target && tabName === "default") {
    target = targets.find(t => t.type === "page")
    if (target) {
      store.tabs.default = { targetId: target.id }
      saveTabs(state.runDir, store)
    }
  }
  if (!target) {
    throw new Error(`No browser tab named "${tabName}". Create one with: control-omb-boat browser tab new ${tabName}`)
  }
  return { target, store }
}

export async function resolveTabTargetId(state, tabName = "default") {
  const { target } = await resolveTab(state, tabName)
  return target.id
}

export async function createTab(state, tabName, { isolated = false, desktopBridge = false } = {}) {
  let browserContextId
  if (isolated) {
    const { result } = await cdpCall(state, { targetId: "browser", method: "Target.createBrowserContext" })
    browserContextId = result.browserContextId
  }
  const { result: created } = await cdpCall(state, {
    targetId: "browser",
    method: "Target.createTarget",
    params: {
      url: "about:blank",
      ...(browserContextId ? { browserContextId } : {}),
    },
  })
  if (desktopBridge) {
    await cdpCall(state, {
      targetId: created.targetId,
      method: "Page.addScriptToEvaluateOnNewDocument",
      params: { source: "window.ogb = { workspaces: {} };" },
    })
  }
  const store = loadTabs(state.runDir)
  store.tabs[tabName] = { targetId: created.targetId, browserContextId: browserContextId || null, desktopBridge }
  saveTabs(state.runDir, store)
  return { tab: tabName, targetId: created.targetId, isolated, desktopBridge }
}

async function sendTab(state, targetId, method, params = {}, extra = {}) {
  const { result } = await cdpCall(state, { targetId, method, params, ...extra })
  return result
}

async function drainEvents(state, targetId) {
  return cdpCall(state, { targetId, drainEvents: true })
}

async function evalValue(state, targetId, expression, extra = {}) {
  const res = await sendTab(state, targetId, "Runtime.evaluate", {
    expression,
    awaitPromise: true,
    returnByValue: true,
  }, extra)
  if (res.exceptionDetails) {
    const msg = res.exceptionDetails.exception?.description || res.exceptionDetails.text || "evaluation failed"
    throw new Error(msg)
  }
  return res.result?.value
}

function finderScript({ role, name, label }) {
  return `(() => {
    const wantRole = ${JSON.stringify(role || null)}
    const wantName = ${JSON.stringify(name || null)}
    const wantLabel = ${JSON.stringify(label || null)}
    const norm = s => (s || "").replace(/\\s+/g, " ").trim()
    function isVisible(el) {
      if (!el || el.hidden) return false
      const style = getComputedStyle(el)
      if (style.display === "none" || style.visibility === "hidden") return false
      const rect = el.getBoundingClientRect()
      return rect.width > 0 && rect.height > 0
    }
    function labelText(el) {
      const aria = el.getAttribute("aria-label")
      if (aria) return norm(aria)
      const labelledBy = el.getAttribute("aria-labelledby")
      if (labelledBy) {
        return norm(labelledBy.split(/\\s+/).map(id => document.getElementById(id)?.textContent || "").join(" "))
      }
      if (el.labels && el.labels.length) {
        return norm(Array.from(el.labels, l => l.textContent).join(" "))
      }
      return ""
    }
    function accessibleName(el) {
      const lbl = labelText(el)
      if (lbl) return lbl
      const clone = el.cloneNode(true)
      for (const hidden of clone.querySelectorAll('[aria-hidden="true"]')) hidden.remove()
      return norm(clone.textContent || el.value || el.getAttribute("title") || "")
    }
    function implicitRole(el) {
      const explicit = el.getAttribute("role")
      if (explicit) return explicit.toLowerCase()
      const tag = el.tagName.toLowerCase()
      if (tag === "button") return "button"
      if (tag === "a" && el.hasAttribute("href")) return "link"
      if (tag === "select") return "combobox"
      if (tag === "textarea") return "textbox"
      if (tag === "input") {
        const type = (el.getAttribute("type") || "text").toLowerCase()
        if (type === "submit" || type === "button") return "button"
        if (type === "checkbox") return "checkbox"
        return "textbox"
      }
      if (/^h[1-6]$/.test(tag)) return "heading"
      return tag
    }
    const all = Array.from(document.querySelectorAll("*")).filter(isVisible)
    if (wantLabel) {
      const controls = all.filter(el => ["INPUT", "SELECT", "TEXTAREA"].includes(el.tagName))
      return controls.find(el => labelText(el) === wantLabel)
        || controls.find(el => labelText(el).includes(wantLabel))
        || null
    }
    const byRole = all.filter(el => !wantRole || implicitRole(el) === wantRole.toLowerCase())
    if (!wantName) return byRole[0] || null
    return byRole.find(el => accessibleName(el) === wantName)
      || byRole.find(el => accessibleName(el).includes(wantName))
      || null
  })()`
}

async function waitForLoad(state, targetId, timeoutMs = 10_000) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    const ready = await evalValue(state, targetId, "document.readyState").catch(() => "")
    if (ready === "complete") return
    await new Promise(r => setTimeout(r, 80))
  }
}

export async function gotoPage(state, tabName, url) {
  const targetId = await resolveTabTargetId(state, tabName)
  await drainEvents(state, targetId)
  await sendTab(state, targetId, "Page.navigate", { url })
  await new Promise(r => setTimeout(r, 250))
  await waitForLoad(state, targetId, 10_000)
  await new Promise(r => setTimeout(r, 150))
  const info = await evalValue(state, targetId, `({
    url: location.href,
    title: document.title,
    secure: window.isSecureContext,
  })`)
  const { pageErrors } = await drainEvents(state, targetId)
  return { ...info, pageErrors }
}

export async function reloadPage(state, tabName) {
  const targetId = await resolveTabTargetId(state, tabName)
  await drainEvents(state, targetId)
  await sendTab(state, targetId, "Page.reload")
  await new Promise(r => setTimeout(r, 250))
  await waitForLoad(state, targetId, 10_000)
  await new Promise(r => setTimeout(r, 150))
  const info = await evalValue(state, targetId, `({ url: location.href, title: document.title })`)
  const { pageErrors } = await drainEvents(state, targetId)
  return { ...info, pageErrors }
}

export async function clickElement(state, tabName, selector, { acceptDialog = false } = {}) {
  const targetId = await resolveTabTargetId(state, tabName)
  await drainEvents(state, targetId)
  const clicked = await evalValue(
    state,
    targetId,
    `(() => {
      const el = ${finderScript(selector)}
      if (!el) return { found: false }
      if (el.disabled) return { found: true, disabled: true, tag: el.tagName }
      el.scrollIntoView({ block: "center" })
      el.focus()
      el.click()
      return { found: true, disabled: false, tag: el.tagName, text: (el.textContent || "").trim() }
    })()`,
    { dialogAccept: Boolean(acceptDialog) }
  )
  if (!clicked.found) throw new Error(`Element not found for ${JSON.stringify(selector)}`)
  if (clicked.disabled) throw new Error(`Element is disabled for ${JSON.stringify(selector)}`)
  await new Promise(r => setTimeout(r, 400))
  await waitForLoad(state, targetId, 5000)
  const info = await evalValue(state, targetId, `({ url: location.href, title: document.title })`).catch(() => ({}))
  const { pageErrors, dialogs } = await drainEvents(state, targetId)
  return { clicked, dialogs, ...info, pageErrors }
}

export async function fillElement(state, tabName, selector, value) {
  const targetId = await resolveTabTargetId(state, tabName)
  await drainEvents(state, targetId)
  const prep = await evalValue(state, targetId, `(() => {
    const el = ${finderScript(selector)}
    if (!el) return { found: false }
    if (el.disabled || el.readOnly) return { found: true, blocked: true }
    el.focus()
    el.value = ""
    return { found: true, blocked: false, id: el.id || "", name: el.name || "" }
  })()`)
  if (!prep.found) throw new Error(`Input not found for ${JSON.stringify(selector)}`)
  if (prep.blocked) throw new Error(`Input is disabled or readOnly for ${JSON.stringify(selector)}`)
  await sendTab(state, targetId, "Input.insertText", { text: value })
  await evalValue(state, targetId, `(() => {
    const el = ${finderScript(selector)}
    if (el) {
      el.dispatchEvent(new Event("input", { bubbles: true }))
      el.dispatchEvent(new Event("change", { bubbles: true }))
    }
  })()`)
  const { pageErrors } = await drainEvents(state, targetId)
  return { filled: true, field: prep, pageErrors }
}

export async function selectOption(state, tabName, selector, value) {
  const targetId = await resolveTabTargetId(state, tabName)
  await drainEvents(state, targetId)
  const result = await evalValue(state, targetId, `(() => {
    const el = ${finderScript(selector)}
    if (!el || el.tagName !== "SELECT") return { found: false }
    if (el.disabled) return { found: true, disabled: true }
    const opt = Array.from(el.options).find(o => o.value === ${JSON.stringify(value)} || o.textContent.trim() === ${JSON.stringify(value)})
    if (!opt) return { found: true, missingOption: true }
    el.focus()
    el.value = opt.value
    el.dispatchEvent(new Event("input", { bubbles: true }))
    el.dispatchEvent(new Event("change", { bubbles: true }))
    return { found: true, selected: opt.value, label: opt.textContent.trim() }
  })()`)
  if (!result.found) throw new Error(`Select element not found for ${JSON.stringify(selector)}`)
  if (result.disabled) throw new Error(`Select element is disabled for ${JSON.stringify(selector)}`)
  if (result.missingOption) throw new Error(`Option "${value}" not found`)
  await new Promise(r => setTimeout(r, 300))
  const { pageErrors } = await drainEvents(state, targetId)
  return { ...result, pageErrors }
}

export async function waitCondition(state, tabName, { text, role, name, label, urlContains, timeoutMs = 10_000 }) {
  const targetId = await resolveTabTargetId(state, tabName)
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    const matched = await evalValue(state, targetId, `(() => {
      const urlOk = ${JSON.stringify(urlContains || null)}
        ? location.href.includes(${JSON.stringify(urlContains || "")})
        : true
      const textOk = ${JSON.stringify(text || null)}
        ? (document.body?.innerText || "").includes(${JSON.stringify(text || "")})
        : true
      const elemOk = ${JSON.stringify(Boolean(role || name || label))}
        ? Boolean(${finderScript({ role, name, label })})
        : true
      return urlOk && textOk && elemOk
        ? { ok: true, url: location.href, title: document.title }
        : { ok: false }
    })()`).catch(() => ({ ok: false }))
    if (matched.ok) {
      const { pageErrors } = await drainEvents(state, targetId)
      return { ...matched, pageErrors }
    }
    await new Promise(r => setTimeout(r, 150))
  }
  const diag = await evalValue(state, targetId, `({
    url: location.href,
    title: document.title,
    snippet: (document.body?.innerText || "").slice(0, 400),
  })`).catch(() => ({}))
  throw new Error(`Wait timed out after ${timeoutMs}ms: ${JSON.stringify({ text, role, name, label, urlContains, diag })}`)
}

export async function readInputValue(state, tabName, selector) {
  const targetId = await resolveTabTargetId(state, tabName)
  const res = await evalValue(state, targetId, `(() => {
    const el = ${finderScript(selector)}
    if (!el) return { found: false }
    return { found: true, value: el.value ?? el.textContent ?? "" }
  })()`)
  if (!res.found) throw new Error(`Element not found for ${JSON.stringify(selector)}`)
  return res
}

export async function captureAriaSnapshot(state, tabName, outPath) {
  const targetId = await resolveTabTargetId(state, tabName)
  const meta = await evalValue(state, targetId, `({ url: location.href, title: document.title, secure: window.isSecureContext })`)
  const { nodes } = await sendTab(state, targetId, "Accessibility.getFullAXTree")
  const byId = new Map(nodes.map(n => [n.nodeId, n]))
  const lines = [`# ${meta.title}`, `url: ${meta.url}`, `secureContext: ${meta.secure}`, ""]

  function walk(nodeId, depth) {
    const node = byId.get(nodeId)
    if (!node) return
    const role = node.role?.value || ""
    const name = (node.name?.value || "").replace(/\s+/g, " ").trim()
    const value = node.value?.value
    const skip = node.ignored || role === "none" || role === "generic" || role === "InlineTextBox"
    if (!skip) {
      const parts = [`${"  ".repeat(depth)}- ${role}`]
      if (name) parts.push(JSON.stringify(name))
      if (value !== undefined && value !== "" && String(value) !== name) {
        parts.push(`value=${JSON.stringify(String(value))}`)
      }
      const props = (node.properties || [])
        .filter(
          p => ["disabled", "selected", "checked", "expanded", "invalid"].includes(p.name)
            && p.value?.value
            && p.value.value !== "false"
            && p.value.value !== "none"
        )
        .map(p => p.name)
      if (props.length) parts.push(`[${props.join(", ")}]`)
      lines.push(parts.join(" "))
    }
    const nextDepth = skip ? depth : depth + 1
    for (const childId of node.childIds || []) walk(childId, nextDepth)
  }

  if (nodes.length) walk(nodes[0].nodeId, 0)
  const text = lines.join("\n") + "\n"
  if (outPath) {
    mkdirSync(dirname(outPath), { recursive: true })
    writeFileSync(outPath, text, "utf8")
  }
  return { ...meta, outPath: outPath || null, snapshot: text }
}

export async function captureScreenshot(state, tabName, outPath) {
  if (!outPath) throw new Error("screenshot requires --out <path>")
  const targetId = await resolveTabTargetId(state, tabName)
  const meta = await evalValue(state, targetId, `({ url: location.href, title: document.title })`)
  const { data } = await sendTab(state, targetId, "Page.captureScreenshot", {
    format: "png",
    captureBeyondViewport: true,
  })
  const bytes = Buffer.from(data, "base64")
  mkdirSync(dirname(outPath), { recursive: true })
  writeFileSync(outPath, bytes)
  return { ...meta, outPath, bytes: bytes.length }
}

export async function readPageState(state, tabName) {
  const targetId = await resolveTabTargetId(state, tabName)
  const info = await evalValue(state, targetId, `({
    url: location.href,
    title: document.title,
    secure: window.isSecureContext,
    h1: document.querySelector("h1")?.textContent?.trim() || null,
    statuses: Array.from(document.querySelectorAll('[role="status"]'), el => el.textContent.trim()).filter(Boolean),
  })`)
  const { cookies } = await sendTab(state, targetId, "Network.getCookies")
  return {
    ...info,
    cookies: cookies.map(c => ({
      name: c.name,
      domain: c.domain,
      httpOnly: c.httpOnly,
      secure: c.secure,
      sameSite: c.sameSite || null,
    })),
  }
}
