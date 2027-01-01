const key = document.getElementById("key")
const toggle = document.getElementById("toggle")
toggle.hidden = false
toggle.addEventListener("click", () => {
  const show = key.type === "password"
  key.type = show ? "text" : "password"
  toggle.textContent = show ? "Hide" : "Show"
})

if (window.PublicKeyCredential && navigator.credentials) {
  const button = document.getElementById("passkey")
  const hint = document.getElementById("hint")
  let pending
  let issued
  passkeyOptions("login").then(options => {
    if (!options) return
    pending = options
    issued = Date.now()
    button.hidden = false
    hint.textContent = "Use a passkey or enter your owner key."
  }).catch(() => {})
  button.addEventListener("click", async () => {
    button.disabled = true
    try {
      const publicKey = pending && Date.now() - issued < 30000 ? pending : await passkeyOptions("login")
      pending = null
      if (!publicKey) throw new Error()
      const {id,response} = await navigator.credentials.get({publicKey})
      const {redirect} = await passkeyRequest("login/verify", {
        id, next:document.querySelector('[name="next"]').value,
        clientDataJSON:encodeBytes(response.clientDataJSON), authenticatorData:encodeBytes(response.authenticatorData),
        signature:encodeBytes(response.signature), userHandle:response.userHandle && encodeBytes(response.userHandle),
      })
      location.replace(redirect)
    } catch {
      hint.textContent = "Couldn’t sign in. Try your passkey again or enter your owner key."
      button.disabled = false
    }
  })
}
