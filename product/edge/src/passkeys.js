// Convert WebAuthn binary fields explicitly for browsers without the JSON helpers.
const encodeBytes = bytes => btoa(String.fromCharCode(...new Uint8Array(bytes)))
  .replaceAll("+","-").replaceAll("/","_").replace(/=+$/, "")
const decodeBytes = text => Uint8Array.from(atob(text.replaceAll("-","+").replaceAll("_","/")), c => c.charCodeAt(0))
async function passkeyRequest(path, body, method = "POST") {
  const result = await fetch("/_omb/passkeys/" + path, {
    method, redirect:"error", headers:{"content-type":"application/json"}, body:JSON.stringify(body),
  })
  if (!result.ok) throw new Error()
  return result.json()
}
async function passkeyOptions(action) {
  const options = await passkeyRequest(action + "/options")
  if (options.available === false) return null
  options.challenge = decodeBytes(options.challenge)
  if (options.user) options.user.id = decodeBytes(options.user.id)
  for (const entry of options.allowCredentials ?? options.excludeCredentials) entry.id = decodeBytes(entry.id)
  return options
}
