const byId = id => document.getElementById(id)
const rows = (id, entries) => {
  const list = byId(id)
  list.replaceChildren()
  for (const [label, value] of entries) {
    const row = document.createElement("div")
    const dt = document.createElement("dt")
    const dd = document.createElement("dd")
    dt.textContent = label
    dd.textContent = value ?? "Unknown"
    row.append(dt, dd)
    list.append(row)
  }
}
function bytes(n) {
  if (n == null) return "Unknown"
  const units = ["B","KiB","MiB","GiB","TiB"]
  let i = 0
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i++ }
  return n.toLocaleString(undefined,{maximumFractionDigits:1}) + " " + units[i]
}
const time = ms => ms == null ? "—" : new Date(ms).toLocaleString()
const hours = ms => (ms / 3600000).toLocaleString(undefined,{maximumFractionDigits:2}) + " h"
let canWake = true
let holding = false
function render(data) {
  const {home, grants, archiveBudget, r2} = data
  byId("phase").textContent = byId("phase").dataset.state = data.phase
  byId("machine").textContent = data.boatMachineId
  canWake = !(data.paused || data.phase === "stopping")
  byId("wake").disabled = !canWake
  const {powerPrefs, usage} = data
  byId("idle").value = String(powerPrefs.idleMinutes)
  holding = powerPrefs.stayAwakeUntil != null
  byId("stay").textContent = holding ? "Allow sleep" : "Stay awake 2h"
  byId("hold").textContent = holding ? "Idle sleep paused until " + time(powerPrefs.stayAwakeUntil) :
    "Keeping Home awake uses Boat time. This setting won’t wake a sleeping Home."
  byId("idle").disabled = byId("stay").disabled = !canWake
  rows("usage", [
    ["Awake · 24 hours", hours(usage.awakeMs24h)], ["Awake · 7 days", hours(usage.awakeMs7d)],
    ["Awake · 30 days", hours(usage.awakeMs30d)],
    ["Sleep efficiency · 30 days", usage.trackedMs30d ? usage.sleepPercent30d.toFixed(1) + "%" : "—"],
  ])
  byId("tracked").textContent = "Based on " + hours(usage.trackedMs30d) + " of tracked time. Boat billing may differ."
  const live = home.status === "awake"
  byId("health").hidden = live
  byId("health").textContent = {
    paused: "Home is paused for maintenance.",
    starting: "Home is starting. Refresh in a few seconds.",
    stopping: "Home is preparing to sleep.",
  }[data.phase] ?? (home.status === "asleep" ?
    "Home is asleep. Live readings will return when it wakes." : "Live readings are unavailable. Refresh to try again.")
  const {disk, clock, checks, power} = home
  rows("live", live ? [
    ["Sandbox", home.box], ["Seccomp", home.seccomp],
    ["Isolation checks", checks && checks.passed + " / " + checks.total + " passed"],
    ["Warnings", checks?.warnings],
    ["Clock error", clock?.errorMs == null ? null : clock.errorMs + " ms"],
    ["Power", power.idle ? "Idle" : "Busy (" + power.busy + ")"],
    ["Next work due", time(power.nextDueAt)],
    ["Disk free", disk && bytes(disk.freeBytes) + " of " + bytes(disk.totalBytes)],
  ] : [])
  const bar = byId("disk")
  bar.hidden = !disk?.totalBytes
  if (!bar.hidden) {
    bar.max = disk.totalBytes
    bar.value = disk.totalBytes - disk.freeBytes
  }
  rows("storage", [
    ["R2 Files", r2.available ? bytes(r2.totalBytes) + " · " + r2.objectCount + " objects" +
      (r2.truncated ? " (partial)" : "") : "Unavailable"],
    ["Controller SQLite", bytes(data.storageBytes)],
    ["Latest backup", data.archiveBytes == null ? "None" : bytes(data.archiveBytes)],
    ["Generation", data.generation],
    ["Archive chunks today (UTC)", archiveBudget.used + " / " + archiveBudget.limit],
  ])
  rows("activity", [
    ["Next alarm", time(data.wakeAt)], ["Last Home wake", time(data.lastHomeWake?.wokeAt)],
    ["Notice received", time(data.lastHomeWake?.receivedAt)], ["External wake", time(data.lastExternalWake)],
    ["Resume requests", data.resumeRequests], ["Resumes accepted", data.resumeAccepted],
    ["Stop requests", data.stopRequests],
  ])
  rows("devices", [
    ["Browser sessions", grants.browsers], ["Phones", grants.phones],
    ["Desktops", grants.desktops], ["Bot links", grants.botLinks],
    ...(grants.unclassified ? [["Older devices", grants.unclassified]] : []),
  ])
}
async function refresh(wake = false, settings) {
  const notice = byId("notice")
  byId("refresh").disabled = byId("wake").disabled = true
  byId("idle").disabled = byId("stay").disabled = true
  notice.textContent = settings ? "Saving power settings…" : wake ? "Requesting a wake…" : "Checking status…"
  try {
    let message = ""
    if (settings) {
      const result = await fetch("/_omb/manage/settings", {
        method:"POST", headers:{"content-type":"application/json"}, body:JSON.stringify(settings),
      })
      if (result.status === 403) return location.reload()
      message = result.ok ? "Power settings saved. " : "Couldn’t save power settings. "
    }
    if (wake) {
      const result = await fetch("/_omb/manage/wake", {method:"POST"})
      if (result.status === 403) return location.reload()
      message = result.ok ? "Wake requested. " : "Couldn’t confirm the wake. "
    }
    const response = await fetch("/_omb/manage/data")
    if (response.status === 403) return location.reload()
    if (!response.ok) throw new Error()
    render(await response.json())
    notice.textContent = message + "Updated " + new Date().toLocaleTimeString()
  } catch {
    notice.textContent = "Couldn’t confirm the current status. Refresh to try again."
  } finally {
    byId("refresh").disabled = false
    byId("wake").disabled = !canWake
  }
}
byId("idle").addEventListener("change", event => refresh(false, {idleMinutes:Number(event.target.value)}))
byId("stay").addEventListener("click", () => refresh(false, {stayAwakeMinutes:holding ? 0 : 120}))
byId("refresh").addEventListener("click", () => refresh())
byId("wake").addEventListener("click", () => refresh(true))
refresh()
