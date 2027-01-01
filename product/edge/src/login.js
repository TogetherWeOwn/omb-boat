const key = document.getElementById("key")
const toggle = document.getElementById("toggle")
toggle.hidden = false
toggle.addEventListener("click", () => {
  const show = key.type === "password"
  key.type = show ? "text" : "password"
  toggle.textContent = show ? "Hide" : "Show"
})
