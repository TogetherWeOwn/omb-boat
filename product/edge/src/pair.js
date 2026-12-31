// Same contract as the stock PairPage. Desktop links connect immediately.
// Ordinary browsers require confirmation before accepting a new session.
(() => {
  const code = new URLSearchParams(location.hash.slice(1)).get("code") || ""
  history.replaceState(null, "", "/pair")
  const form = document.querySelector("form")
  const input = form.elements.namedItem("code")
  const button = form.querySelector("button")
  const status = document.querySelector('[role="status"]')
  const desktop = Boolean(window.ogb?.workspaces)
  input.value = code
  let attemptId = crypto.randomUUID()
  input.oninput = () => { attemptId = crypto.randomUUID() }
  form.onsubmit = async event => {
    event.preventDefault()
    if (button.disabled || !input.value.trim()) return
    input.disabled = button.disabled = true
    status.textContent = "Connecting…"
    try {
      const result = await fetch("/api/auth/pair", {
        method:"POST", headers:{"content-type":"application/json"}, redirect:"error",
        body:JSON.stringify({code:input.value.trim(), label:desktop ? "OpenMausBot desktop" : "Web browser", cookie:true, attemptId}),
      })
      if (result.status === 401) {
        status.textContent = "This code is invalid, expired or already used. Create a fresh code in Settings → Devices."
        return
      }
      if (!result.ok) throw Error()
      const {session} = await result.json()
      const check = await fetch("/api/auth/session", {cache:"no-store", redirect:"error"})
      if (!check.ok || !session?.id || session.id !== (await check.json()).id) {
        status.textContent = "Home could not confirm the session. Allow cookies for this site and try again."
        return
      }
      location.replace("/")
    } catch {
      status.textContent = "Home may still be starting. Press Connect again to retry the same invitation."
    } finally {
      input.disabled = button.disabled = false
    }
  }
  if (desktop && code) form.requestSubmit()
})()
