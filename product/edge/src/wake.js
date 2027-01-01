const retryLink = document.querySelector(".retry")
let checking = false
async function check() {
  if (checking) return
  checking = true
  try {
    const response = await fetch("/_omb/ready", {cache:"no-store"})
    if (response.status === 403) return clearInterval(timer)
    if (response.ok && (await response.json()).ready === true) {
      clearInterval(timer)
      location.replace(retryLink.getAttribute("href"))
    }
  } catch { /* Retry without interrupting the waiting page. */ }
  finally { checking = false }
}
const timer = setInterval(check, 1000)
